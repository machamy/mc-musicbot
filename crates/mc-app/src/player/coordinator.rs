//! 재생 코디네이터 — 저장 상태와 실제 songbird 음성 세션 동기화.
//! C# DiscordPlaybackCoordinator 의 역할이지만, 20ms 송신 루프/페이싱/DAVE 는
//! songbird 드라이버(전용 스레드)가 담당하므로 훨씬 얇다. 끊김 방지의 핵심이
//! 라이브러리 레벨에서 해결되는 구조 (JDA-NAS/Lavalink 와 같은 사상).
//!
//! 남는 책임: ffmpeg 파이프 구성, 곡 전환/이어재생, 스톨 워치독, 진행도 추적.

use crate::app::App;
use crate::models::*;
use songbird::events::{Event, EventContext, EventHandler as VoiceEventHandler, TrackEvent};
use songbird::input::core::io::ReadOnlySource;
use songbird::input::{AudioStream, Input, LiveInput, RawAdapter};
use songbird::tracks::TrackHandle;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;

/// 트랙 상태를 물을 때 기다리는 한도. 드라이버가 재연결 중이면 답이 늦는다.
const TRACK_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 곡 하나를 받는 데 허용하는 최대 시간.
///
/// 안쪽(`YtDlp::download`)은 인증 창구마다 10분씩, 재시도까지 겹쳐 최악 두 시간이다.
/// 그 시간 동안 그 서버는 아무 곡도 못 튼다. 넉넉하되 유한하게 끊어서, 안 되는 곡은
/// 실패로 처리하고 **다음 곡으로 넘어가게** 한다.
const DOWNLOAD_BUDGET: Duration = Duration::from_secs(180);

/* ── 연속 실패를 채널에 어떻게 알릴까 ─────────────────────────────
 *
 * 예전에는 실패 1건마다 한 줄씩 나갔다. 상한이 5라 한 번 무너지면 **여섯 줄**이 33초
 * 간격으로 채널을 덮었고, 사람이 다시 `/재생` 을 누르면 카운터가 초기화돼 또 여섯 줄이
 * 나갔다. 같은 말을 반복하는 것은 알림이 아니라 소음이다.
 *
 * 그렇다고 그냥 줄이면 **곡이 왜 사라졌는지 모르게 된다.** 그래서 지우는 게 아니라 접는다:
 * 첫 줄은 반드시 말하고, 가운데는 접고, 멈출 때 접어 둔 것을 한꺼번에 갚는다.
 * 중간에 되살아났을 때도 갚는다 — 안 그러면 3연속 실패 후 회복한 사람은 사라진 두 곡을
 * 영영 모른다.
 *
 * 활동 기록은 접지 않는다. 그쪽은 사후에 뒤져 보는 원장이라 **실패 1건 = 1행** 그대로다.
 */
#[derive(Default)]
struct FailStreak {
    /// 연속 실패 횟수. `MAX_CONSECUTIVE_PLAY_FAILS` 판정은 예전과 똑같이 이 값으로 한다.
    count: u32,
    /// 첫 줄 이후로 채널에 안 알린 곡 제목. 너무 길어지지 않게 상한을 둔다 —
    /// 디스코드 2000자를 넘기면 안내가 **통째로 사라진다**(`announce_text` 는 결과를 버린다).
    folded: Vec<String>,
}

/// 접어 둔 곡 목록을 사람이 읽는 한 조각으로. 상한을 넘으면 "외 n곡" 으로 줄인다.
fn folded_summary(folded: &[String]) -> String {
    const SHOW: usize = 3;
    if folded.len() <= SHOW {
        return folded.join(", ");
    }
    format!("{}, 외 {}곡", folded[..SHOW].join(", "), folded.len() - SHOW)
}

/// 이번 실패를 채널에 알릴까, 접을까. **판단만 하는 함수라 디스코드 없이도 검사할 수 있다.**
#[derive(PartialEq, Debug, Clone, Copy)]
enum FailNotice {
    /// 첫 줄 — 반드시 말한다.
    Announce,
    /// 가운데 — 접는다. 활동 기록에는 그대로 남는다.
    Fold,
    /// 상한 — 멈추면서 접어 둔 것까지 갚는다.
    Stop,
}

fn fail_notice(count: u32) -> FailNotice {
    if count >= MAX_CONSECUTIVE_PLAY_FAILS {
        FailNotice::Stop
    } else if count <= 1 {
        FailNotice::Announce
    } else {
        FailNotice::Fold
    }
}

#[cfg(test)]
mod fail_notice_tests {
    use super::*;

    /// **첫 실패는 반드시 알린다.** 이게 접히면 사용자는 곡이 왜 사라졌는지 알 방법이 없다.
    #[test]
    fn the_first_failure_always_speaks() {
        assert_eq!(fail_notice(1), FailNotice::Announce);
    }

    /// 가운데는 접는다 — 33초마다 같은 말이 다섯 번 나오던 게 이 항목의 출발점이다.
    #[test]
    fn the_middle_of_a_streak_is_folded() {
        for n in 2..MAX_CONSECUTIVE_PLAY_FAILS {
            assert_eq!(fail_notice(n), FailNotice::Fold, "{n}번째가 안 접혀요");
        }
    }

    /// 상한에 닿으면 멈추고 알린다. **여기가 Fold 로 바뀌면 봇이 조용히 죽는다.**
    #[test]
    fn the_stop_always_speaks() {
        assert_eq!(fail_notice(MAX_CONSECUTIVE_PLAY_FAILS), FailNotice::Stop);
        assert_eq!(fail_notice(MAX_CONSECUTIVE_PLAY_FAILS + 1), FailNotice::Stop);
    }

    /// **한 번도 침묵으로 끝나지 않는다.** 어떤 길이의 연속 실패든 최소 한 줄은 나간다.
    #[test]
    fn no_streak_ends_in_silence() {
        for len in 1..=20u32 {
            assert!(
                (1..=len).any(|n| fail_notice(n) != FailNotice::Fold),
                "{len}연속 실패가 통째로 조용히 지나가요"
            );
        }
    }

    /// 접어 둔 목록은 길어져도 한 조각으로 줄어든다 — 디스코드 2000자를 넘기면
    /// 안내가 통째로 사라지기 때문이다.
    #[test]
    fn a_long_fold_is_summarised_not_dumped() {
        let many: Vec<String> = (0..40).map(|i| format!("아주 긴 곡 제목 {i}")).collect();
        let text = folded_summary(&many);
        assert!(text.contains("외 37곡"), "{text}");
        assert!(text.len() < 200, "너무 길어요: {}", text.len());
    }

    /// 세 곡까지는 그대로 보여 준다 — 줄이는 것이 목적이 아니라 읽히는 것이 목적이다.
    #[test]
    fn a_short_fold_is_shown_in_full() {
        assert_eq!(folded_summary(&["가".into(), "나".into()]), "가, 나");
    }

    /* **이 변경의 진짜 불변식: 곡을 잃지도, 두 번 말하지도 않는다.**
     *
     * 알림을 줄이는 것이 목적이지 감추는 것이 목적이 아니다. 어떤 길이의 연속 실패든
     * 사라진 곡은 전부 어딘가에서 한 번씩 언급돼야 한다 — 첫 줄이거나, 접힌 목록이거나,
     * 마지막 줄의 "마지막 실패" 거나. `sync_guild` 의 실패 갈래가 하는 일을 그대로 흉내 낸다.
     */
    fn walk(fail_count: u32) -> (Vec<String>, Vec<String>) {
        let mut folded: Vec<String> = Vec::new();
        let mut spoken: Vec<String> = Vec::new();
        for n in 1..=fail_count {
            let title = format!("곡{n}");
            match fail_notice(n) {
                FailNotice::Announce => spoken.push(title),
                FailNotice::Fold => folded.push(title),
                FailNotice::Stop => {
                    // 멈출 때 접어 둔 것과 마지막 곡을 함께 말한다.
                    spoken.extend(folded.drain(..));
                    spoken.push(title);
                }
            }
        }
        // 상한 전에 되살아났다면 접어 둔 것을 회복 요약으로 갚는다.
        spoken.extend(folded.drain(..));
        (spoken, folded)
    }

    #[test]
    fn every_skipped_song_is_named_exactly_once() {
        for len in 1..=MAX_CONSECUTIVE_PLAY_FAILS {
            let (spoken, leftover) = walk(len);
            assert!(leftover.is_empty(), "{len}연속에서 못 갚은 곡이 남았어요");
            let want: Vec<String> = (1..=len).map(|n| format!("곡{n}")).collect();
            assert_eq!(spoken, want, "{len}연속에서 곡이 새거나 겹쳤어요");
        }
    }

    /// 그러면서도 채널에 나가는 **줄 수**는 두 줄을 넘지 않는다.
    /// 예전에는 5연속이면 여섯 줄이 33초 간격으로 채널을 덮었다.
    #[test]
    fn a_full_streak_costs_at_most_two_messages() {
        let lines = (1..=MAX_CONSECUTIVE_PLAY_FAILS)
            .filter(|n| fail_notice(*n) != FailNotice::Fold)
            .count();
        assert_eq!(lines, 2, "채널에 {lines}줄이 나가요");
    }
}

/// 트랙 핸들에 상태를 물은 결과.
///
/// "답이 없다" 와 "없어졌다" 를 갈라야 한다 — 워치독은 없어졌으면 끝내야 하지만,
/// 잠깐 느린 것뿐이면 다음 바퀴에 다시 물어야 한다.
enum TrackProbe {
    Alive(songbird::tracks::TrackState),
    /// 핸들이 죽었다. 트랙이 끝났거나 드라이버가 사라졌다.
    Gone,
    /// 제한 시간 안에 답이 없다. 드라이버가 재연결 중일 수 있다.
    Slow,
}

/// 핸들에 상태를 묻되 **영원히 기다리지 않는다.**
///
/// songbird 의 `get_info()` 는 드라이버 태스크에 요청을 보내고 답을 기다린다. 드라이버가
/// 살아는 있는데 재연결 중이면 그 답이 늦거나 영영 안 온다.
///
/// **2026-08-20 22:53 에 실제로 그렇게 멈췄다.** 그때 이 호출이 `sessions` 락 **안에서**
/// 일어나는 바람에, 답을 기다리는 동안 락이 안 풀려서
///   - 그 뒤 모든 `sync_guild` 가 막혔고 → 곡을 담아도 재생이 시작되지 않았다(이틀 넘게),
///   - 종료 정리도 같은 락을 기다리다 제한 시간을 넘겨 재생 위치를 못 저장했다.
/// 로그에는 에러가 한 줄도 안 남았다. 조용히 멈추는 종류라 제일 나쁘다.
///
/// 그래서 규칙이 둘이다 — **락 밖에서 부른다**, 그리고 **기다리는 데 바닥을 둔다.**
async fn probe_track(handle: &songbird::tracks::TrackHandle) -> TrackProbe {
    match tokio::time::timeout(TRACK_PROBE_TIMEOUT, handle.get_info()).await {
        Ok(Ok(info)) => TrackProbe::Alive(info),
        Ok(Err(_)) => TrackProbe::Gone,
        Err(_) => TrackProbe::Slow,
    }
}

pub struct Session {
    pub handle: TrackHandle,
    pub item_id: String,
    /// 이 세션의 고유 세대 번호. play_track 마다 새로 발급된다. seek/replay 는 item_id 가
    /// 같으므로, 멈춘 옛 핸들에서 늦게 도착하는 TrackEnd 가 item_id 만으로는 구분되지 않는다.
    /// 세대 번호로 "현재 살아있는 세션이 발급한 이벤트인지"를 판별한다.
    pub generation: u64,
    /// ffmpeg -ss 로 건너뛴 시작 오프셋 (진행도 = offset + track position).
    pub start_offset: Duration,
    pub retry_count: u32,
    /// **이 곡의 0초 지점에 해당하는 UTC 시각** (§31).
    ///
    /// 모든 클라이언트가 같은 지점을 계산하게 만드는 기준이다. 전에는 서버가 "지금 몇 초"
    /// 를 보내고 클라이언트가 전송 지연을 추정해 더했는데, 그 추정이 기기마다 달라서
    /// 사람마다 소리가 어긋났다. 절대 시각을 주면 각자 `now - started_utc` 로 계산하므로
    /// **곡마다 생기던 미세한 오차가 사라진다.**
    ///
    /// 스킵처럼 서버가 앞으로 잡아 두는 경우 이 값이 미래일 수 있다 — 그때는 아직 시작 전이다.
    pub started_utc: chrono::DateTime<chrono::Utc>,
    /// 지금 나가는 노래의 크기 — 말할 때 얼마나 낮출지 정한다.
    meter: Arc<SongMeter>,
    /// 마지막으로 맞춘 볼륨(%).
    volume: i32,
}

/// 웹이 따라갈 재생 일정 (§31).
#[derive(Debug, Clone, Copy)]
pub struct TrackSchedule {
    /// 0초 지점의 UTC. 미래면 아직 시작 전이다.
    pub started_utc: chrono::DateTime<chrono::Utc>,
}

/// 봇이 음성에 없을 때 도는 **시각표만 있는 세션** (웹 재생기 모드).
///
/// 오디오는 한 바이트도 안 나른다. 시각을 흘려 보내는 것이 전부고, 브라우저들이 그 하나의
/// 시각표를 따라가므로 모두가 같은 곡·같은 위치가 된다.
///
/// **일시정지는 위치를 얼려서 담는다.** `started_utc` 만으로 계산하면 멈춰 있는 동안에도
/// 위치가 계속 흐른다 — 물리 세션은 songbird 핸들이 멈춰서 저절로 해결되지만 여기는 아니다.
#[derive(Debug, Clone)]
pub struct VirtualSession {
    pub item_id: String,
    /// 0초 지점의 UTC. **미래일 수 있다** (스킵 직후처럼 앞으로 잡아 둔 경우).
    pub started_utc: chrono::DateTime<chrono::Utc>,
    /// 멈춘 위치. `Some` 이면 정지 중이고 그 값이 곧 현재 위치다.
    pub paused_at: Option<Duration>,
    /// 이 세션의 세대. 뒤늦게 깨어난 타이머가 자기 세대인지 확인한다.
    pub generation: u64,
}

impl VirtualSession {
    /// 지금 위치. 멈춰 있으면 얼려 둔 값, 아니면 흐른 시간.
    ///
    /// `started_utc` 가 미래면 아직 시작 전이라 0 이다 — `Duration` 은 음수를 못 담는다.
    pub fn position(&self) -> Duration {
        if let Some(frozen) = self.paused_at {
            return frozen;
        }
        let elapsed = chrono::Utc::now() - self.started_utc;
        elapsed.to_std().unwrap_or(Duration::ZERO)
    }
}

/// 틀 준비가 끝난 곡.
enum Source {
    Call { call: Arc<Mutex<songbird::Call>>, file_path: String },
    #[cfg(test)]
    Fake(Arc<playback_tests::FakeSongs>),
}

pub struct Coordinator {
    /// 시험에서 디스코드·다운로드 대신 쓰는 곡 공급.
    #[cfg(test)]
    pub(crate) fake: std::sync::Mutex<Option<Arc<playback_tests::FakeSongs>>>,
    sessions: Mutex<HashMap<u64, Session>>,
    /// 시각표만 도는 가상 세션. 물리 세션과 **같은 길드에 동시에 있지 않는다.**
    virtual_sessions: Mutex<HashMap<u64, VirtualSession>>,
    /// 길드별 마지막으로 재생 횟수를 +1 한 item_id. 스톨 워치독/게이트웨이 재접속이
    /// 같은 곡으로 play_track 을 다시 호출해도 중복 카운트하지 않도록 막는 게이트.
    played_counted: Mutex<HashMap<u64, String>>,
    /// 단조 증가 세대 카운터 (play_track 마다 +1).
    gen_counter: AtomicU64,
    /// 길드별 연속 재생 실패. 다운로드/ffmpeg 실패가 반복될 때 무한 스킵을 막고,
    /// **채널에 같은 말을 반복하지 않도록** 그 사이에 접어 둔 곡들을 들고 있는다.
    play_fail: Mutex<HashMap<u64, FailStreak>>,
    /// 지금 가상 재생 중인 길드. `PlayerManager` 와 같은 손잡이를 나눠 갖는다 —
    /// 통계가 재생을 `plays_virtual` 로 가를 때 이 값을 읽는다.
    virtual_guilds: Arc<std::sync::Mutex<std::collections::HashSet<u64>>>,
    /// 지금 봇이 말하는 중인 길드 — 그동안 노래 소리를 낮춘다([`Self::speak_over`]).
    speaking: std::sync::Mutex<HashMap<u64, Talk>>,
    /// 길드마다 하나 — [`Turn`].
    turns: std::sync::Mutex<HashMap<u64, Arc<Mutex<()>>>>,
    /// 길드마다 지금 틀 준비를 하는 곡 (항목 id, 자물쇠) — [`Coordinator::flight`].
    flights: std::sync::Mutex<HashMap<u64, (String, Arc<Mutex<()>>)>>,
    /// 없어진 곡을 뺀 기록과 아직 안 알린 것([`crate::player::gone`]).
    pub(crate) gone: crate::player::gone::GoneSongs,
}

