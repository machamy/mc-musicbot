//! 재생의 겹침을 **순서를 정해 놓고** 재현한다. 디스코드·다운로드만 가짜이고, 대기열·코디네이터·songbird 트랙은 진짜다.

use super::*;
use crate::models::{ProviderKind, QueueItem, TrackRef};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tokio::sync::Semaphore;

const GUILD: u64 = 9;

/// 곡 공급 — 받는 때를 시험이 정하고, 무엇이 언제 어디부터 나왔는지 적는다.
#[derive(Default)]
pub(crate) struct FakeSongs {
    /// (제목, 시작 위치, 핸들) — 소리가 난 순서.
    opened: std::sync::Mutex<Vec<(String, Duration, TrackHandle)>>,
    /// 소리를 낸 항목 id — 같은 곡을 다시 틀었는지는 제목이 아니라 이것으로 본다.
    ids: std::sync::Mutex<Vec<String>>,
    /// 받기를 시작한 제목.
    preparing: std::sync::Mutex<Vec<String>>,
    /// 여기 있는 제목은 표를 줄 때까지 받기가 안 끝난다.
    held: std::sync::Mutex<HashMap<String, Arc<Semaphore>>>,
    broken: std::sync::Mutex<HashSet<String>>,
    /// 비공개가 된 제목.
    private: std::sync::Mutex<HashSet<String>>,
    stop: Arc<AtomicBool>,
}

impl FakeSongs {
    pub(super) async fn prepare(&self, item: &QueueItem) -> Result<(), String> {
        let title = item.track.display_title().to_string();
        self.preparing.lock().unwrap().push(title.clone());
        let gate = self.held.lock().unwrap().get(&title).cloned();
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
        if self.private.lock().unwrap().contains(&title) {
            return Err(format!("ERROR: [youtube] {title}: Private video. If the owner of this video has granted you access, please sign in."));
        }
        if self.broken.lock().unwrap().contains(&title) { Err(format!("{title} 받기 실패(시험)")) } else { Ok(()) }
    }

    pub(super) fn open(&self, item: &QueueItem) -> TrackHandle {
        let handle = run_song(self.stop.clone());
        self.ids.lock().unwrap().push(item.id.clone());
        let offset = Duration::from_secs_f64(item.start_offset.as_secs_f64());
        self.opened.lock().unwrap().push((item.track.display_title().into(), offset, handle.clone()));
        handle
    }

    fn hold(&self, title: &str) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.held.lock().unwrap().insert(title.into(), gate.clone());
        gate
    }

    fn titles(&self) -> Vec<String> {
        self.opened.lock().unwrap().iter().map(|(title, ..)| title.clone()).collect()
    }

    fn prepared(&self, title: &str) -> usize {
        self.preparing.lock().unwrap().iter().filter(|seen| *seen == title).count()
    }

    /// 지금 소리가 나고 있는 곡들.
    async fn sounding(&self) -> Vec<String> {
        let all = self.opened.lock().unwrap().clone();
        let mut out = Vec::new();
        for (title, _, handle) in all {
            // 묻는 순간에 치워진 트랙은 첫 물음에 답하지 않는다([`a_track_removed_while_asked_never_answers`]).
            // 정말 치워졌으면 다시 물을 때 바로 「없음」이고, 믹서가 멎은 것이면 또 답이 없어 여기서 실패한다.
            let mut probe = probe_track(&handle).await;
            if matches!(probe, TrackProbe::Slow) {
                probe = probe_track(&handle).await;
            }
            match probe {
                TrackProbe::Alive(info) if !info.playing.is_done() => out.push(title),
                TrackProbe::Slow => panic!("믹서가 멎었다: {title}"),
                _ => {}
            }
        }
        out
    }
}

