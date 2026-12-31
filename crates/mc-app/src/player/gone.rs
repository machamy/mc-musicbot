//! 비공개·삭제된 곡을 대기열에서 빼고 채팅에 알린다.
//!
//! 무엇이 「없어진 곡」인지는 [`gone_reason`] 이 정한다. 여기서는 **한꺼번에 너무 많이 빼지 않는지** 보고, 빼고,
//! 연달아 뺀 것을 한 메시지로 묶어 알린다. 저장된 재생목록과 최근 기록은 건드리지 않는다.

use crate::app::App;
use crate::media::ytdlp::gone_reason;
use crate::models::TrackRef;
use crate::player::coordinator::Coordinator;
use crate::player::manager::PlayerManager;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 이 시간 안에 이만큼(서로 다른 영상, 모든 서버 합쳐서)까지만 뺀다.
///
/// 유튜브나 yt-dlp 가 잘못되어 멀쩡한 곡까지 「비공개」라고 하는 날, 대기열이 통째로 비는 것을 막는다.
/// 넘으면 안 빼고 예전처럼 넘기기만 하고, 정말 없어진 곡이면 다음 바퀴에 빠진다. 실제로 연달아 나온 것은 세 곡이었다.
const BURST_WINDOW: Duration = Duration::from_secs(600);
const BURST_LIMIT: usize = 6;

/// 마지막으로 뺀 뒤 이만큼 조용하면 알린다. 못 트는 곡 하나에 7~8초가 걸려서 이보다 짧으면 안 묶인다.
const NOTICE_QUIET: Duration = Duration::from_secs(20);
/// 계속 빠지더라도 처음 뺀 뒤 이만큼 지나면 알린다.
const NOTICE_MAX: Duration = Duration::from_secs(60);