/// 한 서버에서 **지금 곡과 나오는 소리를 함께 바꾸는 차례.**
///
/// 곡이 저절로 끝나는 것, 넘기기, 「바로」, 멈추기, 새 곡의 소리 내기가 겹치면 — 하나가 곡을 바꾸고 소리를
/// 끊는 사이에 다른 하나가 끼어들어 — 한 곡이 더 넘어가거나 방금 나온 곡이 끊겼다. 그래서 「지금 곡을 확인하고
/// 바꾼다 + 그 소리를 끊거나 낸다」는 모두 이 차례를 쥐고 한다. 소리를 끊는 [`Coordinator::cancel_current`] 가
/// 이것을 받으므로 차례 없이 끊는 길은 컴파일되지 않는다.
///
/// - **오래 쥐지 않는다.** 곡 받기·음성 합류·추천·트랙에 상태 묻기는 차례 밖에서 하고, 차례를 쥔 뒤 지금 곡을
///   다시 확인한다. 그래야 받는 중에도 넘기기가 바로 된다.
/// - 자물쇠 순서는 음성 연결(`Call`) → 차례 → 대기열·세션이다. 차례를 쥐고 음성 연결을 기다리지 않는다.
pub struct Turn {
    guild_id: u64,
    _held: tokio::sync::OwnedMutexGuard<()>,
}

/// 끝난 트랙의 「끝났다」 신호를 기다려 주는 시간 — [`Coordinator::is_playing`].
const END_GRACE: Duration = Duration::from_millis(500);

/// 말하는 동안의 노래 소리(원래의 몇 배, 약 -15 dB). 큰 노래는 [`SPEECH_LEAD_DB`] 만큼 벌어지게 더 낮춘다.
const DUCK: f32 = 0.18;
/// 말하는 동안 노래를 말소리보다 이만큼은 작게 한다. 알아듣는 데 6 dB 가 필요하고, 나머지는 노래가 갑자기 커질 몫이다.
const SPEECH_LEAD_DB: f32 = 9.0;
/// 말하는 동안 노래가 커졌는지 보는 간격.
const FOLLOW_EVERY: Duration = Duration::from_millis(100);
/// 말소리를 맞출 크기(말하는 구간의 RMS, dBFS). `dynaudnorm` 을 거친 노래가 이 근처라 볼륨이 같으면 노래만큼 들린다.
/// 목소리마다 만들어지는 크기가 8 dB 넘게 달라서(supertonic 은 작다) 재서 맞춘다.
const SPEECH_LEVEL_DB: f32 = -14.0;
/// 아무리 작아도 이보다 더 키우지 않는다(잡음만 커진다).
const SPEECH_MAX_BOOST_DB: f32 = 20.0;
/// 이보다 작은 소리는 말이 없는 것으로 본다.
const SPEECH_FLOOR_DB: f32 = -60.0;
/// 이 위로는 둥글게 눌러 찢어지지 않게 한다.
const SPEECH_KNEE: f32 = 0.6;
/// 눌러도 이 위로는 안 간다 — 낮춘 노래([`DUCK`] 까지)를 더해도 1을 넘지 않는다.
const SPEECH_CEILING: f32 = 0.8;
/// 말소리가 끝났다는 신호가 안 와도 이만큼 더 기다린 뒤에는 되돌린다.
const SPEECH_SLACK: Duration = Duration::from_secs(2);

/// 지금 하는 말 하나.
#[derive(Debug, Clone, Copy)]
struct Talk {
    id: u64,
    /// 내보내는 말소리의 크기(dBFS, 계산값).
    speech_db: f32,
    /// 말하는 동안 나온 노래 중 가장 큰 곳의 크기(볼륨을 먹이기 전, dBFS).
    song_db: Option<f32>,
}

/// 노래 핸들에 줄 소리 크기. 말하는 동안은 100% 를 넘게 튼 서버도 100% 로 보고 낮춘다 — 말소리는 더 키울 수 없다.
/// 그래도 노래가 크면 말소리보다 [`SPEECH_LEAD_DB`] 작아질 때까지 더 낮춘다.
fn song_gain(volume_percent: i32, talk: Option<Talk>) -> f32 {
    let gain = (volume_percent.clamp(0, 200) as f32) / 100.0;
    let Some(talk) = talk else { return gain };
    let ducked = gain.min(1.0) * DUCK;
    talk.song_db.map_or(ducked, |song| ducked.min(10f32.powf((talk.speech_db - SPEECH_LEAD_DB - song) / 20.0)))
}

/// 노래가 지금 얼마나 큰가 — ffmpeg 이 내놓은 소리(48 kHz f32 스테레오)가 지나갈 때 잰다.
#[derive(Default)]
struct SongMeter(std::sync::Mutex<Metering>);

#[derive(Default)]
struct Metering {
    /// 읽기가 표본 가운데서 끊겼을 때 남은 바이트.
    rest: Vec<u8>,
    power: f64,
    samples: usize,
    /// 최근 100ms 토막들의 평균 제곱.
    blocks: std::collections::VecDeque<f32>,
}

impl SongMeter {
    const BLOCK: usize = 48_000 * 2 / 10;
    /// 최근 3초를 본다 — 박자 사이 잠깐 작아진 것에 속지 않게.
    const KEEP: usize = 30;
    /// 0.4초씩 묶어 본다. 드럼 한 번이 아니라 이어지는 크기다.
    const WINDOW: usize = 4;

    fn feed(&self, bytes: &[u8]) {
        let mut now = self.0.lock().unwrap();
        now.rest.extend_from_slice(bytes);
        let whole = now.rest.len() / 4 * 4;
        let taken: Vec<u8> = now.rest.drain(..whole).collect();
        for sample in taken.chunks_exact(4) {
            let x = f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]);
            if x.is_finite() {
                now.power += f64::from(x * x);
            }
            now.samples += 1;
            if now.samples == Self::BLOCK {
                let mean = (now.power / Self::BLOCK as f64) as f32;
                now.blocks.push_back(mean);
                if now.blocks.len() > Self::KEEP {
                    now.blocks.pop_front();
                }
                (now.power, now.samples) = (0.0, 0);
            }
        }
    }

    /// 최근 가장 컸던 곳의 크기(RMS, dBFS). 아직 잰 것이 없으면 `None`.
    fn level(&self) -> Option<f32> {
        let blocks: Vec<f32> = self.0.lock().unwrap().blocks.iter().copied().collect();
        blocks
            .windows(Self::WINDOW.min(blocks.len()).max(1))
            .map(|part| to_db((part.iter().sum::<f32>() / part.len() as f32).sqrt()))
            .reduce(f32::max)
    }
}

/// 읽어 가는 소리를 [`SongMeter`] 에도 보여 준다. 소리는 그대로 지나간다.
struct Metered<R> {
    inner: R,
    meter: Arc<SongMeter>,
}

impl<R: std::io::Read> std::io::Read for Metered<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let got = self.inner.read(buf)?;
        self.meter.feed(&buf[..got]);
        Ok(got)
    }
}

/// 말소리 크기 — 노래 볼륨을 따르되 들릴 만큼은 남기고, 크게 튼 서버에서도 원래보다 키우지 않는다.
fn speech_gain(volume_percent: i32) -> f32 {
    ((volume_percent as f32) / 100.0).clamp(0.35, 1.0)
}

fn to_db(level: f32) -> f32 {
    20.0 * level.max(1e-6).log10()
}

/// 말하는 구간의 크기(RMS, dBFS). 100ms 토막 중 가장 큰 것보다 20 dB 넘게 작은 토막(쉼·앞뒤 무음)은 빼고 잰다.
/// 소리가 없으면 `None`.
fn speech_level(samples: &[f32]) -> Option<f32> {
    let powers: Vec<f32> = samples
        .chunks(48_000 * 2 / 10)
        .map(|part| part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32)
        .collect();
    let loudest = powers.iter().copied().fold(0.0, f32::max);
    if to_db(loudest.sqrt()) < SPEECH_FLOOR_DB {
        return None;
    }
    let voiced: Vec<f32> = powers.into_iter().filter(|power| *power >= loudest / 100.0).collect();
    Some(to_db((voiced.iter().sum::<f32>() / voiced.len() as f32).sqrt()))
}

/// 말소리(48 kHz f32 스테레오)를 [`SPEECH_LEVEL_DB`] 에 맞춘다. (바이트, 만들어진 크기, 맞춘 크기).
fn level_speech(pcm: &[u8]) -> Option<(Vec<u8>, f32, f32)> {
    let mut samples: Vec<f32> =
        pcm.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let before = speech_level(&samples)?;
    let gain = 10f32.powf((SPEECH_LEVEL_DB - before).min(SPEECH_MAX_BOOST_DB) / 20.0);
    for x in &mut samples {
        let loud = (*x * gain).abs();
        let soft = if loud <= SPEECH_KNEE {
            loud
        } else {
            let room = SPEECH_CEILING - SPEECH_KNEE;
            SPEECH_KNEE + room * ((loud - SPEECH_KNEE) / room).tanh()
        };
        *x = soft.copysign(*x);
    }
    let after = speech_level(&samples)?;
    Some((samples.iter().flat_map(|x| x.to_le_bytes()).collect(), before, after))
}

/// 말소리가 실제로 어떻게 나갔나 — 기록용.
#[derive(Debug, Clone, Copy)]
pub struct Spoken {
    /// 믹서가 실제로 섞어 보낸 말소리 길이.
    pub played: Duration,
    pub length: Duration,
    /// 만들어진 크기(잰 값, dBFS).
    pub made_db: f32,
    /// 볼륨까지 먹여 내보낸 말소리의 크기(**계산값**, dBFS) — 최종 믹스를 잰 것이 아니다.
    pub sent_db: f32,
    /// 말하는 동안 가장 낮췄을 때의 노래 배율.
    pub song_gain: f32,
    /// 그때 노래의 가장 큰 곳(**계산값**, dBFS). 노래가 없었으면 `None`.
    pub song_db: Option<f32>,
}

/// 말소리 트랙.
fn speech_track(pcm: Vec<u8>, gain: f32) -> songbird::tracks::Track {
    let adapter = RawAdapter::new(std::io::Cursor::new(pcm), 48000, 2);
    let stream = AudioStream {
        input: Box::new(adapter) as Box<dyn songbird::input::core::io::MediaSource>,
    };
    let input = Input::Live(LiveInput::Raw(stream), None);
    songbird::tracks::Track::new(input).volume(gain)
}

/// 말소리 트랙을 얹고 끝날 때까지 기다린다. 돌려주는 것은 믹서가 **실제로 섞은** 길이.
async fn mix_speech(call: Arc<Mutex<songbird::Call>>, pcm: Vec<u8>, length: Duration, gain: f32) -> Duration {
    let track = speech_track(pcm, gain);
    let played = Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let done = Arc::new(tokio::sync::Notify::new());
    let handle = call.lock().await.play(track);
    for event in [TrackEvent::End, TrackEvent::Error] {
        let _ = handle.add_event(Event::Track(event), SpeechDone(done.clone(), played.clone()));
    }
    if tokio::time::timeout(length + SPEECH_SLACK, done.notified()).await.is_err()
        && let TrackProbe::Alive(info) = probe_track(&handle).await
    {
        *played.lock().unwrap() = info.play_time;
    }
    let _ = handle.stop();
    let played = *played.lock().unwrap();
    played
}

/// 말소리가 끝나면(오류 포함) 깨운다.
struct SpeechDone(Arc<tokio::sync::Notify>, Arc<std::sync::Mutex<Duration>>);

#[serenity::async_trait]
impl VoiceEventHandler for SpeechDone {
    async fn act(&self, context: &EventContext<'_>) -> Option<Event> {
        if let EventContext::Track([(state, _), ..]) = context {
            *self.1.lock().unwrap() = state.play_time;
        }
        self.0.notify_one();
        None
    }
}

const MAX_CONSECUTIVE_PLAY_FAILS: u32 = 5;

/// `reconcile_virtual` 이 이번 동기화를 어떻게 처리했는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VirtualOutcome {
    /// 웹 재생을 돌봤다 — 여기서 끝낸다.
    Handled,
    /// 내 일이 아니다 — 아래 기존(물리) 경로가 그대로 돈다.
    NotMine,
    /// 대기열을 바꿨다 — **처음부터 다시 맞춰야 한다.**
    ///
    /// 이게 없으면 곡을 넘겨 놓고 아무도 그다음을 안 틀어서 조용히 멈춘다
    /// (`skip` 도 `ensure_autoplay` 도 스스로 동기화를 부르지 않는다).
    Again,
}

/// `play_track` 이 실제로 소리를 내보냈는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayOutcome {
    /// 세션을 걸었다.
    Started,
    /// 준비를 끝냈더니 이미 다른 곡이 현재 곡이었다 — 내보내지 않고 손을 뗐다.
    Stale,
}

/// 음성 상태가 밖에서 바뀌었을 때 저장된 채널 바인딩을 어떻게 할지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingChange {
    /// 그대로 둔다.
    Keep,
    /// 실제로 있는 채널로 옮겨 적는다.
    Rebind(u64),
    /// 지운다 — 다시 부를 때까지 안 들어간다.
    Clear,
}

#[cfg(test)]
mod voice_binding_tests {
    use super::*;

    /// **강제 퇴장을 당하면 바인딩을 지운다.**
    ///
    /// 이게 없으면 바로 뒤의 `sync_guild` 가 저장값으로 `play_track` 을 불러서
    /// 봇이 쫓겨난 그 순간 다시 들어왔다. 부르지도 않았는데 돌아오는 게 이것이었다.
    #[test]
    fn being_removed_from_voice_clears_the_binding() {
        assert_eq!(
            Coordinator::handoff_binding(None, Some(42)),
            BindingChange::Clear
        );
    }

    /// 다른 방으로 끌려가면 그 방으로 따라간다. 저장값이 옛 방이면 도로 돌아가 버린다.
    #[test]
    fn being_dragged_elsewhere_moves_the_binding() {
        assert_eq!(
            Coordinator::handoff_binding(Some(7), Some(42)),
            BindingChange::Rebind(7)
        );
    }

    /// 평소에는 아무것도 안 한다 — 우리가 넣어 둔 자리에 그대로 있는 상태.
    #[test]
    fn staying_put_changes_nothing() {
        assert_eq!(
            Coordinator::handoff_binding(Some(42), Some(42)),
            BindingChange::Keep
        );
        // 이미 나가 있고 저장값도 없으면 지울 것도 없다 (`/나가기` 뒤).
        assert_eq!(Coordinator::handoff_binding(None, None), BindingChange::Keep);
    }

    /// 우리가 부르기 전에 들어와 있는 걸 발견하면 적어 둔다 — 기동 직후 같은 때.
    #[test]
    fn finding_ourselves_already_in_voice_records_it() {
        assert_eq!(
            Coordinator::handoff_binding(Some(7), None),
            BindingChange::Rebind(7)
        );
    }
}

#[cfg(test)]
mod virtual_session_tests {
    use super::*;

    fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now() - chrono::Duration::seconds(secs)
    }

    fn session(started: chrono::DateTime<chrono::Utc>, paused: Option<Duration>) -> VirtualSession {
        VirtualSession {
            item_id: "곡".into(),
            started_utc: started,
            paused_at: paused,
            generation: 1,
        }
    }

    /// **`App` 도 songbird 도 없이 만드는 코디네이터.** 가상 세션 판단은 전부 이 구조체 안에서
    /// 끝나므로, 시각표 규칙은 진짜 `Coordinator` 를 세워서 그대로 검사할 수 있다.
    fn coordinator() -> Coordinator {
        Coordinator::new(Arc::new(std::sync::Mutex::new(
            std::collections::HashSet::new(),
        )))
    }

    /// 이 길드의 가상 세션이 지금 얼려 둔 위치. 세션이 없으면 `None`.
    async fn frozen_at(coordinator: &Coordinator, guild_id: u64) -> Option<Duration> {
        let sessions = coordinator.virtual_sessions.lock().await;
        sessions.get(&guild_id).and_then(|v| v.paused_at)
    }

    /// 흐르는 중에는 시작 시각으로부터 지난 만큼이 위치다.
    ///
    /// **위아래를 다 막는다.** 예전에는 `29..=31` 이었는데 시작 시각이 30초 전으로 못 박혀 있어
    /// 아래쪽 29 는 어차피 닿을 수 없는 값이었다 — 한쪽만 막힌 허용 범위는 그만큼 헐겁다.
    /// 두 `Utc::now()` 호출 사이의 간격은 마이크로초 단위라 위쪽을 0.5초로 조여도 안 흔들린다.
    #[test]
    fn a_running_session_reports_elapsed_time() {
        let v = session(at(30), None);
        let pos = v.position();
        let expected = Duration::from_secs(30);
        assert!(
            (expected..expected + Duration::from_millis(500)).contains(&pos),
            "약 30초여야 하는데 {pos:?}"
        );
    }

    /// **미래 `started_utc` 에서 패닉하거나 뒤집히면 안 된다.**
    ///
    /// `schedule_start_in` 은 스킵 직후처럼 시작을 앞으로 잡아 두고, 그때 `started_utc` 가
    /// 미래가 된다. `Duration` 은 음수를 못 담으므로 그대로 빼면 터진다. 아직 시작 전이니 0 이다.
    #[test]
    fn a_future_start_reads_as_zero_not_a_panic() {
        let v = session(chrono::Utc::now() + chrono::Duration::seconds(5), None);
        assert_eq!(v.position(), Duration::ZERO);
    }

    /// **멈추라고 하면 그 순간 흐르던 자리를 담는다.**
    ///
    /// 물리 세션은 songbird 핸들이 멈춰서 저절로 해결되지만 가상은 시각 계산이라, 멈춘
    /// 자리를 담아 두지 않으면 정지 중에도 위치가 계속 간다. 그 담는 판단이 사는 곳은
    /// `apply_pause` 의 `(true, None)` 갈래라서 **거기를 실제로 부른다.**
    ///
    /// 예전 이 테스트는 이미 `paused_at` 이 들어 있는 세션을 손으로 만들어 놓고 `position()`
    /// 을 두 번 읽었다. `position()` 은 첫 줄에서 그 값을 그대로 돌려주므로 두 번째 단언은
    /// 첫 번째와 글자만 다른 같은 문장이었고, 사이에 낀 20ms 잠은 아무것도 바꾸지 못했다.
    #[tokio::test]
    async fn a_paused_session_freezes_its_position() {
        let coordinator = coordinator();
        let guild_id = 900_301;
        // 42초쯤 흐르고 있는(아직 안 멈춘) 세션.
        coordinator
            .virtual_sessions
            .lock()
            .await
            .insert(guild_id, session(at(42), None));

        coordinator.apply_pause(guild_id, true).await;

        let frozen = frozen_at(&coordinator, guild_id)
            .await
            .expect("멈췄으면 그 자리를 담아 둬야 한다 — 안 담으면 정지 중에도 위치가 흐른다");
        assert!(
            (Duration::from_secs(42)..Duration::from_secs(43)).contains(&frozen),
            "멈춘 순간 흐르던 위치(약 42초)를 담아야 하는데 {frozen:?}"
        );

        // 이미 멈춘 세션에 정지가 또 와도 자리를 다시 쓰지 않는다(`_ => {}`).
        // 동기화는 5초마다 도는데 그때마다 다시 담으면 멈춘 자리가 조금씩 밀린다.
        coordinator.apply_pause(guild_id, true).await;
        assert_eq!(
            frozen_at(&coordinator, guild_id).await,
            Some(frozen),
            "두 번 눌러도 멈춘 자리는 그대로여야 한다"
        );
    }

    /// **재개하면 얼려 둔 지점이 0초 기준이 된다.**
    ///
    /// 예전 이 테스트는 `apply_pause` 의 두 줄을 테스트 본문에 그대로 베껴 놓고 그 사본을
    /// 검사했다. 진짜 `apply_pause` 에서 재개 갈래를 통째로 지워도 초록불이 켜졌다 —
    /// 규칙을 두 곳에 적으면 테스트는 자기 사본만 지킨다. 그래서 실제 함수를 부른다.
    #[tokio::test]
    async fn resuming_rebases_the_start_to_the_frozen_point() {
        let coordinator = coordinator();
        let guild_id = 900_302;
        let frozen = Duration::from_secs(42);
        // 100초 전에 시작했지만 42초 지점에서 멈춰 있는 세션 — 시작 시각을 그대로 두고 풀면
        // 재개하자마자 100초로 튄다. 그 튐을 막는 것이 재개 갈래의 존재 이유다.
        coordinator
            .virtual_sessions
            .lock()
            .await
            .insert(guild_id, session(at(100), Some(frozen)));

        coordinator.apply_pause(guild_id, false).await;

        let sessions = coordinator.virtual_sessions.lock().await;
        let v = sessions.get(&guild_id).expect("재개가 세션을 없애면 안 된다");
        assert_eq!(v.paused_at, None, "재개했으면 얼음이 풀려야 한다");
        let pos = v.position();
        assert!(
            (frozen..frozen + Duration::from_millis(500)).contains(&pos),
            "재개 직후는 얼렸던 42초 지점이어야 하는데 {pos:?}"
        );
    }
}

impl Coordinator {
    pub fn new(
        virtual_guilds: Arc<std::sync::Mutex<std::collections::HashSet<u64>>>,
    ) -> Coordinator {
        Coordinator {
            #[cfg(test)]
            fake: std::sync::Mutex::default(),
            virtual_guilds,
            sessions: Mutex::new(HashMap::new()),
            virtual_sessions: Mutex::new(HashMap::new()),
            played_counted: Mutex::new(HashMap::new()),
            gen_counter: AtomicU64::new(1),
            play_fail: Mutex::new(HashMap::new()),
            speaking: std::sync::Mutex::default(),
            gone: Default::default(),
            turns: std::sync::Mutex::default(),
            flights: std::sync::Mutex::default(),
        }
    }

    async fn turn(&self, guild_id: u64) -> Turn {
        let lock = self.turns.lock().unwrap().entry(guild_id).or_default().clone();
        Turn { guild_id, _held: lock.lock_owned().await }
    }

    /// 대기열을 바꾸고(`change`), 그래서 지금 곡이 달라졌으면 옛 소리를 끊는다 — 한 차례 안에서.
    /// 새 곡을 트는 것은 부르는 쪽이 이어서 [`Self::sync_guild`] 로 한다. `change` 안에서 이 코디네이터를 부르지 않는다.
    pub async fn swap<T>(&self, app: &Arc<App>, guild_id: u64, change: impl Future<Output = T>) -> T {
        let turn = self.turn(guild_id).await;
        let out = change.await;
        let now = app.player.get_state(guild_id).await.current_item.map(|item| item.id);
        let physical = self.sessions.lock().await.get(&guild_id).map(|s| s.item_id.clone());
        let virtual_song = self.virtual_sessions.lock().await.get(&guild_id).map(|s| s.item_id.clone());
        if [physical, virtual_song].iter().flatten().any(|sounding| Some(sounding) != now.as_ref()) {
            self.cancel_current(&turn).await;
        }
        out
    }

    /// `item_id` 곡을 `position` 부터 다시 틀게 한다(이어서 [`Self::sync_guild`]). 지금 곡이 아니면 `false`.
    pub async fn seek_item(&self, app: &Arc<App>, guild_id: u64, item_id: &str, position: CsTimeSpan) -> bool {
        let turn = self.turn(guild_id).await;
        let moved = app.player.set_start_offset_of(guild_id, item_id, position).await;
        if moved {
            self.cancel_current(&turn).await;
        }
        moved
    }

    /// 대기열은 그대로 두고 소리만 끊는다.
    pub async fn silence(&self, guild_id: u64) {
        let turn = self.turn(guild_id).await;
        self.cancel_current(&turn).await;
    }

    /// 같은 곡을 둘이 함께 준비하지 않게 하는 자물쇠. 거의 동시에 온 두 요청은 둘째가 기다렸다가 이미 나오는
    /// 것을 보고 돌아간다. **곡이 바뀌면 다른 자물쇠**라, 넘긴 뒤의 새 곡은 옛 곡 받기를 기다리지 않는다.
    fn flight(&self, guild_id: u64, item_id: &str) -> Arc<Mutex<()>> {
        let mut flights = self.flights.lock().unwrap();
        let flight = flights.entry(guild_id).or_default();
        if flight.0 != item_id {
            *flight = (item_id.to_string(), Arc::default());
        }
        flight.1.clone()
    }

    fn is_speaking(&self, guild_id: u64) -> bool {
        self.speaking.lock().unwrap().contains_key(&guild_id)
    }

    /// 노래 위에 말소리를 겹친다 — 노래는 끊지 않고 말하는 동안만 낮춘다. 위치·대기열·일시정지는 건드리지 않는다
    /// (말소리는 따로 도는 트랙이라 멈춰 있을 때도 들린다). 말이 끝나고 소리를 되돌린 뒤 돌아온다.
    /// `pcm` 은 48 kHz f32 스테레오. 부르는 쪽이 길드마다 한 번에 하나만 부른다.
    ///
    /// **되돌리는 일은 따로 도는 작업이 맡는다** — 부른 쪽이 기다리다 취소돼도 말을 마치고 노래 소리를 되돌린다.
    pub async fn speak_over(
        self: &Arc<Self>,
        app: &Arc<App>,
        guild_id: u64,
        call: Arc<Mutex<songbird::Call>>,
        pcm: Vec<u8>,
        length: Duration,
    ) -> Result<Spoken, String> {
        let (pcm, made_db, level) = level_speech(&pcm).ok_or("소리가 비어 있음")?;
        self.while_speaking(app, guild_id, level, move |gain| mix_speech(call, pcm, length, gain))
            .await
            .and_then(|(played, volume, talk)| {
                if played.is_zero() {
                    return Err("말소리가 나가지 않음".into());
                }
                let gain = song_gain(volume, Some(talk));
                Ok(Spoken {
                    played,
                    length,
                    made_db,
                    sent_db: talk.speech_db,
                    song_gain: gain,
                    song_db: talk.song_db.map(|song| song + to_db(gain)),
                })
            })
    }

    /// `speak`(말소리 배율을 받아 말하고, 섞은 길이를 돌려준다)가 도는 동안 노래를 낮춘다. 어떻게 끝나든 —
    /// 죽거나, 부른 쪽이 취소돼도 — 노래 소리를 되돌린다. (섞은 길이, 볼륨, 이 말의 기록).
    async fn while_speaking<F>(
        self: &Arc<Self>,
        app: &Arc<App>,
        guild_id: u64,
        level: f32,
        speak: impl FnOnce(f32) -> F + Send + 'static,
    ) -> Result<(Duration, i32, Talk), String>
    where
        F: Future<Output = Duration> + Send + 'static,
    {
        let (me, app) = (self.clone(), app.clone());
        tokio::spawn(async move {
            let volume = app.player.get_state(guild_id).await.effective_volume;
            let gain = speech_gain(volume);
            let id = me.gen_counter.fetch_add(1, Ordering::Relaxed);
            let mut talk = Talk { id, speech_db: level + to_db(gain), song_db: None };
            me.speaking.lock().unwrap().insert(guild_id, talk);
            me.settle_volume(&app, guild_id).await;
            // 따로 돌린다 — 얹다가 죽어도 아래에서 노래 소리를 되돌린다.
            let mut speech = tokio::spawn(speak(gain));
            let played = loop {
                tokio::select! {
                    played = &mut speech => break played.unwrap_or_default(),
                    () = tokio::time::sleep(FOLLOW_EVERY) => me.follow_song(guild_id).await,
                }
            };
            {
                let mut speaking = me.speaking.lock().unwrap();
                // 취소된 앞의 말이 끝난 것이면 그 뒤에 시작한 말의 표시는 두고 간다.
                if let Some(now) = speaking.get(&guild_id).copied().filter(|now| now.id == id) {
                    talk = now;
                    speaking.remove(&guild_id);
                }
            }
            me.settle_volume(&app, guild_id).await;
            (played, volume, talk)
        })
        .await
        .map_err(|_| "말하다 멈춤".to_string())
    }

    /// 말하는 동안 노래가 커졌으면 더 낮춘다. 말이 끝날 때까지 도로 올리지 않는다(출렁이지 않게).
    async fn follow_song(&self, guild_id: u64) {
        let sessions = self.sessions.lock().await;
        let Some(session) = sessions.get(&guild_id) else { return };
        let louder = {
            let speaking = self.speaking.lock().unwrap();
            let Some(talk) = speaking.get(&guild_id) else { return };
            session.meter.level().is_some_and(|now| talk.song_db.is_none_or(|known| now > known + 0.3))
        };
        if louder {
            let _ = session.handle.set_volume(self.song_volume(guild_id, session.volume, &session.meter));
        }
    }

    /// 지금 노래에 줄 소리 크기. 말하는 중이면 그 노래의 크기까지 본다.
    fn song_volume(&self, guild_id: u64, volume_percent: i32, meter: &SongMeter) -> f32 {
        let talk = self.speaking.lock().unwrap().get_mut(&guild_id).map(|talk| {
            talk.song_db = talk.song_db.into_iter().chain(meter.level()).reduce(f32::max);
            *talk
        });
        song_gain(volume_percent, talk)
    }

    /// 노래 소리를 지금 볼륨 설정에 맞춘다. 읽고 맞추는 사이 볼륨이 바뀌었으면 다시 맞춘다 —
    /// 방금 바꾼 볼륨을 옛 값으로 덮지 않게.
    async fn settle_volume(&self, app: &Arc<App>, guild_id: u64) -> i32 {
        let mut volume = app.player.get_state(guild_id).await.effective_volume;
        loop {
            self.apply_volume(guild_id, volume).await;
            let now = app.player.get_state(guild_id).await.effective_volume;
            if now == volume {
                return volume;
            }
            volume = now;
        }
    }

    /// 이 곡의 0초 지점 UTC (§31). 웹이 절대 시각으로 따라가게 하는 값이다.
    pub async fn schedule(&self, guild_id: u64) -> Option<TrackSchedule> {
        {
            let sessions = self.sessions.lock().await;
            if let Some(s) = sessions.get(&guild_id) {
                return Some(TrackSchedule {
                    started_utc: s.started_utc,
                });
            }
        }
        // 물리 세션이 없으면 가상 세션을 본다. **화면은 시각표가 어디서 왔는지 묻지 않는다** —
        // 이 한 자리 덕분에 진행바·웹 재생·동기화가 전부 그대로 따라온다.
        let virtuals = self.virtual_sessions.lock().await;
        virtuals.get(&guild_id).map(|v| TrackSchedule {
            started_utc: v.started_utc,
        })
    }

    /// 스킵·되감기처럼 **모두가 같은 순간에 같은 지점을 시작해야 할 때** 쓴다 (§31).
    ///
    /// 지금 당장이 아니라 `lead` 만큼 미래로 잡는다. 서버가 "지금부터" 라고 하면
    /// 그 말이 클라이언트마다 다른 시각에 도착해서 각자 다른 지점에서 시작한다.
    /// 조금 미래로 잡아 두면 모두가 그 시각을 기다렸다 함께 출발한다.
    pub async fn schedule_start_in(&self, guild_id: u64, lead: Duration, position: Duration) {
        let mut sessions = self.sessions.lock().await;
        if let Some(session) = sessions.get_mut(&guild_id) {
            session.started_utc = chrono::Utc::now()
                + chrono::Duration::from_std(lead).unwrap_or_default()
                - chrono::Duration::from_std(position).unwrap_or_default();
        }
    }

    /// 지금 나오는 소리가 `item_id` 곡일 때만 그 위치.
    pub async fn position_of(&self, guild_id: u64, item_id: &str) -> Option<Duration> {
        let playing = {
            let physical = self.sessions.lock().await.get(&guild_id).map(|s| s.item_id == item_id);
            match physical {
                Some(same) => same,
                None => self.virtual_sessions.lock().await.get(&guild_id).is_some_and(|v| v.item_id == item_id),
            }
        };
        if playing { self.current_position(guild_id).await } else { None }
    }

    /// 현재 곡의 재생 위치 (시작 오프셋 포함). /현재곡 진행바용.
    pub async fn current_position(&self, guild_id: u64) -> Option<Duration> {
        // 핸들만 꺼내고 락을 놓은 뒤에 묻는다 (`probe_track` 주석 참고).
        let session = {
            let sessions = self.sessions.lock().await;
            sessions
                .get(&guild_id)
                .map(|s| (s.handle.clone(), s.start_offset))
        };
        if let Some((handle, start_offset)) = session {
            // **물리 계산은 그대로 둔다.** `started_utc` 를 보지 않고 핸들 위치를 쓴다 —
            // 둘을 통일하려 들면 기존 진행바가 틀어진다.
            let TrackProbe::Alive(info) = probe_track(&handle).await else {
                return None;
            };
            return Some(start_offset + info.position);
        }
        let virtuals = self.virtual_sessions.lock().await;
        virtuals.get(&guild_id).map(|v| v.position())
    }

    pub async fn apply_volume(&self, guild_id: u64, volume_percent: i32) {
        let mut sessions = self.sessions.lock().await;
        if let Some(s) = sessions.get_mut(&guild_id) {
            s.volume = volume_percent;
            let _ = s.handle.set_volume(self.song_volume(guild_id, volume_percent, &s.meter));
        }
    }

    /// 현재 음성 세션이 있는(재생 중인) 길드 id 목록 — 웹 전역 설정 변경을 라이브 반영할 때 사용.
    pub async fn active_guild_ids(&self) -> Vec<u64> {
        self.sessions.lock().await.keys().copied().collect()
    }

    pub async fn apply_pause(&self, guild_id: u64, paused: bool) {
        {
            let sessions = self.sessions.lock().await;
            if let Some(s) = sessions.get(&guild_id) {
                if paused {
                    let _ = s.handle.pause();
                } else {
                    let _ = s.handle.play();
                }
                return;
            }
        }
        // 가상 세션은 멈출 핸들이 없다. **위치를 얼려서 담고**, 풀 때 그 지점을 0초로 삼아
        // `started_utc` 를 다시 잡는다. 안 그러면 멈춰 있는 동안에도 위치가 계속 흐른다.
        let mut virtuals = self.virtual_sessions.lock().await;
        if let Some(v) = virtuals.get_mut(&guild_id) {
            match (paused, v.paused_at) {
                (true, None) => v.paused_at = Some(v.position()),
                (false, Some(frozen)) => {
                    v.started_utc = chrono::Utc::now()
                        - chrono::Duration::from_std(frozen).unwrap_or_default();
                    v.paused_at = None;
                }
                _ => {}
            }
        }
    }