/// 진짜 songbird 믹서에서 도는 조용한 노래.
fn run_song(stop: Arc<AtomicBool>) -> TrackHandle {
    use songbird::driver::bench_internals::{mixer::Mixer, track_context};
    let (handle, context) = track_context(speech_track(vec![0; 48_000 * 8 * 20], 1.0));
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let (mut mixer, listeners) = Mixer::mock(runtime, true);
        mixer.add_track(context).ok().unwrap();
        let (mut scheduler, _kept) = songbird::driver::MockScheduler::from_mixers(None, vec![(mixer, listeners)]);
        while !stop.load(Ordering::Relaxed) {
            scheduler.core.run_once();
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    handle
}

pub(crate) struct Room {
    app: Arc<App>,
    songs: Arc<FakeSongs>,
    root: std::path::PathBuf,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.songs.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn song(title: &str, user: u64) -> QueueItem {
    let track = TrackRef {
        provider: ProviderKind::YouTube,
        content_id: title.into(),
        source_url: format!("https://example.test/{title}"),
        title: Some(title.into()),
        artist: None,
        duration: Some(CsTimeSpan::from_secs_f64(200.0)),
        variant_key: None,
        is_live: false,
    };
    QueueItem::new_user(track, "사람".into(), Some(user))
}

impl Room {
    /// `titles` 를 담아 둔 서버. 첫 곡이 지금 곡이지만 아직 소리는 안 난다.
    async fn new(titles: &[&str]) -> Self {
        let root = std::env::temp_dir().join(format!("mc-play-{}-{}", std::process::id(), crate::models::uuid_like()));
        std::fs::create_dir_all(&root).unwrap();
        let app = App::new(crate::config::Config {
            token: String::new(),
            register_guild_id: None,
            bot_owner_user_id: 0,
            data_root: root.clone(),
            tools_root: root.join("tools"),
            yt_dlp_path: root.join("none").to_string_lossy().into_owned(),
            ffmpeg_path: root.join("none").to_string_lossy().into_owned(),
            config_dir: root.clone(),
            portable_root: root.clone(),
            profile_about: Default::default(),
        });
        let songs = Arc::new(FakeSongs::default());
        *app.coordinator.fake.lock().unwrap() = Some(songs.clone());
        app.player.set_autoplay(GUILD, false).await;
        app.player.connect_voice(GUILD, 5).await;
        for title in titles {
            app.player.enqueue(GUILD, song(title, 1), false).await;
        }
        Self { app, songs, root }
    }

    async fn sync(&self) {
        self.app.coordinator.sync_guild(&self.app, GUILD).await;
    }

    fn sync_later(&self) -> tokio::task::JoinHandle<()> {
        let app = self.app.clone();
        tokio::spawn(async move { app.coordinator.sync_guild(&app, GUILD).await })
    }

    /// 명령·버튼·웹의 넘기기와 같은 길.
    async fn skip(&self, by: u64) -> bool {
        let id = self.current_id().await;
        let skip = self.app.player.skip_item(GUILD, id.as_deref(), Some(by));
        self.app.coordinator.swap(&self.app, GUILD, skip).await
    }

    /// 「바로 틀어줘」와 같은 길. 지금 곡이 됐으면 참.
    async fn cut_in(&self, title: &str, by: u64) -> bool {
        let cut = self.app.player.cut_in(GUILD, song(title, by), |_, _, _| Ok::<(), ()>(()));
        let (state, id) = self.app.coordinator.swap(&self.app, GUILD, cut).await.unwrap();
        state.current_item.is_some_and(|now| now.id == id)
    }

    async fn end(&self, (item, generation): &(String, u64)) {
        self.app.coordinator.song_ended(&self.app, GUILD, item, *generation).await;
    }

    async fn current_id(&self) -> Option<String> {
        self.app.player.get_state(GUILD).await.current_item.map(|item| item.id)
    }

    async fn current(&self) -> Option<String> {
        self.app.player.get_state(GUILD).await.current_item.map(|item| item.track.display_title().to_string())
    }

    /// 지금 나오는 소리의 (항목 id, 세대).
    async fn playing(&self) -> (String, u64) {
        let sessions = self.app.coordinator.sessions.lock().await;
        let session = sessions.get(&GUILD).expect("소리가 나고 있어야 한다");
        (session.item_id.clone(), session.generation)
    }
}

/// `what` 이 될 때까지. 안 되면 거짓(시험이 멈추지 않게).
async fn wait(limit: Duration, what: impl Fn() -> bool) -> bool {
    let started = std::time::Instant::now();
    while !what() {
        if started.elapsed() > limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    true
}

/// 곡이 저절로 끝났다는 신호가, 같은 순간의 넘기기·바로보다 **늦게** 처리되는 순서.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_end_does_not_skip_another_song() {
    let room = Room::new(&["하나", "둘", "셋"]).await;
    room.sync().await;
    let (item, generation) = room.playing().await;
    room.app.player.skip(GUILD).await;
    room.app.coordinator.song_ended(&room.app, GUILD, &item, generation).await;
    assert_eq!(room.current().await.as_deref(), Some("둘"));

    let room = Room::new(&["하나", "둘"]).await;
    room.sync().await;
    let (item, generation) = room.playing().await;
    room.app.player.cut_in(GUILD, song("바로", 2), |_, _, _| Ok::<(), ()>(())).await.unwrap();
    room.app.coordinator.song_ended(&room.app, GUILD, &item, generation).await;
    assert_eq!(room.current().await.as_deref(), Some("바로"));
}

/// 두 요청이 둘 다 「아직 소리가 없다」를 보고 같은 곡을 받는 순서.
#[tokio::test(flavor = "multi_thread")]
async fn two_requests_start_the_song_once() {
    let room = Room::new(&["하나"]).await;
    let gate = room.songs.hold("하나");
    let first = room.sync_later();
    assert!(wait(Duration::from_secs(3), || room.songs.prepared("하나") == 1).await);
    let second = room.sync_later();
    // 막아 두지 않았으면 여기서 둘 다 받기에 들어가 있다.
    wait(Duration::from_millis(400), || room.songs.prepared("하나") == 2).await;
    gate.add_permits(2);
    tokio::time::timeout(Duration::from_secs(5), async { first.await.unwrap(); second.await.unwrap() }).await.unwrap();
    assert_eq!(room.songs.titles(), ["하나"], "한 번만 튼다");
    assert_eq!(room.songs.sounding().await, ["하나"]);
}

/// 누가 넘긴 직후 다른 사람이 「바로」를 부르는 순서.
#[tokio::test(flavor = "multi_thread")]
async fn a_song_someone_just_skipped_to_is_kept() {
    let room = Room::new(&["하나", "둘", "셋"]).await;
    let id = room.current_id().await;
    assert!(room.app.player.skip_item(GUILD, id.as_deref(), Some(1)).await);
    let (state, _) = room.app.player.cut_in(GUILD, song("바로", 2), |_, _, _| Ok::<(), ()>(())).await.unwrap();
    assert_eq!(state.current_item.unwrap().track.display_title(), "둘");
    assert_eq!(state.upcoming[0].track.display_title(), "바로");
}

/// 넘기기로 나온 곡도 「바로」로 나온 곡과 같다 — 넘긴 사람 자신은 바꿀 수 있고, 저절로·실패로 나온 곡은 지키지 않는다.
#[tokio::test(flavor = "multi_thread")]
async fn every_way_of_moving_on_protects_the_new_song() {
    for way in ["skip", "skipto", "previous", "cancel"] {
        for (asker, wins) in [(1, true), (2, false)] {
            let room = Room::new(&["하나", "둘", "셋"]).await;
            let player = &room.app.player;
            let id = room.current_id().await;
            match way {
                "skip" => assert!(player.skip_item(GUILD, id.as_deref(), Some(1)).await),
                "skipto" => drop(player.skip_to(GUILD, 2, id.as_deref(), 1).await.unwrap()),
                "cancel" => drop(player.cancel_by_id(GUILD, &id.unwrap(), 1).await),
                _ => {
                    player.advance(GUILD).await;
                    player.previous(GUILD, 1).await;
                }
            }
            assert_eq!(room.cut_in("바로", asker).await, wins, "{way}: {asker}");
        }
    }
    let room = Room::new(&["하나", "둘", "셋"]).await;
    let id = room.current_id().await.unwrap();
    assert!(room.app.player.advance_item(GUILD, &id).await.1);
    assert!(room.cut_in("바로", 2).await, "저절로 넘어간 곡은 예전처럼 바뀐다");
    let room = Room::new(&["하나", "둘", "셋"]).await;
    let id = room.current_id().await;
    assert!(room.app.player.skip_item(GUILD, id.as_deref(), None).await);
    assert!(room.cut_in("바로", 2).await, "실패로 넘어간 곡은 예전처럼 바뀐다");
}

/// 끝난 곡을 보고 누른 넘기기·건너뛰기·위치 옮기기는 새로 나온 곡에 닿지 않는다.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_for_the_ended_song_leaves_the_next_one_alone() {
    let room = Room::new(&["하나", "둘", "셋"]).await;
    room.sync().await;
    let first = room.playing().await;
    room.end(&first).await;
    let old = Some(first.0.as_str());
    let (app, player) = (&room.app, &room.app.player);
    assert!(!app.coordinator.swap(app, GUILD, player.skip_item(GUILD, old, Some(1))).await);
    assert!(app.coordinator.swap(app, GUILD, player.skip_to(GUILD, 1, old, 1)).await.is_err());
    assert!(!app.coordinator.seek_item(app, GUILD, &first.0, CsTimeSpan::from_secs_f64(50.0)).await);
    assert_eq!(room.current().await.as_deref(), Some("둘"));
    assert_eq!(room.songs.sounding().await, ["둘"], "새 곡이 끊기지 않는다");
}

/// 이미 새 곡이 **나오고 있을 때** 옛 곡의 끝 신호가 와도 새 곡은 끊기지 않는다. 위치를 옮긴 같은 곡도 그렇다.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_end_does_not_touch_the_new_sound() {
    let room = Room::new(&["하나", "둘", "셋"]).await;
    room.sync().await;
    let first = room.playing().await;
    assert!(room.skip(1).await);
    room.sync().await;
    room.end(&first).await;
    let second = room.playing().await;
    assert!(room.app.coordinator.seek_item(&room.app, GUILD, &second.0, CsTimeSpan::from_secs_f64(50.0)).await);
    room.sync().await;
    room.end(&second).await;
    assert_eq!(room.songs.titles(), ["하나", "둘", "둘"]);
    assert_eq!(room.songs.opened.lock().unwrap()[2].1, Duration::from_secs(50));
    assert_eq!(room.songs.sounding().await, ["둘"]);
}