struct Pending {
    songs: Vec<(String, &'static str)>,
    first: Instant,
    last: Instant,
}

#[derive(Default)]
pub struct GoneSongs {
    /// 최근에 뺀 영상과 그 시각.
    recent: Mutex<Vec<(Instant, String)>>,
    /// 서버별로 아직 안 알린 곡.
    pending: Mutex<HashMap<u64, Pending>>,
}

/// 실패를 보고 한 일.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// 없어진 것이 확실하지 않다.
    NotGone,
    /// 없어졌다는데 너무 많이 몰렸다. 안 뺀다.
    TooMany(&'static str),
    /// 대기열에서 뺀 개수. 그 사이 누가 먼저 뺐으면 0.
    Dropped(usize, &'static str),
}

impl GoneSongs {
    /// 이 영상을 빼도 되나. 이미 뺀 영상이면 언제나 된다(다른 서버에도 있을 수 있다).
    fn admit(&self, video: &str, now: Instant) -> bool {
        let mut recent = self.recent.lock().unwrap();
        recent.retain(|(at, _)| now.saturating_duration_since(*at) < BURST_WINDOW);
        if recent.iter().any(|(_, seen)| seen == video) {
            return true;
        }
        if recent.len() >= BURST_LIMIT {
            return false;
        }
        recent.push((now, video.to_string()));
        true
    }

    async fn judge(
        &self,
        player: &PlayerManager,
        guild_id: u64,
        track: &TrackRef,
        error: &str,
        failed: Option<&str>,
        now: Instant,
    ) -> Verdict {
        let Some(reason) = gone_reason(error, &track.content_id) else {
            return Verdict::NotGone;
        };
        if !self.admit(&track.content_id, now) {
            return Verdict::TooMany(reason);
        }
        Verdict::Dropped(player.drop_video(guild_id, track, failed).await, reason)
    }

    /// 알릴 곡을 쌓는다. 이 서버에 기다리는 알림이 없었으면 `true` — 부른 쪽이 [`flush`] 를 띄운다.
    fn remember(&self, guild_id: u64, title: &str, reason: &'static str, now: Instant) -> bool {
        let mut pending = self.pending.lock().unwrap();
        let fresh = !pending.contains_key(&guild_id);
        let waiting =
            pending.entry(guild_id).or_insert_with(|| Pending { songs: Vec::new(), first: now, last: now });
        waiting.songs.push((title.to_string(), reason));
        waiting.last = now;
        fresh
    }

    /// 알릴 때가 됐으면 꺼내고, 아니면 더 기다릴 시간을 준다.
    fn due(&self, guild_id: u64, now: Instant) -> Result<Vec<(String, &'static str)>, Duration> {
        let mut pending = self.pending.lock().unwrap();
        let Some(waiting) = pending.get(&guild_id) else {
            return Ok(Vec::new());
        };
        let at = (waiting.last + NOTICE_QUIET).min(waiting.first + NOTICE_MAX);
        if at > now {
            return Err(at - now);
        }
        Ok(pending.remove(&guild_id).map(|waiting| waiting.songs).unwrap_or_default())
    }
}

/// 채팅에 쓸 말. 디스코드 한도(2000자)를 넘지 않게 제목은 자르고 열 곡까지만 적는다.
fn notice(songs: &[(String, &'static str)]) -> String {
    const SHOW: usize = 10;
    let line = |(title, reason): &(String, &'static str)| {
        let mut short: String = title.chars().take(80).collect();
        if short.len() < title.len() {
            short.push('…');
        }
        format!("「{short}」 ({reason})")
    };
    if let [only] = songs {
        return format!("🗑️ 이제 들을 수 없는 곡이라 대기열에서 뺐어요: {}", line(only));
    }
    let mut text = format!("🗑️ 이제 들을 수 없는 {}곡을 대기열에서 뺐어요.", songs.len());
    for song in songs.iter().take(SHOW) {
        text.push_str(&format!("\n• {}", line(song)));
    }
    if songs.len() > SHOW {
        text.push_str(&format!("\n• 외 {}곡", songs.len() - SHOW));
    }
    text
}

/// 받지 못한 이유가 「영상이 없어짐」이면 그 영상을 대기열에서 모두 빼고 알린다.
///
/// `failed` 는 트는 데 실패한 지금 곡의 항목 id(미리 받기면 `None`). `true` 면 이 실패는 여기서 끝났다 —
/// 지금 곡이었다면 이미 다음 곡이 앉아 있으니 **또 넘기지 말고** 다시 맞추기만 한다.
pub async fn drop_if_gone(
    app: &Arc<App>,
    coordinator: &Arc<Coordinator>,
    guild_id: u64,
    track: &TrackRef,
    error: &str,
    failed: Option<&str>,
) -> bool {
    let title = track.display_title();
    let video = &track.content_id;
    let judged = coordinator.gone.judge(&app.player, guild_id, track, error, failed, Instant::now());
    // 지금 곡까지 뺄 수 있으면 넘기기와 같은 차례에 한다 — 옛 소리가 새 곡 위에 남지 않게.
    let verdict = if failed.is_some() { coordinator.swap(app, guild_id, judged).await } else { judged.await };
    let (count, reason) = match verdict {
        Verdict::NotGone => return false,
        Verdict::TooMany(reason) => {
            app.log.warn(
                "Queue",
                &format!(
                    "'{title}' [{video}] 도 없어진 곡({reason})이라는데 안 뺐어요 — {}분 안에 {BURST_LIMIT}곡을 이미 뺐어요 (guild {guild_id}).",
                    BURST_WINDOW.as_secs() / 60
                ),
            );
            return false;
        }
        Verdict::Dropped(0, _) => return failed.is_some(),
        Verdict::Dropped(count, reason) => (count, reason),
    };
    app.log.warn(
        "Queue",
        &format!("없어진 곡을 대기열에서 뺐어요: '{title}' [{video}] {count}개 — {reason} (guild {guild_id}). 원문: {error}"),
    );
    coordinator.record_playback_failure(app, guild_id, "playback.failed.removed", title, error);
    if let Some(hook) = app.on_queue_sorted.get() {
        hook(guild_id);
    }
    if coordinator.gone.remember(guild_id, title, reason, Instant::now()) {
        tokio::spawn(flush(app.clone(), coordinator.clone(), guild_id));
    }
    true
}

/// 조용해질 때까지 기다렸다가 한 메시지로 알린다. 따로 돌아서 못 보내도 재생은 그대로다.
async fn flush(app: Arc<App>, coordinator: Arc<Coordinator>, guild_id: u64) {
    let songs = loop {
        match coordinator.gone.due(guild_id, Instant::now()) {
            Ok(songs) => break songs,
            Err(wait) => tokio::time::sleep(wait).await,
        }
    };
    if songs.is_empty() {
        return;
    }
    match crate::player::side_effects::try_announce_text(&app, guild_id, &notice(&songs)).await {
        Ok(()) => app.log.info("Queue", &format!("뺀 곡 {}개를 채팅에 알렸어요 (guild {guild_id}).", songs.len())),
        Err(error) => app.log.warn("Queue", &format!("뺀 곡 {}개를 채팅에 못 알렸어요 (guild {guild_id}): {error}", songs.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::QueueItem;
    use crate::player::manager::tests::{ask, cleanup, names, now, now_id, repeating, temp_player};

    const CLOSED: &str = "Video unavailable. This video is no longer available because the YouTube account associated with this video has been terminated.";
    const PRIVATE: &str = "Private video. If the owner of this video has granted you access, please sign in. Use --cookies-from-browser or --cookies for the authentication.";

    fn error(video: &str, said: &str) -> String {
        format!("WARNING: [youtube] {video}: One or more player clients are being asked to sign in; some (or all) formats may be missing without authentication. | ERROR: [youtube] {video}: {said}")
    }

    /// 여러 번 든 곡은 모두 빠지고, 나머지 순서는 그대로고, 다음 바퀴에도 안 돌아온다.
    #[tokio::test]
    async fn every_copy_leaves_and_the_rest_keeps_its_order() {
        let (player, remote, root) = temp_player("gone-copies");
        let gone = GoneSongs::default();
        repeating(&player, 1, &["a", "dead", "b", "c"]).await;
        let mut again = ask(1, "dead", 2);
        again.id = "1-dead-again".into();
        player.enqueue(1, again, false).await;
        // a 가 끝나고 dead 차례가 왔는데 못 튼다.
        let state = player.advance(1).await;
        assert_eq!(now(&state), "dead");
        let track = state.current_item.clone().unwrap().track;
        let verdict = gone.judge(&player, 1, &track, &error("dead", PRIVATE), Some(&now_id(&state)), Instant::now()).await;
        assert_eq!(verdict, Verdict::Dropped(2, "비공개 영상"));
        let state = player.get_state(1).await;
        assert_eq!((now(&state), names(&state)), ("b", vec!["c".to_string(), "a*".into()]));
        assert!(state.recent_tracks.iter().all(|track| track.content_id != "dead"));
        let mut order = Vec::new();
        for _ in 0..6 {
            order.push(now(&player.advance(1).await).to_string());
        }
        assert_eq!(order, ["c", "a", "b", "c", "a", "b"]);
        cleanup(player, remote, root);
    }

    /// 남은 곡의 순서는 **화면에 보이던 그대로**다. 공평제만 그 사람의 다음 곡이 한 라운드 당겨지는데, 사람이 ✕ 로 뺄 때와 같다.
    /// 저장된 순서가 화면보다 낡아 있어도(재정렬은 5초마다) 보이던 순서를 따른다.
    #[tokio::test]
    async fn the_queue_looks_the_same_as_when_a_person_removes_the_song() {
        use crate::remote::models::QueueSortMode;
        let (player, remote, root) = temp_player("gone-order");
        let gone = GoneSongs::default();
        for (index, (mode, shuffle)) in [
            (QueueSortMode::Score, false),
            (QueueSortMode::Fifo, false),
            (QueueSortMode::Fair, false),
            (QueueSortMode::Fifo, true),
        ]
        .into_iter()
        .enumerate()
        {
            let guild_id = 10 + index as u64;
            player.set_sort_mode(guild_id, mode);
            for (name, user) in [("a", 1), ("b", 1), ("dead", 1), ("c", 1), ("d", 2), ("e", 2), ("f", 3)] {
                player.enqueue(guild_id, ask(guild_id, name, user), false).await;
            }
            player.set_shuffle(guild_id, shuffle).await;
            // 저장된 순서는 그대로인데 화면의 순서만 바뀐 때.
            remote.set_manual_priority(guild_id, &format!("{guild_id}-f"), Some(5)).unwrap();
            let mut seen = names(&player.get_state(guild_id).await);
            assert_eq!(seen[0], "f", "{mode:?}");
            let dead = ask(guild_id, "dead", 1);
            gone.judge(&player, guild_id, &dead.track, &error("dead", PRIVATE), None, Instant::now()).await;
            let after = names(&player.get_state(guild_id).await);

            player.enqueue(guild_id, QueueItem { id: format!("{guild_id}-again"), ..dead }, false).await;
            player.cancel_by_id(guild_id, &format!("{guild_id}-again"), 1).await;
            assert_eq!(after, names(&player.get_state(guild_id).await), "{mode:?} 손으로 뺀 것과 달라요");
            if mode != QueueSortMode::Fair {
                seen.retain(|name| name != "dead");
                assert_eq!(after, seen, "{mode:?} 셔플 {shuffle}");
            }
        }
        cleanup(player, remote, root);
    }

    /// 미리 받다가 알았을 때는 지금 나오는 곡을 건드리지 않는다. 대소문자만 다른 ID 는 다른 영상이다.
    #[tokio::test]
    async fn prefetching_never_touches_the_current_song() {
        let (player, remote, root) = temp_player("gone-prefetch");
        let gone = GoneSongs::default();
        repeating(&player, 1, &["dead", "x", "DEAD"]).await;
        let mut again = ask(1, "dead", 2);
        again.id = "1-dead-again".into();
        player.enqueue(1, again.clone(), false).await;
        let before = now_id(&player.get_state(1).await);
        let verdict = gone.judge(&player, 1, &again.track, &error("dead", CLOSED), None, Instant::now()).await;
        assert_eq!(verdict, Verdict::Dropped(1, "올린 계정이 없어짐"));
        let state = player.get_state(1).await;
        assert_eq!((now_id(&state), names(&state)), (before, vec!["x".to_string(), "DEAD".into()]));
        cleanup(player, remote, root);
    }

    /// 받는 사이 누가 넘겨 다음 곡이 나오고 있으면, 그 곡은 그대로 두고 돌아간 사본만 뺀다.
    #[tokio::test]
    async fn a_song_skipped_meanwhile_does_not_take_the_next_one_with_it() {
        let (player, remote, root) = temp_player("gone-race");
        let gone = GoneSongs::default();
        repeating(&player, 1, &["dead", "a", "b"]).await;
        let failed = player.get_state(1).await.current_item.unwrap();
        player.skip(1).await;
        gone.judge(&player, 1, &failed.track, &error("dead", PRIVATE), Some(&failed.id), Instant::now()).await;
        let state = player.get_state(1).await;
        assert_eq!((now(&state), names(&state)), ("a", vec!["b".to_string()]));
        cleanup(player, remote, root);
    }

    /// 로그인 만료·봇 확인·요청 제한에는 한 곡도 안 빠진다.
    #[tokio::test]
    async fn a_bad_login_or_a_rate_limit_drops_nothing() {
        let (player, remote, root) = temp_player("gone-login");
        let gone = GoneSongs::default();
        repeating(&player, 1, &["a", "b", "c", "d"]).await;
        for said in [
            "Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser or --cookies for the authentication.",
            "Video unavailable. This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour.",
            "Video unavailable",
        ] {
            for _ in 0..4 {
                let item = player.get_state(1).await.current_item.unwrap();
                let error = error(&item.track.content_id, said);
                let verdict = gone.judge(&player, 1, &item.track, &error, Some(&item.id), Instant::now()).await;
                assert_eq!(verdict, Verdict::NotGone);
                player.skip(1).await;
            }
        }
        let item = player.get_state(1).await.current_item.unwrap();
        let expired = format!("WARNING: [youtube] The provided YouTube account cookies are no longer valid. | {}", error(&item.track.content_id, PRIVATE));
        assert_eq!(gone.judge(&player, 1, &item.track, &expired, Some(&item.id), Instant::now()).await, Verdict::NotGone);
        assert_eq!(player.get_state(1).await.upcoming.len(), 3);
        cleanup(player, remote, root);
    }

    /// 2026-12-29 의 하루: 12곡이 띄엄띄엄, 한 곳에서는 세 곡이 연달아. 한 바퀴에 모두 빠진다.
    #[tokio::test]
    async fn the_twelve_songs_we_actually_have_all_leave_in_one_lap() {
        let (player, remote, root) = temp_player("gone-twelve");
        let gone = GoneSongs::default();
        let minutes = [73, 119, 153, 156, 186, 195, 248, 314, 315, 315, 335, 343];
        let ids: Vec<String> = (0..12).map(|n| format!("dead{n}")).collect();
        repeating(&player, 1, &["ok"]).await;
        for id in &ids {
            player.enqueue(1, ask(1, id, 1), false).await;
        }
        let start = Instant::now();
        for (id, minute) in ids.iter().zip(minutes) {
            let track = ask(1, id, 1).track;
            let at = start + Duration::from_secs(minute * 60);
            let said = if id == "dead3" || id == "dead4" { CLOSED } else { PRIVATE };
            let verdict = gone.judge(&player, 1, &track, &error(id, said), None, at).await;
            assert!(matches!(verdict, Verdict::Dropped(1, _)), "{id}: {verdict:?}");
        }
        assert_eq!(names(&player.get_state(1).await), Vec::<String>::new());
        cleanup(player, remote, root);
    }

    /// 한꺼번에 몰리면 멈추고, 시간이 지나면 다시 뺀다.
    #[tokio::test]
    async fn a_sudden_flood_stops_the_dropping() {
        let (player, remote, root) = temp_player("gone-flood");
        let gone = GoneSongs::default();
        let ids: Vec<String> = (0..20).map(|n| format!("v{n}")).collect();
        repeating(&player, 1, &ids.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let start = Instant::now();
        for id in &ids[1..] {
            gone.judge(&player, 1, &ask(1, id, 1).track, &error(id, PRIVATE), None, start).await;
        }
        assert_eq!(player.get_state(1).await.upcoming.len(), 19 - BURST_LIMIT);
        let last = ask(1, "v19", 1).track;
        let verdict = gone.judge(&player, 1, &last, &error("v19", PRIVATE), None, start + BURST_WINDOW).await;
        assert_eq!(verdict, Verdict::Dropped(1, "비공개 영상"));
        cleanup(player, remote, root);
    }

    /// 7~8초 간격으로 빠진 세 곡은 한 메시지로 나간다. 끝없이 미루지는 않는다.
    #[test]
    fn songs_dropped_in_a_row_share_one_message() {
        let gone = GoneSongs::default();
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        assert!(gone.remember(1, "가", "비공개 영상", at(0)));
        assert!(!gone.remember(1, "나", "비공개 영상", at(8)));
        assert!(!gone.remember(1, "다", "올린 계정이 없어짐", at(15)));
        assert_eq!(gone.due(1, at(20)), Err(Duration::from_secs(15)));
        let text = notice(&gone.due(1, at(35)).unwrap());
        assert_eq!(text, "🗑️ 이제 들을 수 없는 3곡을 대기열에서 뺐어요.\n• 「가」 (비공개 영상)\n• 「나」 (비공개 영상)\n• 「다」 (올린 계정이 없어짐)");
        assert!(gone.remember(1, "라", "비공개 영상", at(100)), "다음 알림은 새로 시작한다");
        for second in (110..=160).step_by(10) {
            gone.remember(1, "마", "비공개 영상", at(second));
        }
        assert_eq!(gone.due(1, at(160)).unwrap().len(), 7);
        assert_eq!(gone.due(1, at(200)), Ok(Vec::new()));
    }

    #[test]
    fn a_notice_always_fits_in_one_message() {
        let songs = vec![("긴".repeat(300), "올린 사람이 지운 영상"); 40];
        let text = notice(&songs);
        assert!(text.chars().count() < 2000 && text.ends_with("외 30곡"));
        assert_eq!(notice(&songs[..1]).matches('…').count(), 1);
    }
}