    /// 지금 나오는 소리를 끊는다. 부르는 쪽이 [`Turn`] 을 쥐고 있어야 한다.
    async fn cancel_current(&self, turn: &Turn) {
        let guild_id = turn.guild_id;
        {
            let mut sessions = self.sessions.lock().await;
            if let Some(s) = sessions.remove(&guild_id) {
                let _ = s.handle.stop();
            }
        }
        // 가상 세션도 같이 버린다. 남겨 두면 물리와 시각표가 두 벌이 된다.
        self.virtual_sessions.lock().await.remove(&guild_id);
        self.virtual_guilds.lock().unwrap().remove(&guild_id);
    }

    /// 봇이 음성 채널을 들락날락한 것을 활동 기록에 남긴다 (§13.3).
    ///
    /// **행위자가 사람이 아닐 수 있다.** 강제 퇴장이나 빈 채널 정리는 아무도 시키지 않은
    /// 일이라 `봇` 으로 적는다. 사람이 `/참여`·`/나가기` 로 시킨 것은 그 명령 쪽에서 이미
    /// 남기므로, 여기서는 **상태가 실제로 바뀌었을 때만** 한 줄 남긴다 — 안 그러면 같은
    /// 일이 두 줄이 된다.
    async fn record_voice_change(&self, app: &Arc<App>, guild_id: u64) {
        let now = crate::web::remote::bot_voice_status_of(app, guild_id);
        let was_in_voice = self.sessions.lock().await.contains_key(&guild_id);
        let (action, channel) = match (was_in_voice, now.in_voice()) {
            // 세션이 있었는데 지금 음성에 없다 — 나갔거나 쫓겨났다.
            (true, false) => ("voice.leave", None),
            // 세션이 없었는데 지금 있다 — 들어왔다.
            (false, true) => ("voice.join", now.channel_name.clone()),
            // 둘 다 있으면 방을 옮긴 것이다. 둘 다 없으면 기록할 게 없다.
            (true, true) => ("voice.move", now.channel_name.clone()),
            (false, false) => return,
        };
        let _ = app.remote.add_audit(
            guild_id,
            0,
            "봇",
            action,
            channel.as_deref(),
            None,
            None,
            true,
            None,
        );
    }

    /* 재생 실패로 곡이 넘어간 것을 **리모컨 활동 기록에도** 남긴다 (§10.8).
     *
     * 예전에는 디스코드 채널에만 알렸다. 그래서 리모컨만 보는 사람에게는 곡이 아무 이유
     * 없이 줄줄이 사라지는 것으로 보였고, 활동 기록에는 아무것도 없으니 원인을 찾을
     * 실마리가 없었다. 사람이 넘긴 것과 문구를 다르게 해서 서로 의심하지 않게 한다.
     *
     * **원문을 통째로 남긴다.** 채널에는 `(403)` 같은 조각만 나가지만 여기는 사후에
     * 뒤져 보는 원장이라 자를 이유가 없다. 예전에는 이 자리에 `None` 이 들어가서
     * 무엇이 왜 실패했는지가 **어디에도** 안 남았다.
     *
     * `success` 도 `false` 로 바로잡는다. 예전에는 `true` 였는데, 관리 콘솔이
     * `success === false` 일 때만 사유를 그리기 때문에 사유를 채워도 화면에 안 떴다.
     * 사람 피드 노출은 이 값과 무관하다 — `is_human_visible()` 이 `user_id != 0` 도
     * 함께 요구하는데 봇이 남기는 행은 `user_id` 가 0이라 어차피 걸리지 않는다.
     */
    pub(crate) fn record_playback_failure(
        &self,
        app: &Arc<App>,
        guild_id: u64,
        action: &str,
        title: &str,
        reason: &str,
    ) {
        let _ = app.remote.add_audit(
            guild_id,
            0,
            "봇",
            action,
            Some(title),
            None,
            None,
            false,
            Some(reason),
        );
    }

    /// 봇의 음성 상태가 바뀌었다 — 재생 위치를 잃지 않고 넘긴다.
    ///
    /// **순서가 전부다.** songbird 시작 위치는 `QueueItem.start_offset` 에서 오고
    /// `started_utc` 도 그 값으로 다시 만들어진다(`play_track`). 그래서 세션을 먼저 버리면
    /// 흘러간 위치를 잃고 곡이 **처음부터 다시 시작한다.**
    ///
    /// ```text
    /// 1. 지금 위치를 읽는다        2. start_offset 에 쓴다        3. 그다음에 세션을 버린다
    /// ```
    ///
    /// 강제 퇴장도 여기로 온다. 예전에는 `voice_state_update` 가 세션을 안 건드려서,
    /// Discord 캐시는 미연결인데 물리 세션이 남아 시각표가 계속 나갔다 — 그 자체가 버그였다.
    /// 음성 상태가 밖에서 바뀌었을 때 저장된 바인딩을 어떻게 할까.
    /// 판단만 하는 함수라 Discord 없이도 검사할 수 있다.
    fn handoff_binding(live: Option<u64>, stored: Option<u64>) -> BindingChange {
        match live {
            Some(actual) if stored != Some(actual) => BindingChange::Rebind(actual),
            None if stored.is_some() => BindingChange::Clear,
            _ => BindingChange::Keep,
        }
    }

    pub async fn handoff_voice_change(self: &Arc<Self>, app: &Arc<App>, guild_id: u64) {
        self.record_voice_change(app, guild_id).await;

        /* **바인딩을 현실에 맞춘다.** 이게 없으면 봇이 자기 발로 돌아온다.
         *
         * 저장된 `voice_channel_id` 는 "다음에 어디로 들어갈까" 라서 강제 퇴장 뒤에도
         * 남아 있었다. 그런데 바로 아래 `sync_guild` 가 그 값으로 `play_track` 을 부르니,
         * 누가 봇을 뺀 **그 순간** 다시 들어왔다. 부르지도 않았는데 돌아오는 게 이것이다.
         *
         * 그래서 누가 밖에서 우리를 옮기거나 뺐으면 저장값도 따라간다.
         *   · 다른 방으로 끌려갔다  → 그 방으로 바꾼다. 끌고 간 자리에서 계속 튼다.
         *   · 아무 데도 없다        → 지운다. 다시 부를 때까지 안 들어간다.
         *
         * 웹 재생기 모드는 이 값과 무관하다. `sync_guild` 가 Discord 캐시를 먼저 보고
         * 가상 재생을 챙긴 뒤에야 여기로 오므로, 봇 없이 듣던 사람은 그대로 이어 듣는다.
         */
        let live = crate::web::remote::bot_voice_status_of(app, guild_id);
        let stored = app.player.get_state(guild_id).await.voice_channel_id;
        match Self::handoff_binding(live.channel_id, stored) {
            BindingChange::Rebind(actual) => {
                app.player.connect_voice(guild_id, actual).await;
            }
            BindingChange::Clear => {
                app.log.info(
                    "Voice",
                    &format!(
                        "길드 {guild_id}: 음성에서 빠져서 채널 연결을 풀었어요. 다시 부르기 전까지는 안 들어가요."
                    ),
                );
                app.player.disconnect_voice(guild_id).await;
            }
            BindingChange::Keep => {}
        }

        // 위치는 차례 밖에서 읽는다(드라이버가 늦게 답할 수 있다). 그사이 곡이 바뀌었으면 안 적힌다.
        let playing = {
            let physical = self
                .sessions
                .lock()
                .await
                .get(&guild_id)
                .map(|s| (s.item_id.clone(), s.generation, Some(s.start_offset)));
            match physical {
                Some(found) => Some(found),
                None => self
                    .virtual_sessions
                    .lock()
                    .await
                    .get(&guild_id)
                    .map(|v| (v.item_id.clone(), v.generation, None)),
            }
        };
        if let Some((item_id, generation, started_at)) = playing {
            let position = self.position_of(guild_id, &item_id).await;
            // 봇이 들어왔다는 이 신호는 그 연결로 곡을 막 틀기 시작한 직후에도 온다. 그 곡을 다시 틀 까닭은 없다.
            let just_started = started_at
                .zip(position)
                .is_some_and(|(from, now)| now.saturating_sub(from) < Duration::from_millis(500));
            if just_started && live.channel_id.is_some() {
                return;
            }
            let turn = self.turn(guild_id).await;
            // 그사이 누가 위치를 옮겼거나 새 곡이 나오기 시작했으면 그 소리는 옛것이 아니다.
            if self.is_generation(guild_id, generation).await {
                // 0초면 굳이 쓰지 않는다 — 아직 시작 전이거나 방금 바뀐 곡이다.
                if let Some(pos) = position.filter(|pos| *pos > Duration::from_millis(500)) {
                    app.player.set_start_offset_of(guild_id, &item_id, CsTimeSpan(pos)).await;
                }
                // 여기서 물리·가상 양쪽을 다 버린다. 위치는 이미 큐 항목에 적어 뒀다.
                self.cancel_current(&turn).await;
            }
        }
        self.sync_guild(app, guild_id).await;
    }

    /// 봇이 음성에 없을 때 가상 재생을 맞춘다. **돌봐 줬으면 `true`** 를 준다.
    ///
    /// `false` 면 아래의 기존 경로가 그대로 돈다 — 모드가 꺼져 있거나 들을 사람이 없는
    /// 평소 상태에서는 **도입 전과 완전히 같게** 동작한다는 뜻이다.
    async fn reconcile_virtual(
        self: &Arc<Self>,
        app: &Arc<App>,
        guild_id: u64,
        state: &GuildPlayerState,
    ) -> VirtualOutcome {
        let settings = app.remote.load_guild_settings(guild_id);
        let listeners = app
            .web_listener_count
            .get()
            .map(|counter| counter(guild_id))
            .unwrap_or(0);

        // 켤 이유가 없으면 도는 것을 정리하고 손을 뗀다.
        if !settings.web_player_mode || listeners == 0 || state.current_item.is_none() {
            /* **멈추기 전에 듣던 자리를 적어 둔다.**
             *
             * 마지막 사람이 `웹에서 듣기` 를 끄면 시각표가 멈추는데, 예전에는 위치를
             * 안 남기고 버렸다. 그래서 봇을 불러 이어 들으려 하면 **곡이 처음부터**
             * 다시 시작했다 — 듣던 자리를 잃는 게 진짜 손해다.
             * 이제 그대로 남아서, 봇이 들어오면 그 지점부터 잇는다. */
            let turn = self.turn(guild_id).await;
            let stopped = self.virtual_sessions.lock().await.remove(&guild_id);
            self.virtual_guilds.lock().unwrap().remove(&guild_id);
            if let Some(session) = stopped {
                let resume_at = session.position();
                if resume_at > Duration::from_millis(500) {
                    app.player
                        .set_start_offset_of(guild_id, &session.item_id, CsTimeSpan(resume_at))
                        .await;
                }
                drop(turn);
                app.log.info(
                    "Playback",
                    &format!(
                        "웹 재생기 시각표를 멈췄어요 — {:.0}초 지점을 남겨 뒀어요 (guild {guild_id}).",
                        resume_at.as_secs_f64()
                    ),
                );
            }
            return VirtualOutcome::NotMine;
        }
        let current = state.current_item.clone().expect("바로 위에서 확인함");

        if !current.track.is_live && app.remote.load_stream_settings().enabled
            && app.cache.get(&current.track.cache_key()).is_none()
            && app.cache.begin_background_prepare(&current.track.cache_key()) {
            self.clone().spawn_web_prepare(app.clone(), guild_id, current.clone());
        }

        // **길이를 모르면 시작하지 않는다.** 0 으로 두면 곡이 즉시 끝난 것으로 처리돼
        // 대기열이 순식간에 비워진다. 대기열은 손대지 않고 그 자리에 멈춘 채 둔다.
        /* **길이를 모르면 물어보고, 그래도 모르면 넘긴다.**
         *
         * 웹 재생은 곡이 언제 끝나는지 알아야 다음 곡으로 넘어갈 수 있어서 길이가 꼭 필요하다.
         * 예전에는 여기서 그냥 손을 떼면서 `true`(내가 처리했다)를 돌려줬는데, 그러면
         * `sync_guild` 가 **아래 실제 재생 경로까지 건너뛰고 그대로 끝난다.** 곡은 영영
         * 시작하지 않고 대기열도 안 넘어가서, 같은 경고만 몇 분이고 반복됐다 — 실제로 그랬다.
         *
         * 길이는 검색 결과(flat playlist)로 담긴 곡에 자주 비어 있다. 그럴 때 한 번
         * 물어보면 대개 알 수 있다. 그래도 모르면 **멈춰 있는 것보다 넘기는 게 낫다.** */
        let duration = match current.track.duration {
            Some(value) => Duration::from_secs_f64(value.as_secs_f64()),
            /* **라이브는 길이가 없는 게 정상이다** (§40).
             *
             * 아래 "길이를 모르면 물어보고, 그래도 모르면 넘긴다" 는 규칙에 그대로 걸려서
             * 라이브를 담으면 조용히 지나갔다. 라이브는 끝나는 시각이 없으므로 끝을 기다리는
             * 타이머도 걸지 않는다 — 방송이 끝나면 그때 다음 곡으로 넘어간다. */
            None if current.track.is_live => {
                app.log.info(
                    "Playback",
                    &format!(
                        "'{}' 은 라이브라 끝나는 시각 없이 틀어요 (guild {guild_id}).",
                        current.track.display_title()
                    ),
                );
                Duration::ZERO
            }
            None => {
                /* 싼 것부터 본다.
                 *
                 * 1) **받아 둔 파일.** 한 번이라도 튼 곡이면 캐시에 길이가 이미 적혀 있다.
                 *    네트워크도 안 타고 유튜브를 또 두드리지도 않는다.
                 * 2) 그래도 없으면 물어본다. */
                let from_cache = app
                    .cache
                    .get(&current.track.cache_key())
                    .and_then(|entry| entry.duration)
                    .map(|value| Duration::from_secs_f64(value.as_secs_f64()))
                    .filter(|value| !value.is_zero());

                let looked_up = match from_cache {
                    Some(found) => Some(found),
                    None => app
                        .ytdlp()
                        .inspect_track(&current.track.source_url, current.track.provider)
                        .await
                        .and_then(|track| track.duration)
                        .map(|value| Duration::from_secs_f64(value.as_secs_f64()))
                        .filter(|value| !value.is_zero()),
                };

                match looked_up {
                    Some(found) => {
                        app.log.info(
                            "Playback",
                            &format!(
                                "'{}' 의 길이를 알아내서 웹 재생을 시작해요 ({}초, guild {guild_id}).",
                                current.track.display_title(),
                                found.as_secs()
                            ),
                        );
                        // 알아낸 길이를 큐 항목에 적어 둔다. 안 그러면 다음 호출마다 또 물어본다.
                        app.player
                            .fill_missing_duration(guild_id, &current.track.cache_key(), CsTimeSpan(found))
                            .await;
                        found
                    }
                    None => {
                        // 알아보는 사이 누가 넘겼으면 다음 곡까지 넘기지 않고, 그 곡으로 다시 맞춘다.
                        if !self
                            .swap(app, guild_id, app.player.skip_item(guild_id, Some(&current.id), None))
                            .await
                        {
                            return VirtualOutcome::Again;
                        }
                        app.log.warn(
                            "Playback",
                            &format!(
                                "'{}' 은 길이를 알 수 없어 넘어가요 (guild {guild_id}).",
                                current.track.display_title()
                            ),
                        );
                        /* 이 갈래에는 도구가 준 오류 문자열이 없다 — 길이를 못 읽었다는
                         * 우리 판단이 전부다. 그래도 사유 자리를 비워 두지는 않는다.
                         * 비워 두면 활동 기록에서 "왜 사라졌는지 모름" 이 되어 버린다. */
                        self.record_playback_failure(
                            app,
                            guild_id,
                            "playback.failed",
                            current.track.display_title(),
                            "곡 길이를 알 수 없어 웹 재생기가 틀 수 없었어요.",
                        );
                        // **여기서 멈추면 안 된다.** 대기열을 한 칸 밀었으니 다시 맞춘다.
                        crate::player::side_effects::ensure_autoplay(
                            app.clone(),
                            self.clone(),
                            guild_id,
                            true,
                        )
                        .await;
                        return VirtualOutcome::Again;
                    }
                }
            }
        };

        let turn = self.turn(guild_id).await;
        // 길이를 알아보는 사이 곡·위치·일시정지가 바뀌었을 수 있다.
        let live = app.player.get_state(guild_id).await;
        let Some(current) = live.current_item.clone().filter(|now| now.id == current.id) else {
            return VirtualOutcome::Again;
        };
        // 같은 곡이 이미 돌고 있으면 그대로 둔다. 매 호출마다 새로 잡으면 위치가 0 으로 돌아간다.
        if self.virtual_sessions.lock().await.get(&guild_id).is_some_and(|v| v.item_id == current.id) {
            return VirtualOutcome::Handled;
        }

        let generation = self.gen_counter.fetch_add(1, Ordering::Relaxed);
        let start_offset = Duration::from_secs_f64(current.start_offset.as_secs_f64());
        let started_utc = chrono::Utc::now()
            - chrono::Duration::from_std(start_offset).unwrap_or_default();
        {
            let mut virtuals = self.virtual_sessions.lock().await;
            self.virtual_guilds.lock().unwrap().insert(guild_id);
            virtuals.insert(
                guild_id,
                VirtualSession {
                    item_id: current.id.clone(),
                    started_utc,
                    paused_at: live.is_paused.then_some(start_offset),
                    generation,
                },
            );
        }
        drop(turn);
        self.settle(app, guild_id, generation).await;
        app.log.info(
            "Playback",
            &format!(
                "웹 재생기 시각표 시작: '{}' (guild {guild_id}, 듣는 사람 {listeners}명).",
                current.track.display_title()
            ),
        );

        // 물리 재생과 **같은 시작 훅**을 태운다. 안 부르면 다음 곡 프리페치·자동추천
        // preview·재생 카드가 하나도 안 돈다.
        //
        // 다만 **인계는 새 시작이 아니다.** 봇이 나가서 가상이 이어받는 경우 같은 곡인데도
        // 훅을 다시 태우면 프리페치·preview 가 두 번 돌고 디스코드에 카드가 또 올라간다.
        // `played_counted` 가 이미 "이 곡은 세었다" 를 길드별로 들고 있으므로 그걸 본다.
        let already_started = {
            let counted = self.played_counted.lock().await;
            counted.get(&guild_id).map(|id| id == &current.id).unwrap_or(false)
        };
        if !already_started {
            crate::player::side_effects::on_track_started(
                app.clone(),
                self.clone(),
                guild_id,
                current.clone(),
            );
        }

        self.clone()
            .spawn_virtual_timer(app.clone(), guild_id, current.id, generation, duration, start_offset);
        VirtualOutcome::Handled
    }