/// songbird 는 상태를 묻는 순간 트랙이 치워지면 **영영 답하지 않는다**(물음이 받는 쪽 없는 통로에 남는다).
/// 그래서 봇은 언제나 [`probe_track`] 으로 시한을 두고 묻고, 맨 `get_info()` 로 기다리지 않는다.
#[tokio::test]
async fn a_track_removed_while_asked_never_answers() {
    let asked_then_removed = || {
        let (handle, context) = songbird::driver::bench_internals::track_context(speech_track(vec![0; 8], 1.0));
        (handle, async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(context);
        })
    };
    let (handle, remove) = asked_then_removed();
    let (raw, ()) = tokio::join!(tokio::time::timeout(TRACK_PROBE_TIMEOUT * 2, handle.get_info()), remove);
    assert!(raw.is_err(), "songbird 가 이제 답한다 — 이 대비를 없애도 된다");
    let (handle, remove) = asked_then_removed();
    let (probe, ()) = tokio::join!(probe_track(&handle), remove);
    assert!(matches!(probe, TrackProbe::Slow));
    assert!(matches!(probe_track(&handle).await, TrackProbe::Gone), "다시 물으면 바로 안다");
}

/// 저절로 끝나면 언제나 다음으로 간다(2026-06-21 회귀) — 반복 없음·한 곡·전체 반복·자동 재생.
#[tokio::test(flavor = "multi_thread")]
async fn a_natural_end_always_moves_on() {
    let play = async |mode: crate::models::RepeatMode, rounds: usize| {
        let room = Room::new(&["하나", "둘"]).await;
        room.app.player.set_repeat(GUILD, mode).await;
        room.sync().await;
        for _ in 0..rounds {
            let now = room.playing().await;
            room.end(&now).await;
        }
        (room.songs.titles(), room.songs.sounding().await)
    };
    use crate::models::RepeatMode::*;
    let own = |titles: &[&str]| titles.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    assert_eq!(play(Off, 1).await, (own(&["하나", "둘"]), own(&["둘"])));
    assert_eq!(play(Off, 2).await, (own(&["하나", "둘"]), own(&[])));
    assert_eq!(play(Track, 2).await, (own(&["하나", "하나", "하나"]), own(&["하나"])));
    assert_eq!(play(Queue, 3).await, (own(&["하나", "둘", "하나", "둘"]), own(&["둘"])));

    let room = Room::new(&["하나"]).await;
    room.sync().await;
    let now = room.playing().await;
    room.app.player.set_autoplay(GUILD, true).await;
    room.app.player.set_preview(GUILD, QueueItem::new_autoplay(song("추천", 1).track));
    room.end(&now).await;
    assert_eq!(room.songs.titles(), ["하나", "추천"]);
}

