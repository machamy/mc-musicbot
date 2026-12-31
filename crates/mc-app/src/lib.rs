//! mc-musicbot 본체 — Rust(serenity + songbird) 디스코드 음악봇.
//! 오디오 엔진: songbird (전용 스레드 페이싱 + DAVE E2EE 내장) — 끊김 방지의 구조적 해법.
//! 데이터: .musicbot-data/musicbot.sqlite (SQLite).

/// 자산 주입 통로. **`mc-assets` 를 직접 의존하지 않기 위한 것이다** — 이유는 모듈 문서에.
pub mod assets_di;
pub use assets_di::{Assets, install_assets};

mod app;
mod blacklist;
mod commands;
mod config;
mod db;
mod events;
mod logging;
mod media;
mod models;
mod player;
mod profile_about;
mod remote;
/// 말로 한 곡 요청 → 실제 곡 추론 (음성 비서 API·음악봇 직접 듣기 공용).
mod song_infer;
/// 끊김을 줄이는 종료·복구 (V3 §24).
mod shutdown;
/// 개인 통계와 우리 차트. **musicbot.sqlite 와 파일이 분리된 별도 DB**를 쓴다 (V3 §22.1).
mod stats;
mod web;

use serenity::all::{GatewayError, GatewayIntents};
use songbird::SerenityInit;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// 디스코드에 보내는 모든 글의 기본값을 「아무도 울리지 않음」으로 한다. 곡 제목·사람 이름처럼 밖에서 온 말에
/// `@everyone` 이나 멘션이 적혀 있어도 울리지 않게 — 알림마다 따로 막으면 빠뜨리는 곳이 생긴다.
fn quiet_http(token: &str) -> serenity::http::HttpBuilder {
    serenity::http::HttpBuilder::new(token)
        .default_allowed_mentions(serenity::builder::CreateAllowedMentions::new())
}

/// 개발자 포털에서 특권 인텐트가 꺼져 있어 게이트웨이가 IDENTIFY 를 거부한 경우인가.
/// (undocumented 인텐트를 보낸 경우도 같은 처방 — 특권 인텐트를 빼고 다시 붙는다.)
fn is_intent_rejection(error: &serenity::Error) -> bool {
    matches!(
        error,
        serenity::Error::Gateway(
            GatewayError::DisallowedGatewayIntents | GatewayError::InvalidGatewayIntents
        )
    )
}

/// songbird/serenity 내부 tracing 이벤트를 웹 로그 뷰어로 포워딩.
/// 무음/DAVE 협상 문제는 우리 코드가 아니라 드라이버가 안다 — 이게 없으면
/// "초록불인데 무음" 류 장애의 원인이 허공으로 버려진다 (2026-06-11 실측).
/// 게이트웨이가 못 읽은 이벤트의 **원문**은 기록에서 뺀다 — 채팅 글이 들어 있을 수 있다.
fn without_payload(message: &str) -> &str {
    message.split_once("; text:").map_or(message, |(reason, _)| reason)
}

#[cfg(test)]
#[test]
fn gateway_payloads_are_not_logged() {
    assert_eq!(without_payload("Err deserializing text: 까닭; text: {\"content\":\"비밀\"}"), "Err deserializing text: 까닭");
    assert_eq!(without_payload("평범한 줄"), "평범한 줄");
}

struct DriverLogLayer {
    log: Arc<logging::LogService>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for DriverLogLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let meta = event.metadata();
        let level = *meta.level();
        let target = meta.target();
        // WARN 이상은 전부, INFO 는 음성 드라이버(songbird/davey)만.
        let keep = level <= tracing::Level::WARN
            || (level == tracing::Level::INFO
                && (target.starts_with("songbird") || target.starts_with("davey")));
        if !keep {
            return;
        }
        struct V(String);
        impl tracing::field::Visit for V {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                if field.name() == "message" {
                    let _ = write!(self.0, "{value:?}");
                } else {
                    let _ = write!(self.0, " {}={:?}", field.name(), value);
                }
            }
        }
        let mut v = V(String::new());
        event.record(&mut v);
        let msg = format!("[{target}] {}", without_payload(&v.0));
        match level {
            tracing::Level::ERROR => self.log.error("Driver", &msg),
            tracing::Level::WARN => self.log.warn("Driver", &msg),
            _ => self.log.info("Driver", &msg),
        }
    }
}