    /// 웹 재생기로 듣는 지금 곡을 받아 둔다. 다 받기를 기다리면 임베드로 이미 듣는 사람의 시각표까지 밀려서 따로 돈다.
    /// 없어진 영상이면 대기열에서 빼고 다음 곡으로 넘긴다.
    fn spawn_web_prepare(self: Arc<Self>, app: Arc<App>, guild_id: u64, item: QueueItem) {
        tokio::spawn(async move {
            let global = app.db.load_global_settings();
            let ytdlp = app.ytdlp().with_retry_rounds(1);
            let Err(error) = app
                .cache
                .prepare(&item.track, &ytdlp, global.cache_limit_gb, global.sponsorblock_remove)
                .await
            else {
                return;
            };
            app.log.warn("Download", &format!("웹 현재 곡을 준비하지 못했어요: {error}"));
            if crate::player::gone::drop_if_gone(&app, &self, guild_id, &item.track, &error, Some(&item.id)).await {
                crate::player::side_effects::ensure_autoplay(app.clone(), self.clone(), guild_id, true).await;
                self.sync_guild(&app, guild_id).await;
            }
        });
    }

    /// 곡이 끝날 시각에 깨어나 다음 곡으로 넘긴다.
    ///
    /// **남은 시간만 기다린다** — 이어재생·seek 로 중간부터 시작했으면 그만큼 빼야 한다.
    /// 깨어나서는 자기 세대가 아직 살아 있는지 먼저 본다. 그 사이 스킵·정지·봇 합류가
    /// 있었으면 세대가 바뀌어 있고, 그때는 아무것도 하지 않는다.
    fn spawn_virtual_timer(
        self: Arc<Self>,
        app: Arc<App>,
        guild_id: u64,
        item_id: String,
        generation: u64,
        duration: Duration,
        start_offset: Duration,
    ) {
        /* **라이브는 끝나는 시각이 없다** (§40).
         *
         * 길이가 0 이면 "이미 끝났다" 로 읽혀서 곡이 시작하자마자 다음으로 넘어간다.
         * 라이브는 방송이 실제로 끊길 때 넘어가면 되므로 타이머를 아예 안 건다. */
        if duration.is_zero() {
            return;
        }
        let remaining = duration.saturating_sub(start_offset);
        tokio::spawn(async move {
            tokio::time::sleep(remaining).await;
            // **물리 자연 종료와 같은 길을 그대로 탄다.** 이걸 재사용하지 않으면
            // 자동재생 보충과 다음 세션 생성이 끊긴다. 세대가 다르면 거기서 손을 뗀다.
            self.song_ended(&app, guild_id, &item_id, generation).await;
        });
    }

    pub async fn leave_voice(&self, app: &Arc<App>, guild_id: u64) {
        self.silence(guild_id).await;
        self.disconnect(app, guild_id).await;
    }

    /// 음성 연결을 버린다. 차례를 쥐고 부르지 않는다([`Turn`]).
    async fn disconnect(&self, app: &Arc<App>, guild_id: u64) {
        if let Some(manager) = app.songbird.get() {
            let _ = manager
                .remove(songbird::id::GuildId(
                    std::num::NonZeroU64::new(guild_id).unwrap(),
                ))
                .await;
        }
    }

    /// 저장 상태와 실제 음성 세션을 맞춘다 — 모든 재생 전이의 단일 진입점.
    /// 재생 실패(다운로드 403/삭제된 영상/ffmpeg 등) 시 다음 곡으로 넘어가며 재시도한다.
    /// 큐 전체가 재생 불가면 연속 실패 상한에서 멈춰 무한 스킵을 막는다.
    pub async fn sync_guild(self: &Arc<Self>, app: &Arc<App>, guild_id: u64) {
        /* **다음 곡을 미리 받아 둔다 — 여기 한 곳에서.**
         *
         * 이 봇은 곡을 통째로 받은 뒤에야 소리를 낸다. 그래서 미리 받아 두지 못한 곡은
         * 사용자가 그 다운로드 시간을 그대로 기다린다.
         *
         * 그런데 미리 받는 일이 **곡 시작과 스킵 때만** 걸려 있었다. 곡을 담는 경로에는
         * 웹이든 디스코드든 하나도 없었고, 하필 사용자가 곡을 담으면 자동 재생이 잡아
         * 둔 후보를 버린다(`PlayerManager::enqueue_inner`). 즉 **이미 받아 둔 곡을
         * 버리고 한 번도 안 받아 본 곡을 다음 자리에 앉히는** 셈이라 손해가 두 배였다.
         *
         * 담기·빼기·순서 바꾸기가 전부 여기를 지나므로, 열 군데에 흩어 놓는 대신 이 목에
         * 한 번 건다. 이미 받아 둔 곡이면 `prepare` 가 즉시 돌아오므로 헛돌아도 싸다. */
        {
            let app2 = app.clone();
            let coordinator = self.clone();
            tokio::spawn(async move {
                crate::player::side_effects::prefetch_next(app2, coordinator, guild_id).await;
            });
        }
        // 준비가 끝날 때마다 곡이 또 바뀌어 있는 상황이 이어질 수 있다. 무한히 쫓아가지
        // 않도록 몇 바퀴만 돈다 — 어차피 다음 `sync_guild` 가 다시 맞춘다.
        let mut stale_rounds = 0u32;
        loop {
            if stale_rounds >= 5 {
                app.log.warn(
                    "Playback",
                    &format!("곡이 계속 바뀌어서 이번 동기화는 여기서 멈춰요 (guild {guild_id})."),
                );
                return;
            }
            let mut state = app.player.get_state(guild_id).await;
            // 이 곡을 다른 요청이 이미 준비하고 있으면 그것이 끝나기를 기다렸다가 다시 본다.
            let _flight = match &state.current_item {
                Some(current) => {
                    let id = current.id.clone();
                    let flight = self.flight(guild_id, &id).lock_owned().await;
                    state = app.player.get_state(guild_id).await;
                    if state.current_item.as_ref().is_none_or(|now| now.id != id) {
                        stale_rounds += 1;
                        continue;
                    }
                    Some(flight)
                }
                None => None,
            };

            // **봇이 실제로 음성에 없으면** 가상 재생을 살펴본다 (웹 재생기 모드).
            //
            // 저장된 `voice_channel_id` 가 아니라 Discord 캐시를 본다 — 저장값은 "다음에
            // 어디로 들어갈까" 라서 강제 퇴장 뒤에도 남는다(§16 B1).
            //
            // 모드가 꺼져 있거나 듣는 사람이 없으면 `reconcile_virtual` 이 아무것도 안 만들고,
            // 그러면 아래 기존 경로가 그대로 돈다 — **도입 전과 완전히 같다.**
            if !crate::web::remote::bot_voice_status_of(app, guild_id).in_voice() {
                match self.reconcile_virtual(app, guild_id, &state).await {
                    VirtualOutcome::Handled => return,
                    // 길이를 모르는 곡을 넘겼다. 넘긴 채로 두면 아무도 그다음을 안 트니
                    // 여기서 처음부터 다시 맞춘다. 계속 넘어가기만 하면 몇 번에서 끊는다.
                    VirtualOutcome::Again => {
                        stale_rounds += 1;
                        continue;
                    }
                    VirtualOutcome::NotMine => {}
                }
            }

            // 음성 채널 미바인딩 → 송출 중지.
            let Some(channel_id) = state.voice_channel_id else {
                let turn = self.turn(guild_id).await;
                if app.player.get_state(guild_id).await.voice_channel_id.is_some() {
                    // 그사이 누가 불렀다.
                    stale_rounds += 1;
                    continue;
                }
                self.cancel_current(&turn).await;
                return;
            };

            /* 현재 곡 없음 → 송출 중지 (연결은 유지: 빈채널 정책이 따로 정리).
             *
             * **다만 자동 재생이 켜져 있으면 빈 채로 두지 않는다.**
             *
             * 예전에는 여기서 그냥 돌아갔다. 그래서 "자동 재생 켜짐 + 트는 곡 없음" 이라는
             * 상태가 **그대로 눌러앉았다.** 자동 재생을 채우는 일이 전부 사건에 걸려 있어서다 —
             * 곡이 끝날 때, 스킵할 때, 토글을 켤 때. 그 사건이 한 번 빗나가면(추천이 실패했거나
             * 봇이 튕겨 나갔거나) 아무도 다시 채우지 않는다.
             *
             * 실제로 그렇게 됐다. 운영 로그에서 `/부르기` 11번 중 5번이 **들어가기만 하고
             * 아무것도 안 틀었다** — 틀 곡이 없었는데 그 사실을 아무도 말해 주지 않았다.
             *
             * `sync_guild` 는 담기·빼기·스킵·부르기가 전부 지나는 목이다. 여기서 한 번
             * 채우면 그 길 전부가 같이 고쳐진다. 한 곳에 걸어 두는 편이 부르는 자리마다
             * 흩어 놓는 것보다 빠뜨릴 데가 적다.
             *
             * 채워졌으면 위로 돌아가 그 곡으로 맞춘다. 못 채웠으면(참고할 곡이 없는 서버)
             * 예전처럼 조용히 끝낸다 — `ensure_autoplay` 가 그 사정을 로그로 남긴다.
             * 한 번 채우면 `current_item` 이 생기므로 이 갈래를 다시 타지 않는다. */
            let Some(current) = state.current_item.clone() else {
                {
                    let turn = self.turn(guild_id).await;
                    if app.player.get_state(guild_id).await.current_item.is_some() {
                        // 그사이 누가 담았다.
                        stale_rounds += 1;
                        continue;
                    }
                    self.cancel_current(&turn).await;
                }
                if crate::player::manager::PlayerManager::should_seed_autoplay(&state, true) {
                    crate::player::side_effects::ensure_autoplay(
                        app.clone(),
                        self.clone(),
                        guild_id,
                        true,
                    )
                    .await;
                    if app
                        .player
                        .get_state(guild_id)
                        .await
                        .current_item
                        .is_some()
                    {
                        continue;
                    }
                }
                return;
            };

            // 같은 곡이 이미 재생 중이면 볼륨/일시정지만 동기화.
            if let Some(generation) = self.is_playing(app, guild_id, &current.id).await {
                self.settle(app, guild_id, generation).await;
                return;
            }

            {
                let turn = self.turn(guild_id).await;
                let live = app.player.get_state(guild_id).await;
                if live.current_item.as_ref().is_none_or(|now| now.id != current.id) {
                    stale_rounds += 1;
                    continue;
                }
                self.cancel_current(&turn).await;
            }
            match self
                .play_track(app, guild_id, channel_id, &current)
                .await
            {
                Ok(PlayOutcome::Started) => {
                    /* **접어 둔 것을 여기서 갚는다.**
                     *
                     * 예전에는 성공하면 카운터를 조용히 지웠다. 그래서 3연속 실패 뒤
                     * 되살아난 경우, 사용자는 첫 줄 하나만 보고 나머지 두 곡이 왜 사라졌는지
                     * 영영 몰랐다. 알림을 줄이는 대신 원인을 지워 버린 셈이 된다.
                     *
                     * 한 번 실패하고 바로 회복한 경우는 이미 그 한 줄을 말했으니 아무 말도 안 한다. */
                    let folded = self.play_fail.lock().await.remove(&guild_id);
                    if let Some(streak) = folded {
                        if !streak.folded.is_empty() {
                            crate::player::side_effects::announce_text(
                                app,
                                guild_id,
                                &format!(
                                    "▶️ 다시 정상이에요. 그 사이 {n}곡을 건너뛰었어요: {list}",
                                    n = streak.folded.len(),
                                    list = folded_summary(&streak.folded)
                                ),
                            )
                            .await;
                        }
                    }
                    return;
                }
                // 준비하는 사이에 곡이 바뀌었다. 실패가 아니므로 실패 수를 세지 않고,
                // 위로 돌아가 **지금 곡**으로 다시 맞춘다.
                Ok(PlayOutcome::Stale) => {
                    stale_rounds += 1;
                    continue;
                }
                // 영상이 없어졌다. 다시 틀 일이 없으니 대기열에서 빼고 다음 곡으로 간다 — 봇이 고장 난 것이
                // 아니라서 연속 실패에는 세지 않는다. 뺄 때마다 대기열이 줄어 끝이 있다.
                Err(e)
                    if crate::player::gone::drop_if_gone(
                        app, self, guild_id, &current.track, &e, Some(&current.id),
                    )
                    .await =>
                {
                    crate::player::side_effects::ensure_autoplay(
                        app.clone(),
                        self.clone(),
                        guild_id,
                        true,
                    )
                    .await;
                }
                Err(e) => {
                    app.log.error(
                        "Playback",
                        &format!("Playback failed for guild {guild_id}: {e}"),
                    );
                    // 받는 사이 누가 넘겼으면 실패로 세지도, 알리지도, 한 곡 더 넘기지도 않는다.
                    let now = app.player.get_state(guild_id).await.current_item;
                    if now.is_none_or(|now| now.id != current.id) {
                        stale_rounds += 1;
                        continue;
                    }
                    let title = current.track.display_title().to_string();
                    let (fails, folded) = {
                        let mut map = self.play_fail.lock().await;
                        let streak = map.entry(guild_id).or_default();
                        streak.count += 1;
                        // 첫 줄로 말할 곡은 접어 둔 목록에 넣지 않는다 — 두 번 말하게 된다.
                        if fail_notice(streak.count) == FailNotice::Fold {
                            streak.folded.push(title.clone());
                        }
                        (streak.count, streak.folded.clone())
                    };
                    /* **왜 사라졌는지 같이 말한다.**
                     *
                     * 예전에는 제목만 나갔다. 듣던 사람에게는 곡이 아무 이유 없이 사라지는
                     * 것으로 보였고, 나중에 들여다보는 운영자도 활동 기록에서 사유를 찾을 수
                     * 없었다(그 자리에 `None` 이 들어가고 있었다).
                     *
                     * 채널에는 괄호 한 조각만, 활동 기록에는 원문까지. 흐르는 대화와 사후에
                     * 뒤져 보는 원장은 필요로 하는 길이가 다르다. */
                    let code = crate::media::ytdlp::fail_code(&e);
                    // **활동 기록은 접지 않는다** — 실패 1건 = 1행. 접는 것은 채널뿐이다.
                    let action = if fails >= MAX_CONSECUTIVE_PLAY_FAILS {
                        "playback.failed.stop"
                    } else {
                        "playback.failed"
                    };
                    self.record_playback_failure(app, guild_id, action, &title, &e);

                    match fail_notice(fails) {
                        FailNotice::Announce => {
                            crate::player::side_effects::announce_text(
                                app,
                                guild_id,
                                &format!(
                                    "⚠️ 재생에 실패해서 다음 곡으로 넘어가요: {title} ({short})",
                                    short = code.short
                                ),
                            )
                            .await;
                        }
                        // 가운데는 채널에 말하지 않는다. 멈추거나 되살아날 때 한꺼번에 갚는다.
                        FailNotice::Fold => {}
                        FailNotice::Stop => {
                            self.play_fail.lock().await.remove(&guild_id);
                            let skipped = if folded.is_empty() {
                                String::new()
                            } else {
                                format!(" 건너뛴 곡: {}.", folded_summary(&folded))
                            };
                            crate::player::side_effects::announce_text(
                                app,
                                guild_id,
                                &format!(
                                    "⚠️ 재생이 연속 {fails}번 실패해서 멈췄어요.{skipped} 잠시 뒤에 `/재생` 으로 다시 시도해 주세요. (마지막 실패: {title} — {short})",
                                    short = code.short
                                ),
                            )
                            .await;
                            return;
                        }
                    }
                    // 망가진 곡을 강제로 지나친다(Track 반복이어도 같은 곡 재착석 방지).
                    // 알리는 사이 누가 이미 넘겼으면 그 곡은 건드리지 않는다.
                    self.swap(app, guild_id, app.player.skip_item(guild_id, Some(&current.id), None))
                        .await;
                    // 큐가 비었으면 자동추천을 시드해 자연종료 경로와 동일하게 이어지게 한다
                    // (안 그러면 마지막 곡이 실패했을 때 autoplay 가 켜져 있어도 침묵으로 끝난다).
                    crate::player::side_effects::ensure_autoplay(
                        app.clone(),
                        self.clone(),
                        guild_id,
                        true,
                    )
                    .await;
                    // 다음 곡으로 루프 재시도.
                }
            }
        }
    }

