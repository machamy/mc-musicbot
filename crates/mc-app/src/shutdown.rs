//! 끊김을 최소로 줄이는 종료·복구 (V3 §24).
//!
//! **먼저 솔직하게.** 프로세스 사이에 음성 연결을 넘기는 진짜 무중단은 불가능하다.
//! Discord 음성은 UDP 소켓과 암호화 세션이 프로세스 안에 있고, 봇 하나가 같은 길드에
//! 음성 연결을 두 개 들 수도 없다. 그래서 목표는 *무중단*이 아니라 **최단 중단**이다.
//!
//! 지금까지는 이랬다. `Stop-Process -Force` → 음성이 끊긴 채로 방치 → exe 복사 →
//! 재시작 → **처음부터 다시 틀거나 아예 안 들어감**. 그 사이 cloudflared 는
//! `dial tcp ...: i/o timeout` 을 몇 분씩 뱉는다(2026-08-07 실측).
//!
//! 이제는 이렇게 한다.
//!
//! 1. 종료 신호를 받는다 (Ctrl+C · Ctrl+Break · 콘솔 닫기 · SIGTERM).
//! 2. 길드마다 **지금 재생 위치**와 음성 채널을 `remote_resume` 에 적는다.
//! 3. 접속한 브라우저에 `server.restarting` 을 쏜다 — 오류 화면 대신 안내가 뜨게.
//! 4. 음성에서 깨끗이 빠진다. 안 빠지면 Discord 쪽에 유령 연결이 몇 초 남는다.
//! 5. 끝낸다.
//!
//! 다음 기동에서 [`resume_after_restart`] 가 그 기록을 읽어 **같은 채널에 다시 들어가
//! 끊긴 지점부터** 잇는다.
//!
//! 배포 스크립트는 exe 를 먼저 옆에 복사해 두고 나서 신호를 보낸다. 그래야 멈춘 시간이
//! "복사 + 기동" 이 아니라 "기동" 만 남는다.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::app::App;

/// 바깥에서 "정상 종료해 달라" 고 부탁하는 파일. `data_root` 아래에 둔다.
///
/// **왜 파일인가.** 윈도우 콘솔 앱에는 바깥에서 Ctrl+Break 를 넣을 방법이 마땅치 않다
/// (프로세스 그룹이 다르다). `CloseMainWindow` 는 콘솔 앱에 안 먹고, 그래서 배포 스크립트가
/// `Stop-Process -Force` 로 떨어졌다. 그 결과 **이 파일의 절차가 한 번도 안 돌았다** —
/// 운영 로그 전체에서 `Shutdown` 카테고리가 0줄이었다(2026-08-17 확인). 재생 위치가
/// 안 남으니 다음 기동에서 이어 붙일 것도 없었고, 부팅 경로의 유일한 `sync_guild` 가
/// 그 기록에 매달려 있어서 **봇이 음성에 스스로 안 들어왔다.**
///
/// HTTP 엔드포인트도 후보였지만 리모컨이 공개 주소라 인증 표면이 는다. 파일은 인증
/// 실수의 여지가 없고, 신호가 실제로 갔는지도 파일 존재로 눈에 보인다.
pub const SHUTDOWN_REQUEST_FILE: &str = "SHUTDOWN.request";

/// 요청 파일을 얼마나 자주 보는가. 파일 하나 stat 하는 비용이라 1초면 충분하다.
const REQUEST_POLL: std::time::Duration = std::time::Duration::from_secs(1);

fn request_path(app: &App) -> PathBuf {
    app.config.data_root.join(SHUTDOWN_REQUEST_FILE)
}

/// 종료 절차가 시작됐는지. 웹이 이걸 보고 "곧 돌아와요" 를 내보낸다.
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// 상태를 적고 음성에서 빠지는 데 줄 시간. 이 안에 못 끝내면 그냥 끝낸다 —
/// **종료가 안 되는 것이 제일 나쁘다.** 배포가 통째로 멈추고 사람이 강제 종료하게 된다.
const DRAIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(6);

pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Relaxed)
}

/// 종료 신호를 기다렸다가 정리하고 프로세스를 끝낸다. 기동 직후 한 번만 띄운다.
pub fn watch(app: Arc<App>) {
    /* **기동 시 남은 요청 파일을 먼저 지운다.** 안 지우면 다음 기동이 그 파일을 보고
     * 곧바로 스스로 종료한다 — 껐다 켜도 안 켜지는 것처럼 보인다. */
    let path = request_path(&app);
    if path.exists() {
        match std::fs::remove_file(&path) {
            Ok(()) => app.log.info(
                "Shutdown",
                "지난 종료 요청 파일이 남아 있어서 지웠어요.",
            ),
            Err(error) => app.log.warn(
                "Shutdown",
                &format!(
                    "종료 요청 파일을 못 지웠어요({error}). 이대로면 기동하자마자 다시 꺼질 수 있어요."
                ),
            ),
        }
    }

    tokio::spawn(async move {
        wait_for_signal(&app).await;
        if SHUTTING_DOWN.swap(true, Ordering::SeqCst) {
            return; // 두 번째 신호는 무시한다. 정리 중에 또 부르면 상태가 반쪽으로 남는다.
        }
        app.log
            .info("Shutdown", "종료 신호를 받았어요. 상태를 저장하고 빠질게요.");

        // 정리가 어디서 막혀도 프로세스는 반드시 끝난다.
        match tokio::time::timeout(DRAIN_LIMIT, drain(&app)).await {
            Ok(()) => app.log.info("Shutdown", "정리를 마쳤어요."),
            Err(_) => app.log.warn(
                "Shutdown",
                "정리가 제한 시간을 넘겨서 그대로 끝냅니다. 다음 기동 때 마지막 저장 지점부터 이어져요.",
            ),
        }
        std::process::exit(0);
    });
}

/// 상태 저장 → 브라우저 안내 → 음성 이탈. 순서가 중요하다.
/// **저장이 먼저다** — 음성에서 먼저 빠지면 재생 위치를 읽을 수 없다.
async fn drain(app: &Arc<App>) {
    // 브라우저가 오류 화면 대신 안내를 띄우게 **먼저** 알린다. 음성에서 빠진 뒤에 보내면
    // 사람은 "봇이 나갔다" 를 먼저 겪고 설명은 나중에 듣는다.
    if let Some(hook) = app.on_restarting.get() {
        hook();
    }

    for guild_id in app.db.list_known_guild_ids() {
        let player = app.player.get_state(guild_id).await;
        let Some(item) = player.current_item.as_ref() else {
            // 틀고 있지 않았으면 이어 붙일 것도 없다. 옛 기록은 지운다 —
            // 안 지우면 다음 기동에 엉뚱한 옛날 곡이 되살아난다.
            app.remote.clear_resume(guild_id);
            continue;
        };
        // 음성에서 빠지기 **전에** 읽어야 한다. 빠진 뒤에는 위치를 알 수 없다.
        let position = app
            .coordinator
            .position_of(guild_id, &item.id)
            .await
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        app.remote
            .save_resume(guild_id, Some(&item.id), position, player.is_paused);
        app.log.info(
            "Shutdown",
            &format!("길드 {guild_id}: {position:.0}초 지점을 저장했어요."),
        );
    }

    for guild_id in app.db.list_known_guild_ids() {
        app.coordinator.leave_voice(app, guild_id).await;
    }
}