#[cfg(windows)]
mod win {
    #[link(name = "winmm")]
    unsafe extern "system" {
        pub fn timeBeginPeriod(u_period: u32) -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn CreateMutexW(
            attrs: *const core::ffi::c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> *mut core::ffi::c_void;
        pub fn GetLastError() -> u32;
    }
    /// 단일 인스턴스 뮤텍스 — 이중 실행 방지 (C# 의 Global\ 뮤텍스와 동일 사상).
    pub fn acquire_single_instance() -> bool {
        let name: Vec<u16> = "Global\\McMusicbot"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let handle = CreateMutexW(core::ptr::null(), 1, name.as_ptr());
            !(handle.is_null() || GetLastError() == 183) // ERROR_ALREADY_EXISTS
        }
    }
}

/// 봇을 띄운다. 돌아오지 않는다.
///
/// 호출 전에 [`install_assets`] 가 먼저 불려야 한다 — 웹 화면이 자산을 그 통로로 얻는다.
#[tokio::main]
pub async fn run() {
    /* **자산 배선을 여기서 한 번 만져 본다.**
     *
     * `assets()` 는 설치 전에 부르면 패닉하는데, 그 호출이 전부 요청 핸들러 안에 있다.
     * 그대로 두면 배선이 틀려도 봇은 멀쩡히 뜨고 디스코드에 붙고 음악까지 튼 뒤,
     * **첫 브라우저 요청에서** axum 태스크가 조용히 패닉한다 — 프로세스는 안 죽고,
     * 로그 뷰어도 같은 핸들러라 아무것도 안 남는다. 정확히 막으려던 그 상황이다.
     *
     * 그래서 기동 경로에서 미리 한 번 만진다. 틀렸으면 여기서 바로 죽는다.
     * 덤으로 자산 버전을 로그에 남긴다 — "배포했는데 화면이 그대로" 를 추적할 때
     * 브라우저의 `?v=` 와 대조할 값이다. */
    let asset_version = (assets_di::assets().version)();

    // 윈도우 타이머 해상도 1ms — 소프트 타이머 정밀도 (송신 페이싱 보조).
    #[cfg(windows)]
    unsafe {
        let _ = win::timeBeginPeriod(1);
    }
    #[cfg(windows)]
    if !win::acquire_single_instance() {
        eprintln!("mc-musicbot 이 이미 실행 중입니다. 기존 창을 닫고 다시 실행하세요.");
        std::process::exit(2);
    }

    // botsettings.json 보다 먼저 읽는다 — 로그·웹 호스트·OAuth 가 전부 환경변수를 본다.
    let env_file = config::load_env_file();

    let mut config = match config::Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("설정 로드 실패: {e}");
            std::process::exit(1);
        }
    };

    // 도구 확보 — yt-dlp 가 없으면 받아오고(없으면 config.yt_dlp_path 갱신), ffmpeg 는 없으면 안내.
    media::tools::ensure_tools(&mut config).await;

    let app = app::App::new(config);
    {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;
        let _ = tracing_subscriber::registry()
            .with(DriverLogLayer {
                log: app.log.clone(),
            })
            .try_init();
    }
    app.log.info(
        "Bot",
        &format!("Starting mc-musicbot (build {}, assets {asset_version}).", app.build_id),
    );
    if let Some(path) = env_file {
        app.log
            .info("Bot", &format!("환경변수 파일을 읽었습니다: {}", path.display()));
    }

    // 우리가 관리하는 yt-dlp 를 백그라운드로 주기 자동 업데이트 (설정으로 끌 수 있음).
    media::tools::spawn_auto_update(app.clone());

    /* 유튜브 서명을 풀 JS 런타임을 yt-dlp 에게 알려 준다.
     * 못 찾으면 서명이 필요한 곡마다 `HTTP Error 403: Forbidden` 이 나고, 그러면
     * 재생 실패로 곡이 줄줄이 넘어간다. 여기서 한 번만 물어보고 결과를 재사용한다. */
    match media::ytdlp::init_js_runtime(&app.config.yt_dlp_path).await {
        Some(found) => app
            .log
            .info("Tools", &format!("유튜브 서명 해석에 {found} 를 씁니다.")),
        /* **없는 문제를 경고하고 있었다.**
         *
         * 예전 문구는 "JS 런타임을 못 찾았습니다. 유튜브 곡이 403 으로 실패할 수 있어요
         * — yt-dlp 옆에 deno 를 두면 해결됩니다." 였다. 세 군데가 틀렸다.
         *
         * 못 찾은 주체는 **우리**(`js_runtime_beside` 는 yt-dlp 옆 폴더 하나만 본다)이지
         * yt-dlp 가 아니다. 요즘 yt-dlp 는 PATH 에서 스스로 찾아 쓴다(실측: stderr 에
         * `[jsc:deno]` 가 찍힌다). 그리고 런타임이 아예 없어도 서명 없는 경로로 우회해
         * 곡이 받아진다 — 403 이 난다는 예측도 사실이 아니다.
         *
         * 그래서 이 줄은 운영자를 폴더 옮기기에 붙잡아 두고 **진짜 원인(낡은 yt-dlp)에서
         * 눈을 떼게** 만들었다. 단정하지 말고, 우리가 아는 만큼만 말한다. 실제로 무엇이
         * 쓰이는지는 곡을 한 곡 받아 보면 stderr 가 알려 주고, 그때 `observe_stderr` 가
         * 잡아 둔다. */
        None => app.log.info(
            "Tools",
            "JS 런타임 위치를 못 박지 못했습니다 — yt-dlp 가 PATH 에서 스스로 찾아 쓸 수 \
             있으니 곡이 잘 받아지면 그대로 두세요. 곡을 하나 튼 뒤 이 로그에 무엇이 \
             쓰이는지 다시 적힙니다.",
        ),
    }

    // songbird 인스턴스를 직접 만들어 보관 — 코디네이터가 게이트웨이 컨텍스트 없이 접근 가능.
    //
    // `receive` 를 켰으므로 기본 수신 모드를 **Pass** 로 둔다(복호화·디코드 안 함). 직접 듣기를 켠
    // 서버의 연결만 입장 직전에 16 kHz mono Decode 로 바꾼다(`web::voice_listen::prepare_call`).
    let manager = songbird::Songbird::serenity_from_config(
        songbird::Config::default().decode_mode(songbird::driver::DecodeMode::Pass),
    );
    let _ = app.songbird.set(manager.clone());

    // 웹 관리 UI (axum) — 기본 포트 8693 (MUSICBOT_WEB_URLS 로 변경 가능).
    {
        let app2 = app.clone();
        tokio::spawn(async move {
            web::serve(app2).await;
        });
    }

    // 종료 신호를 지켜본다 (§24). `web::serve` 가 재시작 알림 훅을 채운 뒤에 띄운다 —
    // 먼저 띄우면 훅이 아직 비어 있어서 브라우저가 안내를 못 받는다.
    shutdown::watch(app.clone());

    // 게이트웨이가 죽어도(토큰 오류/네트워크 단절) 웹 UI 는 살아 있어야 운영자가 로그를 본다.
    // 30초 간격으로 클라이언트를 재생성/재접속한다.
    //
    // 특권 인텐트(GUILD_MEMBERS/GUILD_PRESENCES)는 멤버 목록·온라인 상태 표시에 필요하지만,
    // 개발자 포털에서 꺼져 있으면 게이트웨이가 IDENTIFY 를 거부해 봇이 아예 뜨지 않는다.
    // 그래서 거부로 판단되면 특권 인텐트를 빼고 **즉시** 재접속하고, 그 사실을 상태에 남긴다.
    let base_intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_VOICE_STATES
        // 봇을 멘션한 글만 읽는다. 특권 인텐트가 아니고, MESSAGE_CONTENT 가 없어 멘션이 아닌 글은 본문이 비어서 온다.
        | GatewayIntents::GUILD_MESSAGES;
    let privileged_intents = GatewayIntents::GUILD_MEMBERS | GatewayIntents::GUILD_PRESENCES;
    let mut privileged = true;
    loop {
        let intents = if privileged {
            base_intents | privileged_intents
        } else {
            base_intents
        };
        let handler = events::Handler {
            app: app.clone(),
            ready_once: AtomicBool::new(false),
        };
        let client = serenity::client::ClientBuilder::new_with_http(quiet_http(&app.config.token).build(), intents)
            .event_handler(handler)
            .register_songbird_with(manager.clone())
            .await;
        match client {
            Ok(mut client) => {
                if let Err(e) = client.start().await {
                    // 특권 인텐트 거부 — 한 번만 축소하고 대기 없이 다시 붙는다.
                    if privileged && is_intent_rejection(&e) {
                        privileged = false;
                        let reason = "Discord가 특권 인텐트를 거부했습니다. 개발자 포털 → 내 봇 → Bot → Privileged Gateway Intents에서 Server Members / Presence Intent를 켠 뒤 봇을 재시작하세요.";
                        if let Ok(mut status) = app.intent_status.write() {
                            status.members = false;
                            status.presences = false;
                            status.degraded_reason = Some(reason.to_string());
                        }
                        app.log.warn(
                            "Bot",
                            &format!("{reason} (게이트웨이 응답: {e}) — 특권 인텐트 없이 즉시 재접속합니다."),
                        );
                        continue;
                    }
                    app.log
                        .error("Bot", &format!("게이트웨이 종료: {e} — 30초 후 재접속."));
                }
            }
            Err(e) => {
                app.log.error(
                    "Bot",
                    &format!("클라이언트 생성 실패: {e} — 30초 후 재시도."),
                );
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

/// 곡 제목에 멘션이 적혀 있어도 아무도 울리지 않는지, 디스코드로 나가는 **본문 그대로** 본다.
#[cfg(test)]
mod quiet_tests {
    use serenity::all::*;
    use std::io::{Read, Write};
    use std::sync::Arc;

    /// 디스코드인 척하며 받은 본문을 하나씩 넘긴다.
    fn fake_discord() -> (String, std::sync::mpsc::Receiver<serde_json::Value>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (bodies, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut seen = Vec::new();
                let mut chunk = [0u8; 4096];
                let body = loop {
                    let got = stream.read(&mut chunk).unwrap();
                    assert!(got > 0, "본문이 끝나기 전에 끊김");
                    seen.extend_from_slice(&chunk[..got]);
                    let Some(head) = seen.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let length: usize = String::from_utf8_lossy(&seen[..head])
                        .lines()
                        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
                        .unwrap_or(0);
                    if seen.len() >= head + 4 + length {
                        break seen[head + 4..head + 4 + length].to_vec();
                    }
                };
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                if bodies.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    return;
                }
            }
        });
        (address, received)
    }

    fn silent(body: &serde_json::Value) {
        let body = body.get("data").unwrap_or(body);
        assert!(body["content"].as_str().is_some_and(|text| text.contains("@everyone")), "{body}");
        let allowed = &body["allowed_mentions"];
        assert_eq!(allowed["parse"], serde_json::json!([]), "{body}");
        for who in ["users", "roles"] {
            assert!(allowed[who].as_array().is_none_or(Vec::is_empty), "{body}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_song_title_never_pings_anyone() {
        const TITLE: &str = "@everyone <@1> <@&2> 노래";
        let (address, bodies) = fake_discord();
        let next = || bodies.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        let http = Arc::new(
            super::quiet_http("시험").proxy(address).ratelimiter_disabled(true).application_id(ApplicationId::new(3)).build(),
        );

        // 재생 실패·복구·연속 실패·재연결 알림은 모두 이 길로 나간다.
        let root = std::env::temp_dir().join(format!("mc-quiet-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let app = crate::app::App::new(crate::config::Config {
            token: String::new(),
            register_guild_id: None,
            bot_owner_user_id: 0,
            data_root: root.clone(),
            tools_root: root.join("tools"),
            yt_dlp_path: "none".into(),
            ffmpeg_path: "none".into(),
            config_dir: root.clone(),
            portable_root: root.clone(),
            profile_about: Default::default(),
        });
        // 알림 자체도 막는지 보려고, 기본값이 없는 연결을 쓴다.
        let plain = serenity::http::HttpBuilder::new("시험").proxy(http.proxy.clone().unwrap()).ratelimiter_disabled(true).build();
        assert!(app.http.set(Arc::new(plain)).is_ok());
        app.set_announce_channel(4, 5);
        crate::player::side_effects::announce_text(&app, 4, &format!("⚠️ 재생에 실패해서 다음 곡으로 넘어가요: {TITLE}")).await;
        silent(&next());

        // 명령의 답·버튼의 답·그냥 글 — 따로 막지 않아도 기본값이 막는다.
        let http = &*http;
        let _ = ChannelId::new(5).send_message(http, CreateMessage::new().content(TITLE)).await;
        silent(&next());
        let _ = CreateInteractionResponseFollowup::new().content(TITLE).execute(http, (None, "t")).await;
        silent(&next());
        for reply in [CreateInteractionResponse::Message, CreateInteractionResponse::UpdateMessage] {
            let reply = reply(CreateInteractionResponseMessage::new().content(TITLE));
            let _ = reply.execute(http, (InteractionId::new(6), "t")).await;
            silent(&next());
        }
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod wiring_tests {
    /// `env!("CARGO_PKG_VERSION")` 이 이제 **루트가 아니라 `mc-app`** 을 읽는다.
    ///
    /// 그 값이 나가는 곳이 둘이다 — `/상태` 임베드(`commands/handlers.rs`)와
    /// 바깥으로 나가는 HTTP User-Agent(`web/remote.rs`). 릴리스 때 루트만 올리면
    /// **아무것도 실패하지 않은 채** 봇이 옛 버전을 보고하게 된다.
    ///
    /// 두 매니페스트를 컴파일 시점에 같이 읽어 못 박는다.
    #[test]
    fn the_two_manifests_agree_on_the_version() {
        fn version_of(manifest: &str) -> &str {
            manifest
                .lines()
                .find(|line| line.trim_start().starts_with("version"))
                .and_then(|line| line.split('"').nth(1))
                .expect("version 줄이 있어야 한다")
        }
        let root = version_of(include_str!("../../../Cargo.toml"));
        let mine = version_of(include_str!("../Cargo.toml"));
        assert_eq!(
            root, mine,
            "루트와 mc-app 의 버전이 갈라졌다 — /상태 와 User-Agent 가 {mine} 를 보고하는데              배포본은 {root} 다. 두 Cargo.toml 을 같이 올려야 한다."
        );
        /* `assert_eq!(mine, env!("CARGO_PKG_VERSION"))` 은 넣지 않는다 —
         * 둘 다 같은 매니페스트를 같은 컴파일에서 읽으므로 항상 참이다.
         * 값어치 있는 것은 위의 **루트 ↔ mc-app** 비교 하나뿐이다. */
    }
}