/// 막 끝난 곡의 신호가 오기 전에 다른 요청이 맞추기를 해도, 끝난 곡이 처음부터 다시 나오지 않는다.
/// 신호 없이 죽은 소리는 전처럼 다시 튼다.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_right_at_the_end_does_not_replay_the_song() {
    let room = Room::new(&["하나", "둘"]).await;
    room.sync().await;
    let first = room.playing().await;
    let _ = room.songs.opened.lock().unwrap()[0].2.stop();
    assert!(room.songs.sounding().await.is_empty());
    let request = room.sync_later();
    tokio::time::sleep(Duration::from_millis(100)).await;
    room.end(&first).await;
    request.await.unwrap();
    assert_eq!(room.songs.titles(), ["하나", "둘"]);

    let _ = room.songs.opened.lock().unwrap()[1].2.stop();
    room.sync().await;
    assert_eq!(room.songs.titles(), ["하나", "둘", "둘"], "신호 없이 죽으면 다시 튼다");
}

/// 받는 중인 곡을 넘기면 다음 곡이 **그 받기를 기다리지 않고** 나온다. 늦게 받은 옛 곡은 나오지 않는다.
#[tokio::test(flavor = "multi_thread")]
async fn skipping_a_downloading_song_does_not_wait_for_it() {
    let room = Room::new(&["하나", "둘"]).await;
    let gate = room.songs.hold("하나");
    let stuck = room.sync_later();
    assert!(wait(Duration::from_secs(3), || room.songs.prepared("하나") == 1).await);
    let started = std::time::Instant::now();
    assert!(room.skip(1).await);
    room.sync().await;
    let took = started.elapsed();
    assert_eq!(room.songs.sounding().await, ["둘"]);
    assert!(took < Duration::from_secs(1), "{took:?}");
    gate.add_permits(1);
    stuck.await.unwrap();
    assert_eq!(room.songs.titles(), ["둘"]);
    assert_eq!(room.songs.sounding().await, ["둘"]);
}