    async fn play_track(
        self: &Arc<Self>,
        app: &Arc<App>,
        guild_id: u64,
        channel_id: u64,
        item: &QueueItem,
    ) -> Result<PlayOutcome, String> {
        let Some(source) = self.prepare(app, guild_id, channel_id, item).await? else {
            return Ok(PlayOutcome::Stale);
        };
        // 음성 연결을 먼저 잡고 차례를 쥔다 — 연결이 바빠도 넘기기는 기다리지 않는다([`Turn`]).
        let mut call = match &source {
            Source::Call { call, .. } => Some(call.lock().await),
            #[cfg(test)]
            Source::Fake(_) => None,
        };
        let turn = self.turn(guild_id).await;

        /* **그 사이에 곡이 바뀌었으면 이 소리를 내보내면 안 된다.**
         *
         * 여기까지 오는 데 다운로드가 수 초 걸린다. 그동안 스킵이 들어오면 대기열은 이미
         * 다음 곡으로 넘어가 있는데, 뒤늦게 끝난 이 다운로드가 그대로 세션을 덮어써서
         * **화면은 새 곡, 귀에는 옛 곡**이 된다. 403 이 연달아 나던 날처럼 곡이 빠르게
         * 넘어갈 때 특히 잘 벌어진다 — 실패한 곡을 지나치는 동안에도 다운로드는 계속 돈다.
         *
         * 시작 위치·일시정지·볼륨도 받는 동안 바뀌었을 수 있어 여기서 다시 읽은 것을 쓴다.
         * 곡이 다르면 손을 떼고 부른 쪽이 지금 곡으로 다시 맞추게 한다. 받는 사이 봇을
         * 내보냈으면(채널 연결이 풀림) 역시 내보내지 않는다. */
        let live = app.player.get_state(guild_id).await;
        let still = live
            .current_item
            .clone()
            .filter(|now| now.id == item.id && live.voice_channel_id.is_some());
        let Some(item) = still else {
            app.log.info(
                "Playback",
                &format!(
                    "'{}' 준비가 끝나기 전에 곡이 바뀌어서 내보내지 않았어요 (guild {guild_id}).",
                    item.track.display_title()
                ),
            );
            return Ok(PlayOutcome::Stale);
        };
        let (handle, meter) = self.open(app, &source, call.as_deref_mut(), &live, &item).await?;
        drop(call);
        let offset = Duration::from_secs_f64(item.start_offset.as_secs_f64());
        let generation = self.gen_counter.fetch_add(1, Ordering::Relaxed);

        let _ = handle.set_volume(self.song_volume(guild_id, live.effective_volume, &meter));
        if live.is_paused {
            let _ = handle.pause();
        }

        // 재생 횟수 집계 — 같은 곡 이어재생(재접속/워치독)은 item_id 가 같으므로 건너뛴다.
        {
            let mut counted = self.played_counted.lock().await;
            if counted.get(&guild_id).map(String::as_str) != Some(item.id.as_str()) {
                counted.insert(guild_id, item.id.clone());
                app.cache.record_play(&item.track.cache_key(), guild_id);
            }
        }

        // 5) 곡 종료/에러 이벤트 → 다음 곡 전이 / 이어재생.
        let end_handler = TrackEndHandler {
            app: app.clone(),
            coordinator: self.clone(),
            guild_id,
            item_id: item.id.clone(),
            generation,
        };
        let _ = handle.add_event(Event::Track(TrackEvent::End), end_handler);
        let err_handler = TrackErrorHandler {
            app: app.clone(),
            coordinator: self.clone(),
            guild_id,
            item_id: item.id.clone(),
            generation,
            start_offset: offset,
        };
        let _ = handle.add_event(Event::Track(TrackEvent::Error), err_handler);

        // 6) 세션 등록 + 스톨 워치독.
        {
            let mut sessions = self.sessions.lock().await;
            let retry = sessions
                .remove(&guild_id)
                .map(|s| s.retry_count)
                .unwrap_or(0);
            sessions.insert(
                guild_id,
                Session {
                    handle: handle.clone(),
                    item_id: item.id.clone(),
                    generation,
                    start_offset: offset,
                    retry_count: retry,
                    // 0초 지점의 시각. `-ss` 로 건너뛴 만큼은 이미 흘러간 것으로 친다.
                    started_utc: chrono::Utc::now()
                        - chrono::Duration::from_std(offset).unwrap_or_default(),
                    meter: meter.clone(),
                    volume: live.effective_volume,
                },
            );
        }
        drop(turn);
        // 세션에 올리는 사이 말이 시작됐거나, 볼륨·일시정지가 바뀌었을 수 있다 — 한 번 더 맞춘다.
        self.settle(app, guild_id, generation).await;
        self.spawn_stall_watchdog(app.clone(), guild_id, item.id.clone(), generation);

        // 7) 부가 동작: 다음 곡 프리페치 + autoplay preview + 알림.
        crate::player::side_effects::on_track_started(
            app.clone(),
            self.clone(),
            guild_id,
            item.clone(),
        );

        app.log.info(
            "Playback",
            &format!("First PCM frame path armed for guild {guild_id} (songbird driver)."),
        );
        Ok(PlayOutcome::Started)
    }

    /// 파일을 받고 음성 채널에 들어간다. 오래 걸릴 수 있다(다운로드). 받는 사이 곡이 바뀌었거나 봇을
    /// 내보냈으면 들어가지 않고 `None`.
    async fn prepare(
        self: &Arc<Self>,
        app: &Arc<App>,
        guild_id: u64,
        channel_id: u64,
        item: &QueueItem,
    ) -> Result<Option<Source>, String> {
        #[cfg(test)]
        let fake = self.fake.lock().unwrap().clone();
        #[cfg(test)]
        if let Some(fake) = fake {
            return fake.prepare(item).await.map(|()| Some(Source::Fake(fake)));
        }
        let manager = app.songbird.get().ok_or("songbird not ready")?.clone();
        let global = app.db.load_global_settings();

        /* **끝나지 않는 방송은 받을 수 없다.**
         *
         * 이 봇은 곡을 통째로 받아서 트는데, 라이브는 끝이 없으니 받기가 끝나지 않는다.
         * 그러면 인증 창구마다 10분 타임아웃을 꽉 채우고, 그 타임아웃 문구가 하필
         * "일시적 오류" 로 분류돼 재시도까지 돈다 — 최악 두 시간을 매달린다. 그동안 그
         * 서버는 아무 곡도 못 튼다. 웹 재생기 경로에는 이미 라이브 가드가 있는데
         * 디스코드 경로에만 없었다. */
        if item.track.is_live {
            return Err(format!(
                "'{}' 는 생방송이라 디스코드로는 틀 수 없어요. 리모컨의 `웹에서 듣기` 로 들어 주세요.",
                item.track.display_title()
            ));
        }

        /* 1) 파일 준비 (캐시 미스 시 다운로드).
         *
         * 앞 곡이 이미 재시도 사다리를 다 돌고 실패했다면 이 곡에서 같은 실험을 반복하지
         * 않는다. 첫 실패는 그대로 다 해 본다 (`retry_rounds` 주석 참고). */
        let fails_so_far = self
            .play_fail
            .lock()
            .await
            .get(&guild_id)
            .map(|s| s.count)
            .unwrap_or(0);
        let ytdlp = app
            .ytdlp()
            .with_retry_rounds(crate::media::ytdlp::retry_rounds(fails_so_far));
        /* 받고 나면 파일에서 길이를 읽을 수 있다. 검색으로 담은 곡은 길이가 안 와서
         * 화면 총 시간이 `0:00` 이고 웹 재생기는 그 곡을 통째로 건너뛴다 — 아래
         * `prepare` 가 끝난 뒤 캐시에 적힌 값을 상태로 옮긴다. */
        let needs_duration = item.track.duration.is_none();
        /* **한 곡을 받는 데 상한을 둔다.**
         *
         * `prepare` 안쪽은 인증 창구 × 재시도로 최악 두 시간까지 간다. 그런데 이 호출에는
         * 아무 상한도 없어서, 곡 하나가 그 서버의 재생을 통째로 붙들 수 있었다. 바로 위
         * `probe_track` 에는 2초 상한을 달아 뒀으면서 정작 제일 오래 걸리는 자리가 비어
         * 있었다. 여기서 끊으면 실패로 처리돼 **다음 곡으로 넘어간다** — 침묵보다 낫다. */
        let (file_path, from_cache) = match tokio::time::timeout(
            DOWNLOAD_BUDGET,
            app.cache.prepare(
                &item.track,
                &ytdlp,
                global.cache_limit_gb,
                global.sponsorblock_remove,
            ),
        )
        .await
        {
            Ok(result) => result?,
            Err(_) => {
                return Err(format!(
                    "'{}' 를 {}초 안에 받지 못했어요. 다음 곡으로 넘어갈게요.",
                    item.track.display_title(),
                    DOWNLOAD_BUDGET.as_secs()
                ));
            }
        };
        if !from_cache {
            app.log.info(
                "Download",
                &format!(
                    "Downloaded {} for guild {guild_id}.",
                    item.track.cache_key()
                ),
            );
        }
        /* 길이를 몰랐던 곡이면 여기서 채운다. 캐시가 파일에서 읽어 적어 뒀다
         * (`cache::probe_duration`). 상태에 한 번 써 넣으면 화면으로 나가는 모든 자리가
         * 알아서 맞는다 — 총 시간이 `0:00` 으로 나오던 것도, 웹 재생기가 길이를 모른다고
         * 곡을 건너뛰던 것도 같이 풀린다. */
        if needs_duration {
            if let Some(found) = app
                .cache
                .get(&item.track.cache_key())
                .and_then(|entry| entry.duration)
            {
                app.player
                    .fill_missing_duration(guild_id, &item.track.cache_key(), found)
                    .await;
            }
        }

        // 2) 음성 채널 합류. **봇이 이미 어떤 채널에 연결돼 있으면 절대 다른 채널로 옮기지 않는다.**
        //    songbird 의 라이브 연결(current_channel)이 권위 소스이고, 저장된 voice_channel_id 가
        //    stale 하더라도(명령자의 이전 방 등) 그걸 따라 봇이 자리를 옮겨선 안 된다(사용자 요구,
        //    2026-06-12). 미연결일 때만 저장된 채널로 최초 합류한다.
        let gid = songbird::id::GuildId(std::num::NonZeroU64::new(guild_id).ok_or("bad guild id")?);
        let existing = manager.get(gid);
        let already_connected = match &existing {
            Some(call) => call.lock().await.current_channel().is_some(),
            None => false,
        };
        let call = if already_connected {
            existing.expect("already_connected => Some")
        } else {
            let cid = songbird::id::ChannelId(
                std::num::NonZeroU64::new(channel_id).ok_or("bad channel id")?,
            );
            let live = app.player.get_state(guild_id).await;
            if live.current_item.is_none_or(|now| now.id != item.id) || live.voice_channel_id.is_none() {
                return Ok(None);
            }
            crate::web::voice_listen::prepare_call(app, guild_id).await;
            let c = manager
                .join(gid, cid)
                .await
                .map_err(|e| format!("voice join failed: {e}"))?;
            app.log.info(
                "Voice",
                &format!("Connected to voice channel {channel_id} in guild {guild_id}."),
            );
            c
        };

        Ok(Some(Source::Call { call, file_path }))
    }

    /// 준비한 곡의 소리를 낸다. 부르는 쪽이 [`Turn`] 을 쥐고 있다.
    async fn open(
        &self,
        app: &Arc<App>,
        source: &Source,
        call: Option<&mut songbird::Call>,
        state: &GuildPlayerState,
        item: &QueueItem,
    ) -> Result<(TrackHandle, Arc<SongMeter>), String> {
        let guild_id = state.guild_id;
        let file_path = match source {
            Source::Call { file_path, .. } => file_path,
            #[cfg(test)]
            Source::Fake(fake) => return Ok((fake.open(item), Arc::default())),
        };
        let call_guard = call.ok_or("음성 연결이 없음")?;
        let global = app.db.load_global_settings();
        // 3) ffmpeg 파이프 (검증된 인자 + 토글).
        let eff = app.player.effective_settings(guild_id);
        let offset = Duration::from_secs_f64(item.start_offset.as_secs_f64());
        let child = spawn_ffmpeg(
            &app.config.ffmpeg_path,
            file_path,
            offset,
            eff.normalize_enabled,
            global.tweak_ffmpeg_fast_start,
            global.tweak_ffmpeg_direct_output,
        )?;
        let meter = Arc::new(SongMeter::default());
        let container = Metered {
            inner: songbird::input::ChildContainer::new(vec![child]),
            meter: meter.clone(),
        };
        let adapter = RawAdapter::new(ReadOnlySource::new(container), 48000, 2);
        let stream = AudioStream {
            input: Box::new(adapter) as Box<dyn songbird::input::core::io::MediaSource>,
        };
        let input = Input::Live(LiveInput::Raw(stream), None);

        app.log.info(
            "Playback",
            &format!(
                "Streaming starting for guild {guild_id}: file={} paused={} normalize={} volume={}% | tweaks: fastStart={} directOut={} (engine=songbird, bitrate={}k)",
                std::path::Path::new(file_path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                state.is_paused,
                eff.normalize_enabled,
                state.effective_volume,
                if global.tweak_ffmpeg_fast_start { "ON" } else { "off" },
                if global.tweak_ffmpeg_direct_output { "ON" } else { "off" },
                global.voice_bitrate_kbps,
            ),
        );

        // 4) 재생 시작 (play_only: 이전 트랙 자동 중지) + 볼륨/일시정지 반영.
        let handle = {
            /* **128 이 천장인 것은 우연이 아니다.**
             *
             * 캐시 파일은 이미 `--audio-quality 128K` 로 재인코딩된 128k opus 다
             * (`media/ytdlp.rs`). 그 위로 올려 봐야 복원할 정보가 없다 — 입력이
             * 이미 128k 를 두 번 통과한 물건이라 더 높은 비트레이트는 잡음까지
             * 더 정밀하게 옮길 뿐이다.
             *
             * 반대로 96 은 **songbird 자체 기본값(128k, `constants.rs`)보다 낮다.**
             * 즉 우리가 아무것도 안 했을 때보다 한 단계 더 깎고 있었다. 그걸 안 깎는
             * 것이 이 값의 전부이고, 체감이 크게 달라지기를 기대할 것은 아니다.
             *
             * `Bitrate::Auto` 는 이 구성에서 약 99k 라 지금과 사실상 같고 라이브러리가
             * 권하지 않는다. `Max` 는 약 570k 로 대역폭만 다섯 배가 된다. 둘 다 아니다. */
            call_guard.set_bitrate(songbird::driver::Bitrate::Bits(
                (global.voice_bitrate_kbps.clamp(32, 128) * 1000) as i32,
            ));
            if self.is_speaking(guild_id) {
                // 말하는 중이면 말소리까지 끊지 않게 앞 노래만 멈추고 새 노래를 얹는다.
                if let Some(previous) = self.sessions.lock().await.get(&guild_id) {
                    let _ = previous.handle.stop();
                }
                call_guard.play_input(input)
            } else {
                call_guard.play_only_input(input)
            }
        };
        Ok((handle, meter))
    }

    /// 일시정지가 아닌데 10초간 position 이 안 움직이면 죽은 것으로 보고 그 위치에서 이어재생.
    fn spawn_stall_watchdog(self: &Arc<Self>, app: Arc<App>, guild_id: u64, item_id: String, generation: u64) {
        let coordinator = self.clone();
        tokio::spawn(async move {
            let mut last_pos = Duration::ZERO;
            let mut stalled_for = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let handle = {
                    let sessions = coordinator.sessions.lock().await;
                    match sessions.get(&guild_id) {
                        // 세대 번호로 식별 — seek/replay 로 같은 곡을 다시 시작한 경우
                        // 옛 워치독이 새 세션을 감시하는 중복을 막는다.
                        Some(s) if s.generation == generation => s.handle.clone(),
                        _ => return, // 다른 곡/새 세션으로 넘어감 — 워치독 종료.
                    }
                };
                // 락을 놓고 묻는다. 여기서 락을 쥔 채 기다리면 재생 전체가 멈춘다.
                let info = match probe_track(&handle).await {
                    TrackProbe::Alive(info) => info,
                    TrackProbe::Gone => return, // 트랙 종료됨.
                    // 잠깐 늦은 것뿐이다. 끝내지 않고 다음 바퀴에 다시 묻는다 —
                    // 여기서 return 하면 재연결 한 번에 워치독이 사라진다.
                    TrackProbe::Slow => continue,
                };
                use songbird::tracks::PlayMode;
                match info.playing {
                    PlayMode::Pause => {
                        stalled_for = 0;
                        continue;
                    }
                    PlayMode::Play => {}
                    _ => return, // End/Stop — 정상 경로가 처리.
                }
                if info.position == last_pos {
                    stalled_for += 2;
                    if stalled_for >= 10 {
                        let resume_at = {
                            let sessions = coordinator.sessions.lock().await;
                            sessions
                                .get(&guild_id)
                                .map(|s| s.start_offset + info.position)
                                .unwrap_or(info.position)
                        };
                        app.log.warn(
                            "Playback",
                            &format!("Audio pipeline stalled for {stalled_for}s (guild {guild_id}) — forcing reconnect + resume at {resume_at:?}."),
                        );
                        coordinator
                            .schedule_resume(&app, guild_id, &item_id, generation, resume_at, true)
                            .await;
                        return;
                    }
                } else {
                    last_pos = info.position;
                    stalled_for = 0;
                }
            }
        });
    }