/// 이 플랫폼에서 "이제 끝내라" 로 볼 수 있는 신호 전부.
///
/// 윈도우는 Ctrl+C 하나만 봐서는 부족하다. 예약 작업이나 배포 스크립트가 창을 닫는
/// 방식으로 끝내면 `ctrl_close` 로 온다. 그 경우 **OS 가 주는 유예가 짧아서**
/// 정리를 오래 붙들면 그냥 죽는다 — 그래서 [`DRAIN_LIMIT`] 이 짧다.
/// 종료 요청 파일이 생길 때까지 기다린다.
///
/// 감시자(inotify 류)를 쓰지 않고 폴링하는 이유: 크로스 플랫폼 감시 크레이트를 하나 더
/// 들이는 값에 비해 얻는 게 없다. 1초에 파일 하나를 보는 비용은 없는 것과 같다.
async fn wait_for_request_file(app: &Arc<App>) {
    let path = request_path(app);
    loop {
        tokio::time::sleep(REQUEST_POLL).await;
        if path.exists() {
            app.log.info(
                "Shutdown",
                "종료 요청 파일을 봤어요. 정상 절차로 내려갈게요.",
            );
            // 처리했으니 지운다. 남겨 두면 다음 기동이 이걸 또 본다.
            let _ = std::fs::remove_file(&path);
            return;
        }
    }
}

/// OS 신호 **또는** 요청 파일. 둘 중 먼저 오는 것으로 내려간다.
async fn wait_for_signal(app: &Arc<App>) {
    tokio::select! {
        _ = wait_for_os_signal() => {}
        _ = wait_for_request_file(app) => {}
    }
}

#[cfg(windows)]
async fn wait_for_os_signal() {
    use tokio::signal::windows;
    let mut c = windows::ctrl_c().expect("ctrl_c 핸들러");
    let mut brk = windows::ctrl_break().expect("ctrl_break 핸들러");
    let mut close = windows::ctrl_close().expect("ctrl_close 핸들러");
    let mut shutdown = windows::ctrl_shutdown().expect("ctrl_shutdown 핸들러");
    tokio::select! {
        _ = c.recv() => {}
        _ = brk.recv() => {}
        _ = close.recv() => {}
        _ = shutdown.recv() => {}
    }
}

#[cfg(not(windows))]
async fn wait_for_os_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM 핸들러");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

/// 저장해 둔 지점부터 잇는다. 게이트웨이가 준비된 뒤에 부른다.
///
/// **기록은 한 번만 쓴다.** 이어 붙이고 나면 지운다 — 안 지우면 나중에 봇이 그냥
/// 재시작했을 때도 몇 시간 전 곡이 되살아난다.
pub async fn resume_after_restart(app: &Arc<App>) {
    for guild_id in app.db.list_known_guild_ids() {
        let Some(saved) = app.remote.take_resume(guild_id) else {
            continue;
        };
        // 너무 오래된 기록은 버린다. 어제 껐던 곡이 오늘 아침에 갑자기 나오면 안 된다.
        if saved.age_hours > RESUME_MAX_AGE_HOURS {
            app.log.info(
                "Shutdown",
                &format!("길드 {guild_id}: 저장 지점이 오래돼서 이어 붙이지 않아요."),
            );
            continue;
        }
        let player = app.player.get_state(guild_id).await;
        // 음성 채널과 현재 곡은 `guild_states` 가 이미 되살려 놨다. 우리는 위치만 얹는다.
        if player.voice_channel_id.is_none() {
            continue;
        }
        // 껐을 때 틀던 곡과 지금 첫 곡이 다르면 잇지 않는다. 다른 곡을 그 지점으로
        // 밀어 버리면 엉뚱한 데서 시작한다.
        let same_song = player
            .current_item
            .as_ref()
            .is_some_and(|item| Some(&item.id) == saved.item_id.as_ref());
        if !same_song {
            continue;
        }

        app.log.info(
            "Shutdown",
            &format!(
                "길드 {guild_id}: {:.0}초 지점부터 이어서 틀게요.",
                saved.position_seconds
            ),
        );
        let _ = app
            .player
            .set_start_offset_of(
                guild_id,
                &saved.item_id.unwrap_or_default(),
                crate::models::CsTimeSpan::from_secs_f64(saved.position_seconds),
            )
            .await;
        app.coordinator.sync_guild(app, guild_id).await;
    }
}

/// 이 시간이 지난 기록으로는 잇지 않는다.
const RESUME_MAX_AGE_HOURS: f64 = 6.0;