/// 받는 동안 누른 일시정지·볼륨·위치 옮기기가 새로 나오는 소리에 그대로 먹는다.
#[tokio::test(flavor = "multi_thread")]
async fn what_changed_while_downloading_counts() {
    let room = Room::new(&["하나"]).await;
    let gate = room.songs.hold("하나");
    let start = room.sync_later();
    assert!(wait(Duration::from_secs(3), || room.songs.prepared("하나") == 1).await);
    let (player, coordinator) = (&room.app.player, &room.app.coordinator);
    player.pause(GUILD).await;
    coordinator.apply_pause(GUILD, true).await;
    let volume = player.set_volume(GUILD, 40).await.effective_volume;
    let id = room.current_id().await.unwrap();
    assert!(coordinator.seek_item(&room.app, GUILD, &id, CsTimeSpan::from_secs_f64(30.0)).await);
    gate.add_permits(1);
    start.await.unwrap();
    let (_, offset, handle) = room.songs.opened.lock().unwrap()[0].clone();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let info = handle.get_info().await.unwrap();
    assert_eq!(offset, Duration::from_secs(30));
    assert!(matches!(info.playing, songbird::tracks::PlayMode::Pause), "{:?}", info.playing);
    assert!((info.volume - volume as f32 / 100.0).abs() < 0.001, "{}", info.volume);

    player.resume(GUILD).await;
    coordinator.apply_pause(GUILD, false).await;
    room.sync().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(matches!(handle.get_info().await.unwrap().playing, songbird::tracks::PlayMode::Play));
    assert_eq!(room.songs.titles(), ["하나"], "이어 틀 때 다시 시작하지 않는다");
}

/// 못 트는 곡은 지나가고, 계속 못 틀면 멈춘다 — 예전과 같다.
#[tokio::test(flavor = "multi_thread")]
async fn broken_songs_are_passed_and_a_streak_stops() {
    let room = Room::new(&["하나", "둘", "셋"]).await;
    room.songs.broken.lock().unwrap().extend(["하나".to_string(), "둘".into()]);
    room.sync().await;
    assert_eq!(room.songs.titles(), ["셋"]);
    assert_eq!(room.current().await.as_deref(), Some("셋"));

    let titles = ["1", "2", "3", "4", "5", "6", "7"];
    let room = Room::new(&titles).await;
    room.songs.broken.lock().unwrap().extend(titles.map(String::from));
    room.sync().await;
    assert_eq!(room.current().await.as_deref(), Some("5"), "연속 {MAX_CONSECUTIVE_PLAY_FAILS}번에서 멈춘다");
    assert_eq!(room.songs.preparing.lock().unwrap().len(), MAX_CONSECUTIVE_PLAY_FAILS as usize);
}

/// 받다가 실패한 바로 그때 누가 이미 넘겼으면 한 곡 더 넘어가지 않고, 넘긴 곡을 실패로 세지도 않는다.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_after_a_skip_does_not_skip_again() {
    let room = Room::new(&["하나", "둘", "셋"]).await;
    room.songs.broken.lock().unwrap().insert("하나".into());
    let gate = room.songs.hold("하나");
    let failing = room.sync_later();
    assert!(wait(Duration::from_secs(3), || room.songs.prepared("하나") == 1).await);
    assert!(room.skip(1).await);
    gate.add_permits(1);
    failing.await.unwrap();
    assert_eq!(room.current().await.as_deref(), Some("둘"));
    assert_eq!(room.songs.titles(), ["둘"]);
    assert!(room.app.coordinator.play_fail.lock().await.is_empty());
}