    /// 지금 도는 소리(물리든 가상이든)가 이 세대인가.
    async fn is_generation(&self, guild_id: u64, generation: u64) -> bool {
        self.sessions.lock().await.get(&guild_id).is_some_and(|s| s.generation == generation)
            || self.virtual_sessions.lock().await.get(&guild_id).is_some_and(|v| v.generation == generation)
    }

    /// 이 곡의 소리가 나고 있으면(멈춰 있는 것도) 그 세대. 드라이버에 묻느라 기다릴 수 있어 차례 밖에서 부른다.
    async fn is_playing(&self, app: &Arc<App>, guild_id: u64, item_id: &str) -> Option<u64> {
        use songbird::tracks::PlayMode;
        // 핸들만 꺼내고 **락을 놓은 뒤에** 묻는다. 예전에는 락을 쥔 채 기다렸고,
        // 답이 안 오는 순간 이 길드의 재생이 통째로 멈췄다 (`probe_track` 주석).
        let (handle, generation) = {
            let sessions = self.sessions.lock().await;
            sessions
                .get(&guild_id)
                .filter(|s| s.item_id == item_id)
                .map(|s| (s.handle.clone(), s.generation))?
        };
        match probe_track(&handle).await {
            TrackProbe::Alive(info) if matches!(info.playing, PlayMode::Play | PlayMode::Pause) => {
                return Some(generation);
            }
            // 답이 늦으면 다시 튼다 — 모르는 채로 손 놓고 있는 것보다 낫다.
            TrackProbe::Slow => return None,
            _ => {}
        }
        // 막 끝난 곡이면 「끝났다」 신호가 아직 오는 중이다. 여기서 곧바로 다시 틀면 끝난 곡이 처음부터 또 나온다.
        // 신호가 와서 넘어갈 틈을 주고, 그래도 그대로면 신호 없이 죽은 것으로 본다.
        let started = std::time::Instant::now();
        while started.elapsed() < END_GRACE
            && self.is_generation(guild_id, generation).await
            && app.player.get_state(guild_id).await.current_item.is_some_and(|now| now.id == item_id)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        None
    }

    /// 나오는 소리(`generation`)의 볼륨·일시정지를 저장된 상태에 맞춘다. 읽고 맞추는 사이 바뀌었으면 다시 맞춘다 —
    /// 방금 누른 것을 옛 값으로 덮지 않게.
    async fn settle(&self, app: &Arc<App>, guild_id: u64, generation: u64) {
        let mut state = app.player.get_state(guild_id).await;
        while self.is_generation(guild_id, generation).await {
            self.apply_volume(guild_id, state.effective_volume).await;
            self.apply_pause(guild_id, state.is_paused).await;
            let now = app.player.get_state(guild_id).await;
            if (now.effective_volume, now.is_paused) == (state.effective_volume, state.is_paused) {
                return;
            }
            state = now;
        }
    }

    /// 곡이 저절로 끝났다 — 다음 곡으로 넘긴다.
    ///
    /// 끝났다는 신호는 늦게 올 수 있다. 그사이 누가 그 소리를 끊었으면(넘기기·「바로」·위치 옮기기) 그쪽이 다음
    /// 소리를 맡았으므로 손대지 않는다. 신호를 거는 것과 세션을 올리는 것이 한 차례라([`Self::play_track`]) 저절로
    /// 끝난 곡이 자기 세션을 못 찾는 일은 없다 — 그래서 넘어가지 않고 멈추지도 않는다(2026-06-21 회귀).
    async fn song_ended(self: &Arc<Self>, app: &Arc<App>, guild_id: u64, item_id: &str, generation: u64) {
        {
            let turn = self.turn(guild_id).await;
            if !self.is_generation(guild_id, generation).await {
                return;
            }
            // 지금 곡이 이미 다른 곡이면 넘기지 않고, 아래에서 그 곡을 틀기만 한다.
            let (_, advanced) = app.player.advance_item(guild_id, item_id).await;
            self.cancel_current(&turn).await;
            let how = if advanced { "advanced" } else { "already moved on" };
            app.log.info("Playback", &format!("Completed track for guild {guild_id} ({how})."));
        }
        // autoplay 이어가기 (큐 소진 시 preview/추천 사용).
        crate::player::side_effects::ensure_autoplay(
            app.clone(),
            self.clone(),
            guild_id,
            true,
        )
        .await;
        if app.player.get_state(guild_id).await.current_item.is_some() {
            self.sync_guild(app, guild_id).await;
        }
    }

    /// 순단/스톨 후 같은 곡을 마지막 위치부터 다시 시작 (최대 연속 3회). 그 소리(`generation`)가 이미 끊겼거나
    /// 2초 기다리는 사이 바뀌면 아무것도 하지 않는다 — 새 곡이 옛 위치에서 시작하거나 끊기지 않게.
    pub async fn schedule_resume(
        self: &Arc<Self>,
        app: &Arc<App>,
        guild_id: u64,
        item_id: &str,
        generation: u64,
        resume_at: Duration,
        force_reconnect: bool,
    ) {
        let retry = {
            let _turn = self.turn(guild_id).await;
            let retry = {
                let mut sessions = self.sessions.lock().await;
                let Some(s) = sessions.get_mut(&guild_id).filter(|s| s.generation == generation) else {
                    return;
                };
                s.retry_count += 1;
                s.retry_count
            };
            // 기다리는 사이 다른 요청이 먼저 다시 틀어도 이 자리부터 잇게, 위치를 먼저 적는다.
            if retry <= 3 {
                app.player.set_start_offset_of(guild_id, item_id, CsTimeSpan(resume_at)).await;
            }
            retry
        };
        if retry > 3 {
            app.log.error(
                "Playback",
                &format!("Voice resume retries exhausted for guild {guild_id} (3/3). /재생 또는 /다시재생 으로 재시작하세요."),
            );
            // 서버 로그(KST)는 사용자가 못 보므로 채널에도 안내한다.
            crate::player::side_effects::announce_text(
                app,
                guild_id,
                "⚠️ 음성 재연결을 3번 시도했지만 안 됐어요. `/다시재생` 또는 `/재생` 으로 다시 시작해 주세요.",
            )
            .await;
            return;
        }
        app.log.warn(
            "Playback",
            &format!(
                "Auto-resuming guild {guild_id} at {}s in 2s (retry {retry}/3).",
                resume_at.as_secs()
            ),
        );
        let app = app.clone();
        let coordinator = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            {
                let turn = coordinator.turn(guild_id).await;
                if !coordinator.is_generation(guild_id, generation).await {
                    return;
                }
                coordinator.cancel_current(&turn).await;
            }
            if force_reconnect || retry >= 2 {
                coordinator.disconnect(&app, guild_id).await;
            }
            coordinator.sync_guild(&app, guild_id).await;
        });
    }

    /// 곡이 성공적으로 일정 시간 재생되면 재시도 카운터 리셋.
    pub async fn reset_retry(&self, guild_id: u64) {
        let mut sessions = self.sessions.lock().await;
        if let Some(s) = sessions.get_mut(&guild_id) {
            s.retry_count = 0;
        }
    }
}

// ───────── ffmpeg ─────────

fn spawn_ffmpeg(
    ffmpeg: &str,
    file: &str,
    offset: Duration,
    normalize: bool,
    fast_start: bool,
    direct_output: bool,
) -> Result<std::process::Child, String> {
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    if fast_start {
        args.extend([
            "-probesize".into(),
            "32k".into(),
            "-analyzeduration".into(),
            "0".into(),
            "-fflags".into(),
            "+nobuffer".into(),
        ]);
    }
    if offset > Duration::ZERO {
        args.push("-ss".into());
        args.push(format!("{}", offset.as_secs_f64()));
    }
    args.push("-i".into());
    args.push(file.to_string());
    if normalize {
        args.push("-af".into());
        args.push("dynaudnorm=f=200:g=15".into());
    }
    // songbird RawAdapter/RawReader 는 f32 인터리브 PCM 전용 (s16le 는 C# Discord.Net 시절 포맷).
    args.extend([
        "-ac".into(),
        "2".into(),
        "-f".into(),
        "f32le".into(),
        "-ar".into(),
        "48000".into(),
    ]);
    if direct_output {
        args.extend([
            "-avioflags".into(),
            "direct".into(),
            "-flush_packets".into(),
            "1".into(),
        ]);
    }
    args.push("pipe:1".into());

    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.spawn().map_err(|e| format!("ffmpeg 을(를) 실행하지 못했어요: {e}"))
}

// ───────── 이벤트 핸들러 ─────────

struct TrackEndHandler {
    app: Arc<App>,
    coordinator: Arc<Coordinator>,
    guild_id: u64,
    item_id: String,
    generation: u64,
}

#[serenity::async_trait]
impl VoiceEventHandler for TrackEndHandler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        use songbird::tracks::PlayMode;
        let EventContext::Track(list) = ctx else {
            return None;
        };
        // 곡이 "실제로 끝났을 때(End)"만 다음 곡으로 넘긴다. 곡 길이를 다 재생한 자연 종료는
        // PlayMode::End 이고, seek/replay/skip/정지/교체로 인한 수동 중단은 PlayMode::Stop,
        // 디코드/네트워크 실패는 PlayMode::Errored(이어재생 핸들러가 담당)다.
        //   - Stop 을 무시 → seek/replay 시 멈춘 옛 핸들의 stale End 가 곡을 한 칸 더 넘기던 버그 방지.
        //   - End 가 늦게 와서 이미 다른 곡이 됐는지는 `song_ended` 가 차례를 쥐고 본다.
        if !list.iter().any(|(s, _)| matches!(s.playing, PlayMode::End)) {
            return None;
        }
        // 다음 곡을 받는 동안 이 서버의 다른 음성 신호(말소리 끝 등)를 막지 않게 따로 돌린다.
        let (app, coordinator, guild_id) = (self.app.clone(), self.coordinator.clone(), self.guild_id);
        let (item_id, generation) = (self.item_id.clone(), self.generation);
        tokio::spawn(async move {
            coordinator.song_ended(&app, guild_id, &item_id, generation).await;
        });
        None
    }
}

struct TrackErrorHandler {
    app: Arc<App>,
    coordinator: Arc<Coordinator>,
    guild_id: u64,
    item_id: String,
    generation: u64,
    start_offset: Duration,
}

#[serenity::async_trait]
impl VoiceEventHandler for TrackErrorHandler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        use songbird::tracks::PlayMode;
        let (position, detail) = match ctx {
            EventContext::Track(list) => {
                let pos = list
                    .first()
                    .map(|(s, _)| s.position)
                    .unwrap_or(Duration::ZERO);
                let detail = list
                    .iter()
                    .find_map(|(s, _)| match &s.playing {
                        PlayMode::Errored(e) => Some(format!("{e:?}")),
                        _ => None,
                    })
                    .unwrap_or_else(|| "unknown".into());
                (pos, detail)
            }
            _ => (Duration::ZERO, "unknown".into()),
        };
        self.app.log.warn(
            "Playback",
            &format!(
                "Track errored mid-play for guild {} — scheduling resume. cause={detail}",
                self.guild_id
            ),
        );
        self.coordinator
            .schedule_resume(
                &self.app,
                self.guild_id,
                &self.item_id,
                self.generation,
                self.start_offset + position,
                false,
            )
            .await;
        None
    }
}

#[cfg(test)]
mod lock_discipline_tests {
    //! **세션 락을 쥔 채로 드라이버에 물으면 안 된다.**
    //!
    //! 2026-08-20 22:53 에 그 하나로 재생이 이틀 넘게 멈췄다. `sessions` 락 안에서
    //! `get_info()` 를 기다렸는데 드라이버가 재연결 중이라 답이 안 왔고, 그러면
    //!   - 이후 모든 `sync_guild` 가 그 락에서 막혀 곡을 담아도 재생이 시작되지 않고,
    //!   - 종료 정리도 같은 락을 기다리다 제한 시간을 넘겨 재생 위치를 못 저장한다.
    //!
    //! **에러가 한 줄도 안 남는다.** 그래서 사람 눈으로는 다시 놓치기 쉽고,
    //! 실행으로도 못 잡는다(교착은 재현 조건이 타이밍이다). 소스를 직접 읽는 이유다.

    /// 락 가드가 살아 있는 동안 `get_info()` 를 기다리는 자리를 찾는다.
    ///
    /// 완벽한 파서가 아니다 — 중괄호 깊이만 센다. 그래도 이 파일에서 실제로 난 사고를
    /// 잡기에는 충분하고, 새 코드가 같은 모양을 만들면 걸린다.
    #[test]
    fn no_driver_call_while_holding_the_session_lock() {
        const SOURCE: &str = include_str!("coordinator.rs");
        let lines: Vec<&str> = SOURCE.lines().collect();
        let mut bad = Vec::new();

        for (index, line) in lines.iter().enumerate() {
            if !line.contains("sessions.lock().await") {
                continue;
            }
            // 그 줄에서 바로 값을 꺼내 쓰는 형태(`...lock().await.keys()`)는 가드가 안 남는다.
            if line.trim_end().ends_with(';') && !line.contains("let ") {
                continue;
            }
            let mut depth = 0i32;
            for (offset, probe) in lines.iter().enumerate().skip(index) {
                if offset > index {
                    // 가드를 명시적으로 놓았으면 거기서 끝.
                    if probe.contains("drop(sessions)") || probe.contains("drop(virtuals)") {
                        break;
                    }
                    if probe.contains(".get_info()") {
                        bad.push(format!("{}행: {}", offset + 1, probe.trim()));
                        break;
                    }
                }
                depth += probe.matches('{').count() as i32;
                depth -= probe.matches('}').count() as i32;
                /* 가드를 만든 블록이 닫혔다.
                 *
                 * `< 0` 이지 `<= 0` 이 아니다. 락을 잡는 줄에서 깊이는 **이미 0**이다
                 * (가드를 감싼 중괄호는 그 앞에서 열렸다). `<= 0` 으로 두면 바로 다음 줄에서
                 * 멈춰 아무것도 못 본다 — 실제로 그렇게 썼다가 반증 검사에서 걸렸다. */
                if offset > index && depth < 0 {
                    break;
                }
            }
        }

        assert!(
            bad.is_empty(),
            "세션 락을 쥔 채 드라이버에 묻고 있다 — 답이 늦으면 이 길드의 재생이 통째로 멈춘다.\n\
             핸들을 복제해 락을 놓은 뒤 `probe_track` 으로 물어라.\n  {}",
            bad.join("\n  ")
        );
    }
}

#[cfg(test)]
pub(crate) mod speech_tests {
    use super::*;
    use songbird::packet::Packet;

    /// 100% 볼륨 노래의 RMS — 실제로 나가던 곡(`dynaudnorm` 뒤)을 잰 값(2026-12-26).
    const SONG_DB: f32 = -9.4;
    /// 음성 비서 supertonic 목소리가 만들어 준 크기를 잰 값(같은 날). edge-tts 는 -15 쯤.
    const QUIET_VOICE_DB: f32 = -23.0;
    /// 말하는 동안 말소리가 노래보다 이만큼은 커야 알아듣는다.
    const CLEAR_DB: f32 = 6.0;