/// 전체 반복에서 비공개가 된 곡은 한 번에 빠지고 바로 다음 곡 **하나**가 나온다. 받는 사이 누가 이미 넘겼으면
/// 넘긴 곡이 그대로 나오고, 돌아간 사본만 빠진다.
#[tokio::test(flavor = "multi_thread")]
async fn a_song_gone_private_leaves_without_taking_another() {
    for skipped in [false, true] {
        let room = Room::new(&["없음", "하나", "둘"]).await;
        room.app.player.set_repeat(GUILD, crate::models::RepeatMode::Queue).await;
        room.songs.private.lock().unwrap().insert("없음".into());
        let gate = room.songs.hold("없음");
        let failing = room.sync_later();
        assert!(wait(Duration::from_secs(3), || room.songs.prepared("없음") == 1).await);
        if skipped {
            assert!(room.skip(1).await);
            room.sync().await;
        }
        gate.add_permits(1);
        failing.await.unwrap();
        assert_eq!(room.songs.titles(), ["하나"], "넘김={skipped}");
        assert_eq!(room.songs.sounding().await, ["하나"]);
        let state = room.app.player.get_state(GUILD).await;
        let queue: Vec<_> = state.upcoming.iter().map(|item| item.track.display_title().to_string()).collect();
        assert_eq!(queue, ["둘"], "넘김={skipped}");
        assert!(room.app.coordinator.play_fail.lock().await.is_empty(), "연속 실패로 세지 않는다");
    }
}

/// 나오다 끊긴 곡은 그 자리부터 잇는다. 기다리는 2초 사이 다음 곡이 됐으면 그 곡을 건드리지 않는다.
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_stream_resumes_only_its_own_song() {
    let resume = async |room: &Room| {
        let (item, generation) = room.playing().await;
        room.app
            .coordinator
            .schedule_resume(&room.app, GUILD, &item, generation, Duration::from_secs(70), false)
            .await;
    };
    let room = Room::new(&["하나", "둘"]).await;
    room.sync().await;
    resume(&room).await;
    assert!(wait(Duration::from_secs(5), || room.songs.titles().len() == 2).await);
    assert_eq!(room.songs.opened.lock().unwrap()[1].1, Duration::from_secs(70));
    assert_eq!(room.songs.sounding().await, ["하나"]);

    // 이은 곡이 자리를 잡을 때까지.
    tokio::time::sleep(Duration::from_millis(100)).await;
    resume(&room).await;
    assert!(room.skip(1).await);
    room.sync().await;
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert_eq!(room.songs.titles(), ["하나", "하나", "둘"]);
    assert_eq!(room.songs.opened.lock().unwrap()[2].1, Duration::ZERO, "새 곡은 처음부터");
    assert_eq!(room.songs.sounding().await, ["둘"]);
}

/// 껐다 켜면 그 곡을 그 자리부터, 멈춰 있었으면 멈춘 채로 잇는다.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_picks_up_where_it_stopped() {
    for paused in [false, true] {
        let room = Room::new(&["하나", "둘"]).await;
        if paused {
            room.app.player.pause(GUILD).await;
        }
        let id = room.current_id().await;
        room.app.remote.save_resume(GUILD, id.as_deref(), 83.0, paused);
        crate::shutdown::resume_after_restart(&room.app).await;
        assert_eq!(room.songs.titles(), ["하나"]);
        let (_, offset, handle) = room.songs.opened.lock().unwrap()[0].clone();
        assert_eq!(offset, Duration::from_secs(83));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mode = handle.get_info().await.unwrap().playing;
        assert_eq!(matches!(mode, songbird::tracks::PlayMode::Pause), paused, "{mode:?}");
        assert_eq!(room.app.player.get_state(GUILD).await.upcoming.len(), 1);
    }
}

/// 목소리로 답하는 중에 곡이 바뀌면 새 곡도 낮게 시작하고, 말이 끝나면 제 볼륨이 된다.
#[tokio::test(flavor = "multi_thread")]
async fn a_song_that_starts_during_speech_is_ducked() {
    let room = Room::new(&["하나", "둘"]).await;
    room.sync().await;
    let full = room.app.player.get_state(GUILD).await.effective_volume as f32 / 100.0;
    let over = Arc::new(Semaphore::new(0));
    let speech = {
        let (app, over) = (room.app.clone(), over.clone());
        tokio::spawn(async move {
            app.coordinator
                .while_speaking(&app, GUILD, SPEECH_LEVEL_DB, move |_| async move {
                    over.acquire().await.unwrap().forget();
                    Duration::from_secs(1)
                })
                .await
        })
    };
    let coordinator = room.app.coordinator.clone();
    assert!(wait(Duration::from_secs(3), || coordinator.is_speaking(GUILD)).await);
    assert!(room.skip(1).await);
    room.sync().await;
    let handle = room.songs.opened.lock().unwrap()[1].2.clone();
    let volume = async || {
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.get_info().await.unwrap().volume
    };
    let low = volume().await;
    assert!(low <= full * DUCK + 0.001, "{low} / {full}");
    over.add_permits(1);
    speech.await.unwrap().unwrap();
    let back = volume().await;
    assert!((back - full).abs() < 0.001, "{back} / {full}");
}

/// 여러 사람이 한꺼번에 넘기고·바로 틀고·맞추고, 그 위로 곡이 끝나는 신호가 겹쳐도 — 멈추지 않고,
/// 어떤 곡도 두 번 시작하지 않고, 끝나면 지금 곡 하나만 나온다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_at_once_still_plays_one_song() {
    for round in 0..6u64 {
        let titles: Vec<String> = (0..30).map(|n| format!("곡{n}")).collect();
        let room = Arc::new(Room::new(&titles.iter().map(String::as_str).collect::<Vec<_>>()).await);
        room.sync().await;
        let mut jobs = Vec::new();
        for n in 0..12u64 {
            let room = room.clone();
            jobs.push(tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis((n * 7 + round * 3) % 20)).await;
                match n % 4 {
                    0 => drop(room.skip(n).await),
                    1 => drop(room.cut_in(&format!("바로{n}"), n).await),
                    2 => {
                        let now = room.app.coordinator.sessions.lock().await.get(&GUILD).map(|s| (s.item_id.clone(), s.generation));
                        if let Some(now) = now {
                            room.end(&now).await;
                        }
                    }
                    _ => {}
                }
                room.sync().await;
            }));
        }
        let all = async {
            for job in jobs {
                job.await.unwrap();
            }
            room.sync().await;
        };
        tokio::time::timeout(Duration::from_secs(30), all).await.expect("서로 기다리다 멈췄다");
        let ids = room.songs.ids.lock().unwrap().clone();
        let unique: HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "두 번 시작한 곡이 있다 ({round})");
        assert_eq!(room.songs.sounding().await, [room.current().await.unwrap()], "{round}");
    }
}

/// 웹에서 듣던 곡을 봇이 들어와 이어 틀면 그 자리부터다. 웹 시각표의 끝 신호는 봇이 트는 소리를 넘기지 않는다 —
/// 두 소리의 세대 번호가 겹치면 넘어간다.
#[tokio::test(flavor = "multi_thread")]
async fn the_web_clock_does_not_end_the_bots_song() {
    let room = Room::new(&["하나", "둘"]).await;
    let listeners = Arc::new(AtomicUsize::new(1));
    let count = listeners.clone();
    assert!(room.app.web_listener_count.set(Box::new(move |_| count.load(Ordering::Relaxed))).is_ok());
    room.app.remote.update_guild_settings(GUILD, |now| now.web_player_mode = true).unwrap();
    room.sync().await;
    let clock = {
        let virtuals = room.app.coordinator.virtual_sessions.lock().await;
        let clock = virtuals.get(&GUILD).expect("웹 시각표가 돈다");
        (clock.item_id.clone(), clock.generation)
    };
    assert!(room.songs.titles().is_empty());
    tokio::time::sleep(Duration::from_millis(700)).await;
    listeners.store(0, Ordering::Relaxed);
    room.sync().await;
    let offset = room.songs.opened.lock().unwrap()[0].1;
    assert!(offset >= Duration::from_millis(600) && offset < Duration::from_secs(3), "{offset:?}");
    room.end(&clock).await;
    assert_eq!(room.songs.titles(), ["하나"]);
    assert_eq!(room.current().await.as_deref(), Some("하나"));

    // 웹에서만 들을 때는 시각표가 끝나면 다음 곡으로 간다.
    let room = Room::new(&["하나", "둘"]).await;
    assert!(room.app.web_listener_count.set(Box::new(|_| 1)).is_ok());
    room.app.remote.update_guild_settings(GUILD, |now| now.web_player_mode = true).unwrap();
    room.sync().await;
    let clock = {
        let virtuals = room.app.coordinator.virtual_sessions.lock().await;
        let clock = &virtuals[&GUILD];
        (clock.item_id.clone(), clock.generation)
    };
    room.end(&clock).await;
    assert_eq!(room.current().await.as_deref(), Some("둘"));
    assert_eq!(room.app.coordinator.virtual_sessions.lock().await[&GUILD].item_id, room.current_id().await.unwrap());
}