    /// 디스코드로 나갈 소리를 그대로 뽑는다 — songbird 의 진짜 믹서에 트랙을 얹고, 만들어진 음성 패킷을 풀어
    /// Opus 를 디코드한다. 보내기만 하지 않는다(소켓에 아무것도 안 쓴다).
    fn final_mix(tracks: Vec<(Vec<u8>, f32)>, frames: usize) -> Vec<f32> {
        use songbird::driver::bench_internals::{mixer::Mixer, track_context};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (mut mixer, _listeners) = Mixer::mock(runtime.handle().clone(), true);
        for (pcm, gain) in tracks {
            mixer.add_track(track_context(speech_track(pcm, gain)).1).ok().unwrap();
        }
        let cipher = mixer.conn_active.as_ref().unwrap().cipher.clone();
        let mut decoder = opus2::Decoder::new(48_000, opus2::Channels::Stereo).unwrap();
        let mut packet = [0u8; 1460];
        // 첫 번은 트랙을 읽을 준비만 시킨다.
        let _ = mixer.mix_and_build_packet(&mut packet);
        std::thread::sleep(Duration::from_millis(300));
        let mut out = Vec::new();
        for _ in 0..frames {
            packet.fill(0);
            let size = mixer.mix_and_build_packet(&mut packet).ok().unwrap();
            assert!(size > 32, "보낼 패킷이 없음");
            let mut rtp = songbird::packet::rtp::MutableRtpPacket::new(&mut packet).unwrap();
            // AES-GCM 은 같은 열쇠 흐름을 한 번 더 겹치면 풀린다. 뒤의 20바이트는 꼬리표와 번호.
            cipher.encrypt_pkt_in_place(&mut rtp, size - 12).ok().unwrap();
            let mut frame = [0f32; 1920];
            let got = decoder.decode_float(&rtp.payload()[..size - 32], &mut frame, false).unwrap();
            assert_eq!(got, 960);
            out.extend_from_slice(&frame);
        }
        out
    }

    fn bytes(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn rms_db(samples: &[f32]) -> f32 {
        to_db((samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt())
    }

    fn at_level(mono: Vec<f32>, db: f32) -> Vec<f32> {
        let gain = 10f32.powf((db - rms_db(&mono)) / 20.0);
        mono.iter().flat_map(|x| [x * gain, x * gain]).collect()
    }

    /// 화음에 박자를 준 노래 비슷한 소리(스테레오).
    fn song(seconds: usize) -> Vec<f32> {
        let mono = (0..48_000 * seconds).map(|i| {
            let t = i as f32 / 48_000.0;
            let beat = 0.7 + 0.3 * (t * 2.0 * 6.283).sin();
            [98.0, 247.0, 392.0, 523.0, 880.0, 1760.0, 3520.0]
                .iter()
                .map(|f| (t * f * 6.283).sin() * beat / (f / 98.0f32).sqrt())
                .sum()
        });
        at_level(mono.collect(), SONG_DB)
    }

    /// 음절마다 커졌다 작아지는 목소리 비슷한 소리(스테레오).
    fn voice(seconds: usize, db: f32) -> Vec<f32> {
        let mono = (0..48_000 * seconds).map(|i| {
            let t = i as f32 / 48_000.0;
            let syllable = 0.6 + 0.4 * (t * 4.0 * 6.283).sin();
            (1..16).map(|n| (t * 210.0 * n as f32 * 6.283).sin() * syllable / n as f32).sum()
        });
        at_level(mono.collect(), db)
    }

    /// 최종 믹스에서 (말소리가 노래보다 몇 dB 큰가, 말소리 크기 dBFS). 같은 노래만 나간 것과 견줘 말소리 몫을 뗀다.
    fn heard(song: &[f32], voice: Vec<u8>, voice_gain: f32, song_gain: f32) -> (f32, f32, Vec<f32>) {
        let frames = (voice.len() / 8 / 960).min(song.len() / 1920) - 5;
        let alone = final_mix(vec![(bytes(song), song_gain)], frames);
        let mixed = final_mix(vec![(bytes(song), song_gain), (voice, voice_gain)], frames);
        let power = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
        let (song, both) = (power(&alone), power(&mixed));
        let speech = (both - song).max(1e-12);
        (10.0 * (speech / song).log10(), 10.0 * speech.log10(), mixed)
    }

    /// 2026-12-26 새벽 「Spoke」라고 남았는데 안 들린 대답 — 작게 만들어진 말소리가 낮춘 노래보다도 작았다.
    #[test]
    fn replies_are_clearly_louder_than_the_song_in_the_final_mix() {
        let song = song(3);
        let quiet = bytes(&voice(3, QUIET_VOICE_DB));
        let (before, _, _) = heard(&song, quiet.clone(), 1.0, 0.25);
        assert!(before < CLEAR_DB, "예전 방식은 묻힌다: {before:.1} dB");

        for made in [QUIET_VOICE_DB, -15.0, -6.0] {
            for volume in [200, 100, 60, 20] {
                let (leveled, _, _) = level_speech(&bytes(&voice(3, made))).unwrap();
                let (margin, level, _) =
                    heard(&song, leveled, speech_gain(volume), song_gain(volume, Some(talk(volume, made, &song))));
                assert!(margin >= CLEAR_DB, "볼륨 {volume}%, 만든 크기 {made}: {margin:.1} dB");
                let song_before = SONG_DB + to_db(song_gain(volume.min(100), None));
                assert!(level > song_before - 8.0, "평소 노래보다 너무 작다: {level:.1} / {song_before:.1}");
            }
        }
    }

    #[test]
    fn speech_is_measured_and_leveled() {
        // 앞뒤 무음은 크기에 넣지 않는다.
        let mut padded = vec![0.0; 96_000];
        padded.extend(voice(1, QUIET_VOICE_DB));
        padded.extend(vec![0.0; 96_000]);
        let (out, made, level) = level_speech(&bytes(&padded)).unwrap();
        assert!((made - QUIET_VOICE_DB).abs() < 1.0, "{made}");
        assert!((level - SPEECH_LEVEL_DB).abs() < 1.5, "{level}");
        assert_eq!(out.len(), padded.len() * 4);
        let peak = out.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap()).abs()).fold(0.0, f32::max);
        assert!(peak <= 1.0);
        assert!(level_speech(&bytes(&[0.0; 9_600])).is_none(), "무음은 말한 것으로 치지 않는다");
        assert!(level_speech(&[]).is_none());
    }

    /// 실제 곡·실제 말소리로 최종 믹스를 파일(f32le 48k 스테레오)로 뽑는다.
    /// `MIX_SONG`(파일) `MIX_AT`(초) `MIX_SPEECH`(WAV) `MIX_OUT`(폴더)를 주고 `--ignored` 로.
    #[test]
    #[ignore = "실제 파일이 필요하다"]
    fn final_mix_of_real_files() {
        use std::io::Read;
        let var = |name: &str| std::env::var(name).unwrap();
        let read = |file: &str, normalize: bool| {
            let mut child = spawn_ffmpeg("ffmpeg", file, Duration::ZERO, normalize, false, false).unwrap();
            let mut pcm = Vec::new();
            child.stdout.take().unwrap().read_to_end(&mut pcm).unwrap();
            let _ = child.wait();
            pcm.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect::<Vec<f32>>()
        };
        let at = (var("MIX_AT").parse::<f32>().unwrap() * 48_000.0) as usize * 2;
        let song = read(&var("MIX_SONG"), true)[at..].to_vec();
        // ffmpeg 의 모노→스테레오는 3 dB 줄인다 — 봇(`to_stereo_f32`)은 그대로 두 쪽에 넣으므로 되돌린다.
        let speech: Vec<f32> = read(&var("MIX_SPEECH"), false).iter().map(|x| x * std::f32::consts::SQRT_2).collect();
        let raw = bytes(&speech);
        let (leveled, made, sent) = level_speech(&raw).unwrap();
        let now = Talk { id: 0, speech_db: sent, song_db: metered(&song).level() };
        for (name, voice, duck) in [("before", raw, 0.25), ("after", leveled, song_gain(100, Some(now)))] {
            let (margin, level, mixed) = heard(&song, voice, 1.0, duck);
            println!("{name}: 말소리가 노래보다 {margin:+.1} dB, 말소리 {level:.1} dBFS (만든 {made:.1}, 맞춘 {sent:.1})");
            std::fs::write(std::path::Path::new(&var("MIX_OUT")).join(format!("{name}.f32")), bytes(&mixed)).unwrap();
        }
    }

    fn metered(song: &[f32]) -> SongMeter {
        let meter = SongMeter::default();
        // 읽기는 표본 가운데서도 끊긴다.
        bytes(song).chunks(3_841).for_each(|part| meter.feed(part));
        meter
    }

    /// 만든 크기가 `made` 인 말을 이 노래 위에서 할 때.
    fn talk(volume: i32, made: f32, song: &[f32]) -> Talk {
        let (_, _, level) = level_speech(&bytes(&voice(3, made))).unwrap();
        Talk { id: 0, speech_db: level + to_db(speech_gain(volume)), song_db: metered(song).level() }
    }

    /// 아주 큰 노래나 아주 작게 만들어진 말이어도 말소리가 6 dB 넘게 크고, 소리가 찢어지지 않는다.
    #[test]
    fn loud_songs_are_lowered_further() {
        let loud: Vec<f32> = song(3).iter().map(|x| (x * 4.0).clamp(-1.0, 1.0)).collect();
        assert!(rms_db(&loud) > -4.0, "{}", rms_db(&loud));
        for (what, song, made) in [("큰 노래", &loud, QUIET_VOICE_DB), ("작은 말", &song(3), -42.0), ("둘 다", &loud, -42.0)] {
            let (leveled, _, _) = level_speech(&bytes(&voice(3, made))).unwrap();
            let gain = song_gain(100, Some(talk(100, made, song)));
            let (margin, _, mixed) = heard(song, leveled.clone(), 1.0, gain);
            assert!(margin >= CLEAR_DB, "{what}: {margin:.1} dB");
            let peak = |x: &[f32]| x.iter().fold(0.0f32, |most, x| most.max(x.abs()));
            let speech: Vec<f32> = leveled.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
            assert!(peak(&speech) + peak(song) * gain <= 1.0, "{what}: 더하면 1을 넘는다");
            assert!(peak(&mixed) <= 1.05, "{what}: {}", peak(&mixed));
        }
    }

    #[test]
    fn the_meter_hears_the_loudest_recent_part() {
        assert!(SongMeter::default().level().is_none());
        let quiet = at_level(song(1).chunks(2).map(|x| x[0]).collect(), -30.0);
        let loud = at_level(song(1).chunks(2).map(|x| x[0]).collect(), -10.0);
        let meter = metered(&[quiet.clone(), loud, quiet.clone()].concat());
        assert!((meter.level().unwrap() + 10.0).abs() < 2.0, "{:?}", meter.level());
        (0..3).for_each(|_| meter.feed(&bytes(&quiet)));
        assert!((meter.level().unwrap() + 30.0).abs() < 2.0, "지난 큰 소리는 잊는다: {:?}", meter.level());
        // 재면서 소리를 바꾸지 않는다.
        let mut out = Vec::new();
        let source = bytes(&quiet);
        std::io::Read::read_to_end(&mut Metered { inner: source.as_slice(), meter: Arc::default() }, &mut out).unwrap();
        assert_eq!(out, source);
    }

    #[test]
    fn songs_duck_only_while_speaking() {
        let quiet = Some(Talk { id: 0, speech_db: SPEECH_LEVEL_DB, song_db: Some(-20.0) });
        assert_eq!(song_gain(100, None), 1.0);
        assert_eq!(song_gain(100, quiet), DUCK);
        assert_eq!(song_gain(40, quiet), 0.4 * DUCK);
        assert_eq!(song_gain(200, quiet), DUCK);
        assert_eq!(song_gain(100, quiet.map(|talk| Talk { song_db: None, ..talk })), DUCK);
        assert_eq!(song_gain(500, None), 2.0);
        assert_eq!((speech_gain(10), speech_gain(60), speech_gain(200)), (0.35, 0.6, 1.0));
        assert!(SPEECH_CEILING + DUCK <= 1.0);
    }

    /// 진짜 앱·코디네이터와, 진짜 songbird 믹서에서 도는 노래 하나.
    pub(crate) struct Stage {
        app: Arc<App>,
        song: TrackHandle,
        meter: Arc<SongMeter>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        root: std::path::PathBuf,
    }

    const GUILD: u64 = 7;

    impl Stage {
        async fn new() -> Self {
            let root = std::env::temp_dir().join(format!("mc-speak-{}-{}", std::process::id(), crate::models::uuid_like()));
            std::fs::create_dir_all(&root).unwrap();
            let app = App::new(crate::config::Config {
                token: String::new(),
                register_guild_id: None,
                bot_owner_user_id: 0,
                data_root: root.clone(),
                tools_root: root.join("tools"),
                yt_dlp_path: "yt-dlp".into(),
                ffmpeg_path: "ffmpeg".into(),
                config_dir: root.clone(),
                portable_root: root.clone(),
                profile_about: Default::default(),
            });
            Self::on(app, root, GUILD, "song").await
        }

        /// 이 앱에서 `item_id` 곡이 나오고 있게 한다.
        pub(crate) async fn on(app: Arc<App>, root: std::path::PathBuf, guild_id: u64, item_id: &str) -> Self {
            use songbird::driver::bench_internals::{mixer::Mixer, track_context};
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (handle, context) = track_context(speech_track(bytes(&song(30)), 1.0));
            let (runtime, ended) = (tokio::runtime::Handle::current(), stop.clone());
            std::thread::spawn(move || {
                let (mut mixer, listeners) = Mixer::mock(runtime, true);
                mixer.add_track(context).ok().unwrap();
                let (mut scheduler, _kept) =
                    songbird::driver::MockScheduler::from_mixers(None, vec![(mixer, listeners)]);
                while !ended.load(Ordering::Relaxed) {
                    scheduler.core.run_once();
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            let meter = Arc::new(SongMeter::default());
            app.coordinator.sessions.lock().await.insert(
                guild_id,
                Session {
                    handle: handle.clone(),
                    item_id: item_id.into(),
                    generation: 0,
                    start_offset: Duration::ZERO,
                    retry_count: 0,
                    started_utc: chrono::Utc::now(),
                    meter: meter.clone(),
                    volume: 100,
                },
            );
            app.player.set_volume(guild_id, 60).await;
            app.coordinator.apply_volume(guild_id, 60).await;
            Self { app, song: handle, meter, stop, root }
        }

        /// 처음의 그 노래가 끊기지 않고 이어지고 있나.
        pub(crate) async fn uninterrupted(&self, guild_id: u64) -> bool {
            self.is_alive().await && self.app.coordinator.sessions.lock().await.get(&guild_id).is_some_and(|s| s.handle.uuid() == self.song.uuid())
        }

        async fn is_alive(&self) -> bool {
            self.song.get_info().await.is_ok_and(|info| !info.playing.is_done())
        }

        /// 믹서가 지금 노래에 쓰는 소리 크기가 `want` 를 만족할 때까지(3초) 기다린다.
        async fn until(&self, what: &str, want: impl Fn(f32) -> bool) -> f32 {
            let started = std::time::Instant::now();
            loop {
                let now = self.song.get_info().await.unwrap().volume;
                if want(now) {
                    return now;
                }
                assert!(started.elapsed() < Duration::from_secs(3), "{what}: 노래 소리가 {now}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        fn speak(&self, length: Duration, dies: bool) -> tokio::task::JoinHandle<Result<(Duration, i32, Talk), String>> {
            let app = self.app.clone();
            tokio::spawn(async move {
                let speech = move |_| async move {
                    tokio::time::sleep(length).await;
                    assert!(!dies, "말하다 죽음(시험)");
                    length
                };
                app.coordinator.while_speaking(&app, GUILD, SPEECH_LEVEL_DB, speech).await
            })
        }
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// 말하는 동안 노래를 낮추고, 노래가 커지면 더 낮추고, 끝나면 원래 볼륨으로 돌아온다. 말하는 중 바꾼 볼륨도 지킨다.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_song_follows_the_speech_and_comes_back() {
        let stage = Stage::new().await;
        let same = |want: f32| move |now: f32| (now - want).abs() < 0.001;
        stage.until("시작", same(0.6)).await;
        let speaking = stage.speak(Duration::from_millis(1_500), false);
        stage.until("말하기 시작", same(0.6 * DUCK)).await;
        let loud: Vec<f32> = song(1).iter().map(|x| (x * 4.0).clamp(-1.0, 1.0)).collect();
        stage.meter.feed(&bytes(&loud));
        let low = stage.until("노래가 커짐", |now| now < 0.6 * DUCK - 0.005).await;
        stage.app.player.set_volume(GUILD, 80).await;
        stage.app.coordinator.apply_volume(GUILD, 80).await;
        let (played, _, talk) = speaking.await.unwrap().unwrap();
        assert_eq!(played, Duration::from_millis(1_500));
        let song = talk.song_db.unwrap() + to_db(low);
        assert!(talk.speech_db - song >= CLEAR_DB, "말 {} 노래 {song}", talk.speech_db);
        stage.until("말이 끝남", same(0.8)).await;
    }

    /// 말하는 작업을 취소하거나 말하다 죽어도 노래가 낮은 채로 남지 않는다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_reply_gives_the_volume_back() {
        let stage = Stage::new().await;
        let same = |want: f32| move |now: f32| (now - want).abs() < 0.001;
        for dies in [false, true] {
            stage.until("시작", same(0.6)).await;
            let speaking = stage.speak(Duration::from_millis(500), dies);
            stage.until("말하기 시작", same(0.6 * DUCK)).await;
            if dies {
                assert_eq!(speaking.await.unwrap().unwrap().0, Duration::ZERO);
            } else {
                speaking.abort();
                assert!(speaking.await.unwrap_err().is_cancelled());
            }
            stage.until("취소", same(0.6)).await;
            assert!(!stage.app.coordinator.is_speaking(GUILD));
        }
    }
}

#[cfg(test)]
#[path = "playback_tests.rs"]
pub(crate) mod playback_tests;