impl Room {
    /// 「방금 담은 곡 빼기」 버튼과 같은 길. (대기열에서 뺀 수, 나오던 곡을 멈췄나)
    async fn undo(&self, ids: &[String]) -> (usize, bool) {
        let undo = self.app.player.undo_request(GUILD, ids, 1);
        let undone = self.app.coordinator.swap(&self.app, GUILD, undo).await;
        self.sync().await;
        (undone.removed.len(), undone.stopped.is_some())
    }

    async fn queued(&self) -> Vec<String> {
        self.app.player.get_state(GUILD).await.upcoming.iter().map(|item| item.track.display_title().to_string()).collect()
    }
}

/// 비어 있던 대기열에 잘못 담아 바로 나오기 시작한 곡 — 소리가 멎고, 전체 반복이어도 돌아오지 않고, 다시 눌러도 다음 곡은 그대로다.
#[tokio::test(flavor = "multi_thread")]
async fn undo_stops_the_song_that_already_started() {
    for repeat in [crate::models::RepeatMode::Off, crate::models::RepeatMode::Track, crate::models::RepeatMode::Queue] {
        let room = Room::new(&["잘못"]).await;
        room.app.player.set_repeat(GUILD, repeat).await;
        room.sync().await;
        let ids = vec![room.current_id().await.unwrap()];
        assert_eq!(room.undo(&ids).await, (0, true), "{repeat:?}");
        assert_eq!((room.current().await, room.queued().await.len()), (None, 0), "{repeat:?}");
        assert!(room.songs.sounding().await.is_empty(), "{repeat:?}");

        room.app.player.enqueue(GUILD, song("다음", 2), false).await;
        room.sync().await;
        assert_eq!(room.undo(&ids).await, (0, false), "두 번째 누름");
        assert_eq!(room.current().await.as_deref(), Some("다음"));
        assert_eq!(room.songs.sounding().await, ["다음"], "{repeat:?}");
        assert_eq!(room.songs.titles(), ["잘못", "다음"]);
    }
}

/// 곡이 끝나는 순간에 누름 — 끝 신호가 먼저든 나중이든 다음 곡은 처음부터 한 번만 나온다.
#[tokio::test(flavor = "multi_thread")]
async fn undo_at_the_very_end_leaves_the_next_song_alone() {
    for end_first in [true, false] {
        let room = Room::new(&["잘못", "다음", "셋"]).await;
        room.sync().await;
        let playing = room.playing().await;
        let ids = vec![playing.0.clone()];
        if end_first {
            room.end(&playing).await;
            room.sync().await;
            assert_eq!(room.undo(&ids).await, (0, false));
        } else {
            assert_eq!(room.undo(&ids).await, (0, true));
            room.end(&playing).await;
            room.sync().await;
        }
        assert_eq!(room.current().await.as_deref(), Some("다음"), "끝이 먼저={end_first}");
        assert_eq!(room.queued().await, ["셋"]);
        assert_eq!(room.songs.titles(), ["잘못", "다음"]);
        assert_eq!(room.songs.sounding().await, ["다음"]);
    }
    // 정말 겹쳐서.
    for _ in 0..8 {
        let room = Room::new(&["잘못", "다음", "셋"]).await;
        room.sync().await;
        let playing = room.playing().await;
        let ids = vec![playing.0.clone()];
        tokio::join!(room.end(&playing), room.undo(&ids), room.undo(&ids));
        room.sync().await;
        assert_eq!(room.current().await.as_deref(), Some("다음"));
        assert_eq!(room.songs.sounding().await, ["다음"]);
        assert_eq!(room.songs.titles(), ["잘못", "다음"]);
    }
}

/// 받는 중(아직 소리가 안 남)에 누르면 받기가 끝나도 나오지 않는다. 여러 곡이면 나오던 것과 기다리던 것을 함께 거둔다.
#[tokio::test(flavor = "multi_thread")]
async fn undo_while_the_song_is_loading() {
    let room = Room::new(&["잘못", "또잘못", "남의곡"]).await;
    let gate = room.songs.hold("잘못");
    let loading = room.sync_later();
    assert!(wait(Duration::from_secs(3), || room.songs.prepared("잘못") == 1).await);
    let state = room.app.player.get_state(GUILD).await;
    let ids = vec![state.current_item.unwrap().id, state.upcoming[0].id.clone()];
    assert_eq!(room.undo(&ids).await, (1, true));
    gate.add_permits(5);
    tokio::time::timeout(Duration::from_secs(5), loading).await.unwrap().unwrap();
    room.sync().await;
    assert_eq!(room.current().await.as_deref(), Some("남의곡"));
    assert_eq!(room.songs.sounding().await, ["남의곡"]);
    assert_eq!(room.songs.titles(), ["남의곡"]);
}
