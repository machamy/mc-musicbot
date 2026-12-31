//! 음악봇이 **직접** 음성 채널을 듣고 「헤이 음악봇 ○○ 틀어줘」를 처리한다.
//!
//! 음성 비서 없이도 된다. 받아쓰기는 같은 PC 의 사이드카(`stt`, 기본 `127.0.0.1:8695`)를 찾아 쓰고,
//! 호출어·의도는 음성 비서와 같은 규칙(`intent`)으로 판정한 뒤, 곡 담기는 음성 비서 경유와
//! **같은 함수**(`voice_api::handle_request`)를 지난다 — 권한·속도 제한·대기열 한도가 한 곳에만 있다.
//!
//! ## 언제 듣나
//!
//! 전부 맞아야 듣는다([`compute_live`]).
//! 1. 봇 주인이 전역 「음악봇이 직접 듣기 허용」을 켰다(`GlobalSettings::voice_listen_allowed`).
//! 2. 이 서버 콘솔에서 「헤이 음악봇」을 켰고 「음악봇이 직접 듣기」가 켜져 있다(`VoiceListenSettings`).
//! 3. 봇이 음성 채널에 있고, **그 연결이 듣기용으로 열렸다**(입장 전에 Decode 로 준비). 켜기 전에
//!    이미 들어가 있던 연결은 다음 입장부터 듣는다 — 재생을 끊지 않으려고 강제로 다시 붙지 않는다.
//! 4. 같은 채널에 음성 비서 봇이 없다. 있으면 **양보한다**(받아쓰기를 두 번 하지 않고, 같은 곡을
//!    두 번 담지 않게). 음성 비서는 `/internal/voice/config` 를 부를 때 자기 봇 ID 를 알려 준다.
//! 5. 받아쓰기 서버가 응답한다.
//!
//! ## 보조 PC 부담을 줄이는 순서
//!
//! 틱(20ms)에서 **봇·권한 없는 사람의 소리는 바로 버린다**(ACL 은 `remote::voice_acl` 그대로) →
//! 길이·음량 VAD(`segmenter`) → 사람당 분당 12회·서버당 대기 2개·4초 지난 발화 버리기 →
//! 받아쓰기는 한 번에 하나. 받아쓴 글·녹음은 저장하지 않는다(로그에는 길이·시간·결과 종류만).

mod control;
mod debug_log;
pub mod history;
pub mod intent;
pub mod mention;
pub(crate) mod naming;
mod picking;
pub mod picks;
pub mod segmenter;
mod speak;
pub mod stt;
pub mod switches;

use super::WebState;
use super::voice_api::{AppVoiceHost, Origin, PlayRequest, VoiceError, VoiceHost, VoicePolicy};
use segmenter::{SegmentConfig, Segmenter, Utterance};
use serde_json::{Value, json};
use songbird::events::{CoreEvent, Event, EventContext, EventHandler as VoiceEventHandler};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use stt::Health;
use tokio::sync::{Notify, mpsc};

/// 음성 비서가 설정을 다시 읽는 간격(초). 응답에 실어 보낸다.
pub const ASSISTANT_POLL_SECONDS: u64 = 30;
/// 이만큼 소식이 없으면 그 비서 봇은 꺼진 것으로 본다(양보 해제).
const ASSISTANT_TTL: Duration = Duration::from_secs(ASSISTANT_POLL_SECONDS * 5);
/// 비서가 「지금 듣는 채널」을 알려 줬을 때 그 말을 믿는 시간 — 폴링 두 번 + 여유. 비서가 듣기를
/// 멈추면(주인 부재 등) 다음 폴링에서 빠지고, 비서가 죽으면 이 시간 뒤 음악봇이 다시 듣는다.
const LISTENING_TTL: Duration = Duration::from_secs(ASSISTANT_POLL_SECONDS * 2 + 15);
const REFRESH_EVERY: Duration = Duration::from_secs(2);
const HEALTH_EVERY: Duration = Duration::from_secs(30);
/// 콘솔이 열려 있을 때 이보다 오래된 상태면 다시 본다.
const HEALTH_STALE_FOR_CONSOLE: Duration = Duration::from_secs(10);
/// 권한 판정 캐시. 콘솔에서 저장하면 즉시 지운다.
const ALLOW_TTL: Duration = Duration::from_secs(30);
/// 말이 끝나고 이보다 오래 줄 서 있던 발화는 버린다(늦은 명령은 헷갈린다).
const STALE_AFTER: Duration = Duration::from_secs(4);
const PER_GUILD_PENDING: usize = 2;
/// 한 서버에서 동시에 찾는 곡 수. 곡 찾기는 25초까지 걸릴 수 있어 받아쓰기 줄 밖에서 따로 돈다.
const PER_GUILD_FINDING: usize = 3;
/// 한 서버에서 동시에 「부른 말인지」 묻는 수. 넘치는 말은 묻지 않고 안 부른 것으로 본다.
const PER_GUILD_JUDGING: usize = 2;
/// 「찾고 있어요」를 보내는 데 쓰는 시간 상한.
const FINDING_NOTICE_LIMIT: Duration = Duration::from_secs(3);
/// 곡 찾기가 이보다 길어지면 채팅에 「찾고 있어요」를 한 번 남긴다.
const FINDING_NOTICE_AFTER: Duration = Duration::from_secs(5);
/// 스피커 소리가 마이크로 새는 사람 등 — 한 사람이 받아쓰기를 독차지하지 않게.
const PER_USER_PER_MINUTE: usize = 12;
const NOTICE_COOLDOWN: Duration = Duration::from_secs(30);
const QUEUE_CAPACITY: usize = 16;
/// 곡명 다시 받아쓰기를 기다리는 시간 — 음성 비서 `[music] retitle_timeout_ms` 기본과 같다.
const RETITLE_TIMEOUT: Duration = Duration::from_secs(6);
/// 음성 넘기기 사이 최소 간격 — 여러 사람이 동시에 「넘겨」라고 해도 한 곡만.
const SKIP_COOLDOWN: Duration = Duration::from_secs(4);

// ───────────────────────── 음성 비서 기억 ─────────────────────────

/// 비서 봇 하나에 대해 마지막으로 들은 것.
#[derive(Debug, Clone)]
struct AssistantSeen {
    at: Instant,
    /// 비서가 알려 준 「지금 듣는 (서버, 채널)」. `None` 은 이 칸을 모르는 예전 비서.
    listening: Option<Vec<(u64, u64)>>,
}

fn assistants() -> &'static Mutex<HashMap<u64, AssistantSeen>> {
    static SEEN: OnceLock<Mutex<HashMap<u64, AssistantSeen>>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 음성 비서가 설정을 읽어 갔다 — 그 봇 계정과 지금 듣는 채널을 기억한다(양보 판정용).
pub fn note_assistant(bot_user_id: u64, listening: Option<&[(u64, u64)]>) {
    let mut seen = assistants().lock().unwrap();
    seen.retain(|_, entry| entry.at.elapsed() < ASSISTANT_TTL);
    seen.insert(
        bot_user_id,
        AssistantSeen {
            at: Instant::now(),
            listening: listening.map(<[_]>::to_vec),
        },
    );
}

fn live_assistants() -> Vec<(u64, AssistantSeen)> {
    let seen = assistants().lock().unwrap();
    seen.iter()
        .filter(|(_, entry)| entry.at.elapsed() < ASSISTANT_TTL)
        .map(|(id, entry)| (*id, entry.clone()))
        .collect()
}

/// 이 비서가 그 채널을 맡고 있다고 볼 수 있나. 듣는 채널을 알려 주는 비서는 **그 말만** 믿는다
/// (채널에 앉아만 있고 주인 부재로 듣기를 멈춘 비서에게 무기한 양보하지 않게).
fn assistant_covers(
    entry: &AssistantSeen,
    guild_id: u64,
    channel_id: u64,
    present_in_channel: bool,
) -> bool {
    match &entry.listening {
        Some(list) => {
            entry.at.elapsed() < LISTENING_TTL && list.contains(&(guild_id, channel_id))
        }
        None => present_in_channel,
    }
}

// ───────────────────────── 상태 판정 ─────────────────────────

/// 지금 이 서버에서 듣고 있나 — 콘솔 표시와 틱 거르기가 같은 값을 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Live {
    /// 이 서버에서 「헤이 음악봇」이 꺼졌거나 직접 듣기를 껐다.
    Off,
    /// 봇 주인이 직접 듣기를 허용하지 않았다.
    GlobalOff,
    /// 봇이 음성 채널에 없다(들어오면 듣는다).
    NotConnected,
    /// 지금 연결은 켜기 전에 열렸다. 다음 입장부터 듣는다.
    NextJoin,
    /// 같은 채널에 음성 비서가 있어 양보 중.
    Yielding,
    /// 받아쓰기 서버를 쓸 수 없다.
    SttDown,
    Listening,
}

impl Live {
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::GlobalOff => "global_off",
            Self::NotConnected => "not_connected",
            Self::NextJoin => "next_join",
            Self::Yielding => "yielding",
            Self::SttDown => "stt_down",
            Self::Listening => "listening",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LiveInputs {
    /// 서버 설정: 켜짐 + 직접 듣기.
    pub guild_direct: bool,
    pub global_allowed: bool,
    pub bot_in_voice: bool,
    /// 지금 연결이 듣기용(Decode)으로 열렸나.
    pub connection_ready: bool,
    pub assistant_in_channel: bool,
    pub stt_usable: bool,
}

pub fn compute_live(inputs: LiveInputs) -> Live {
    if !inputs.guild_direct {
        Live::Off
    } else if !inputs.global_allowed {
        Live::GlobalOff
    } else if !inputs.bot_in_voice {
        Live::NotConnected
    } else if !inputs.connection_ready {
        Live::NextJoin
    } else if inputs.assistant_in_channel {
        Live::Yielding
    } else if !inputs.stt_usable {
        Live::SttDown
    } else {
        Live::Listening
    }
}

// ───────────────────────── 세션 ─────────────────────────

#[derive(Debug, Default, Clone, Copy)]
struct Counters {
    utterances: u64,
    dropped_short: u64,
    dropped_quiet: u64,
    dropped_busy: u64,
    dropped_stale: u64,
    /// 끄기·권한 철회·퇴장·채널 이동으로 버린 발화.
    dropped_cancelled: u64,
    transcribed: u64,
    woke: u64,
    near_miss: u64,
    queued: u64,
}

struct Inner {
    ssrc_user: HashMap<u32, u64>,
    segmenter: Segmenter,
    /// 사용자 → (허용, 판정 시각). 봇·권한 없는 사람은 false.
    allowed: HashMap<u64, (bool, Instant)>,
    fetching: HashSet<u64>,
    wake_words: Vec<String>,
    user_hits: HashMap<u64, VecDeque<Instant>>,
    notices: HashMap<u64, Instant>,
    /// 받아쓰기 디버그 기록(서버 설정, 기본 꺼짐) — [`debug_log`].
    debug: bool,
    counters: Counters,
}

/// 한 음성 연결 동안의 상태. 입장할 때마다 새로 만든다.
struct Session {
    guild_id: u64,
    epoch: u64,
    /// 끄기·권한 변경·채널 이동·연결 끊김마다 올린다. 이전 세대의 대기 발화·권한 조회 결과는 버린다.
    generation: AtomicU64,
    active: AtomicBool,
    /// 「듣고 있어요」를 알린 채널(0 = 아직). 채널을 옮기면 새 채널에 다시 알린다.
    announced_channel: AtomicU64,
    pending: AtomicUsize,
    /// 지금 듣는 채널(0 = 모름).
    channel: AtomicU64,
    live: Mutex<Live>,
    inner: Mutex<Inner>,
}

impl Session {
    /// 지금까지 모은 소리·줄 선 발화·권한 판정을 무효로 한다.
    fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        inner.allowed.clear();
        inner.fetching.clear();
        inner.segmenter.clear();
    }

    fn new(guild_id: u64, epoch: u64) -> Self {
        Self {
            guild_id,
            epoch,
            generation: AtomicU64::new(0),
            active: AtomicBool::new(false),
            announced_channel: AtomicU64::new(0),
            pending: AtomicUsize::new(0),
            channel: AtomicU64::new(0),
            live: Mutex::new(Live::NotConnected),
            inner: Mutex::new(Inner {
                ssrc_user: HashMap::new(),
                segmenter: Segmenter::new(SegmentConfig::default()),
                allowed: HashMap::new(),
                fetching: HashSet::new(),
                wake_words: Vec::new(),
                user_hits: HashMap::new(),
                notices: HashMap::new(),
                debug: false,
                counters: Counters::default(),
            }),
        }
    }
}

struct Job {
    guild_id: u64,
    epoch: u64,
    generation: u64,
    user_id: u64,
    channel_id: u64,
    pcm: Vec<i16>,
    ended: Instant,
}

// ───────────────────────── 허브 ─────────────────────────

/// 서버마다 정해진 수의 자리 — 곡 찾기([`PER_GUILD_FINDING`])와 부른 말 묻기([`PER_GUILD_JUDGING`])가 따로 쓴다.
/// 다시 입장해 세션이 바뀌어도 앞서 하던 것까지 센다.
struct Seats {
    per_guild: usize,
    taken: Mutex<HashMap<u64, Arc<tokio::sync::Semaphore>>>,
}

impl Seats {
    fn new(per_guild: usize) -> Self {
        Self { per_guild, taken: Mutex::default() }
    }

    /// 자리 하나. 꽉 찼으면 `None`. 돌려준 것을 버리면(끝나거나 죽어도) 자리가 빈다.
    fn seat(&self, guild_id: u64) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.taken
            .lock()
            .unwrap()
            .entry(guild_id)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(self.per_guild)))
            .clone()
            .try_acquire_owned()
            .ok()
    }
}

/// 애매한 말을 물을 자리 하나 — 자리와 하루 몫이 모두 남았을 때만. 자리가 없으면 하루 몫도 쓰지 않는다.
fn judging_seat(
    judging: &Seats,
    infer: &crate::song_infer::SongInfer,
    guild_id: u64,
    day: i64,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    let seat = judging.seat(guild_id)?;
    infer.take_budget(crate::song_infer::Work::Calling, guild_id, day).then_some(seat)
}

pub struct Hub {
    state: Arc<WebState>,
    http: reqwest::Client,
    stt_base: String,
    health: Mutex<(Health, Option<Instant>)>,
    sessions: Mutex<HashMap<u64, Arc<Session>>>,
    /// 이벤트를 붙인 Call — 같은 Call 에 두 번 붙이지 않는다.
    registered: Mutex<HashMap<u64, Weak<tokio::sync::Mutex<songbird::Call>>>>,
    next_epoch: AtomicU64,
    jobs: mpsc::Sender<Job>,
    finding: Seats,
    judging: Seats,
    /// 확인을 기다리는 추천 목록과 방금 담은 묶음.
    desk: picks::Desk,
    /// 서버마다 마지막 넘기기(음성·멘션) — 두 사람이 같이 말해도 한 곡만 넘긴다.
    skips: Mutex<HashMap<u64, Instant>>,
    /// (서버, 사람)마다 최근 1분 멘션.
    mentions: Mutex<HashMap<(u64, u64), VecDeque<Instant>>>,
    speaker: speak::Speaker,
    wake_up: Notify,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

/// 웹이 뜰 때 한 번. 직접 듣기를 아무 서버도 안 켜면 받아쓰기 서버도 두드리지 않는다.
pub fn spawn(state: Arc<WebState>) {
    let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
    let hub = Arc::new(Hub::new(state, tx));
    if HUB.set(hub.clone()).is_err() {
        return;
    }
    hub.state.app.log.info(
        "VoiceListen",
        &format!("음악봇 직접 듣기 준비 (받아쓰기 서버: {})", hub.stt_base),
    );
    tokio::spawn(worker(hub.clone(), rx));
    tokio::spawn(refresher(hub));
}

/// 콘솔에서 이 서버 설정·권한을 저장했다 — 모으던 소리·줄 선 발화·권한 캐시를 버리고 다시 판정한다.
pub fn invalidate(guild_id: u64) {
    let Some(hub) = HUB.get() else { return };
    if let Some(session) = hub.session(guild_id) {
        session.cancel();
    }
    hub.wake_up.notify_one();
}

/// 봇 주인이 전역 설정(직접 듣기 허용·음성 곡 담기 전역 기본값)을 바꿨다 — 모든 서버에 [`invalidate`].
pub fn invalidate_all() {
    let Some(hub) = HUB.get() else { return };
    let sessions: Vec<Arc<Session>> = hub.sessions.lock().unwrap().values().cloned().collect();
    for session in sessions {
        session.cancel();
    }
    hub.wake_up.notify_one();
}

/// **입장 직전에** 부른다(세 입장 경로 모두). 듣기를 켠 서버면 이 연결을 16 kHz mono 로 열고
/// 수신 이벤트를 붙인다. 아니면 Pass(복호화도 안 함)로 연다.
pub async fn prepare_call(app: &Arc<crate::app::App>, guild_id: u64) {
    let _ = app;
    if let Some(hub) = HUB.get() {
        hub.prepare(guild_id).await;
    }
}

/// 콘솔 카드에 보여 줄 지금 상태.
pub async fn status_json(
    state: &Arc<WebState>,
    guild_id: u64,
    settings: &crate::remote::RemoteGuildSettings,
) -> Value {
    let global_allowed = state.app.db.load_global_settings().voice_listen_allowed;
    let listen = settings.voice_listen.as_ref();
    let guild_direct = crate::remote::voice_acl::direct_enabled(listen, true);
    let (health, live, channel) = match HUB.get() {
        Some(hub) => {
            if guild_direct || listen.is_some_and(|listen| listen.enabled) {
                hub.ensure_health(HEALTH_STALE_FOR_CONSOLE).await;
            }
            let health = hub.health.lock().unwrap().0.clone();
            let (live, channel) = hub.live_for(guild_id, settings, global_allowed, &health);
            (health, live, channel)
        }
        None => (Health::Unknown, Live::Off, None),
    };
    let detail = match &health {
        Health::Down(reason) => Some(reason.clone()),
        Health::Cooling { seconds } => {
            Some(format!("GPU 받아쓰기가 오류 뒤 {seconds}초 쉬는 중이에요."))
        }
        Health::Ready {
            standby: true,
            engine,
            ..
        } => Some(format!(
            "주 받아쓰기 엔진이 쉬는 중이라 예비({})로 받아써요. 저절로 돌아와요.",
            stt::engine_label(engine)
        )),
        Health::Ready { warm: false, .. } => {
            Some("모델을 아직 올리지 않았어요(첫 요청이 몇 초 늦어요).".into())
        }
        _ => None,
    };
    let assistant_seen = !live_assistants().is_empty();
    json!({
        "globalAllowed": global_allowed,
        "configured": listen.is_some(),
        "defaultWake": intent::DEFAULT_WAKE,
        // 호출어 판정을 옮겨 온 음성 비서 커밋 — 두 봇의 판정이 같은 판인지 볼 때.
        "intentSource": intent::UPSTREAM_COMMIT,
        "maxWakeWords": intent::MAX_WAKE_WORDS,
        "maxWakeChars": intent::MAX_WAKE_CHARS,
        "stt": {
            "state": health.code(),
            "url": HUB.get().map(|hub| hub.stt_base.clone()).unwrap_or_else(stt::base_url),
            "detail": detail,
            "engine": match &health {
                Health::Ready { engine, .. } => Some(stt::engine_label(engine)),
                _ => None,
            },
        },
        "live": live.code(),
        "channelId": channel.map(|id| id.to_string()),
        "channelName": channel.and_then(|_| super::remote::bot_voice_status_of(&state.app, guild_id).channel_name),
        "assistantConnected": assistant_seen,
    })
}

impl Hub {
    fn new(state: Arc<WebState>, jobs: mpsc::Sender<Job>) -> Self {
        Self {
            state,
            http: reqwest::Client::new(),
            stt_base: stt::base_url(),
            health: Mutex::new((Health::Unknown, None)),
            sessions: Mutex::new(HashMap::new()),
            registered: Mutex::new(HashMap::new()),
            next_epoch: AtomicU64::new(1),
            jobs,
            finding: Seats::new(PER_GUILD_FINDING),
            judging: Seats::new(PER_GUILD_JUDGING),
            desk: picks::Desk::default(),
            skips: Mutex::default(),
            mentions: Mutex::default(),
            speaker: speak::Speaker::default(),
            wake_up: Notify::new(),
        }
    }

    fn session(&self, guild_id: u64) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(&guild_id).cloned()
    }

    /// 받아쓰기 디버그 기록을 켠 서버면 한 줄 남긴다(최근 50건·24시간, 기본 꺼짐).
    fn debug_record(&self, guild_id: u64, entry: serde_json::Value) {
        let on = self
            .session(guild_id)
            .is_some_and(|session| session.inner.lock().unwrap().debug);
        if on {
            debug_log::append(&self.state.app.config.data_root, guild_id, entry);
        }
    }

    async fn prepare(self: &Arc<Self>, guild_id: u64) {
        use songbird::driver::{Channels, DecodeConfig, DecodeMode, SampleRate};
        let app = &self.state.app;
        let settings = app.remote.load_guild_settings(guild_id);
        let global = app.db.load_global_settings().voice_listen_allowed;
        let want = crate::remote::voice_acl::direct_enabled(settings.voice_listen.as_ref(), global);
        let (Some(manager), Some(gid)) = (app.songbird.get(), std::num::NonZeroU64::new(guild_id))
        else {
            return;
        };
        let call = manager.get_or_insert(songbird::id::GuildId(gid));
        {
            let mut guard = call.lock().await;
            let driver: &mut songbird::Driver = &mut guard;
            let mode = if want {
                DecodeMode::Decode(DecodeConfig::new(Channels::Mono, SampleRate::Hz16000))
            } else {
                DecodeMode::Pass
            };
            let config = driver.config().clone().decode_mode(mode);
            driver.set_config(config);
            if want {
                let mut registered = self.registered.lock().unwrap();
                let same = registered
                    .get(&guild_id)
                    .and_then(Weak::upgrade)
                    .is_some_and(|existing| Arc::ptr_eq(&existing, &call));
                if !same {
                    let receiver = Receiver {
                        hub: Arc::downgrade(self),
                        guild_id,
                    };
                    for event in [
                        CoreEvent::SpeakingStateUpdate,
                        CoreEvent::VoiceTick,
                        CoreEvent::ClientDisconnect,
                        CoreEvent::DriverDisconnect,
                    ] {
                        driver.add_global_event(event.into(), receiver.clone());
                    }
                    registered.insert(guild_id, Arc::downgrade(&call));
                }
            }
        }
        let mut sessions = self.sessions.lock().unwrap();
        if want {
            let epoch = self.next_epoch.fetch_add(1, Ordering::Relaxed);
            sessions.insert(guild_id, Arc::new(Session::new(guild_id, epoch)));
        } else {
            sessions.remove(&guild_id);
        }
        drop(sessions);
        self.wake_up.notify_one();
    }

    /// 받아쓰기 서버 상태가 `max_age` 보다 오래됐으면 다시 본다.
    async fn ensure_health(&self, max_age: Duration) {
        let stale = self
            .health
            .lock()
            .unwrap()
            .1
            .is_none_or(|at| at.elapsed() >= max_age);
        if stale {
            let health = stt::probe(&self.http, &self.stt_base).await;
            *self.health.lock().unwrap() = (health, Some(Instant::now()));
        }
    }

    /// (상태, 듣는 채널). 디스코드 캐시와 설정만 본다 — 틱과 콘솔이 같은 답을 내게.
    fn live_for(
        &self,
        guild_id: u64,
        settings: &crate::remote::RemoteGuildSettings,
        global_allowed: bool,
        health: &Health,
    ) -> (Live, Option<u64>) {
        let app = &self.state.app;
        let listen = settings.voice_listen.as_ref();
        let bot_channel = super::remote::bot_voice_status_of(app, guild_id).channel_id;
        let session = self.session(guild_id);
        let inputs = LiveInputs {
            guild_direct: crate::remote::voice_acl::direct_enabled(listen, true),
            global_allowed,
            bot_in_voice: bot_channel.is_some(),
            connection_ready: session.is_some(),
            assistant_in_channel: bot_channel
                .is_some_and(|channel| assistant_in_channel(app, guild_id, channel)),
            stt_usable: health.usable(),
        };
        (compute_live(inputs), bot_channel)
    }

    /// 2초마다 — 세션마다 듣기 여부·호출어를 다시 맞추고, 처음 듣기 시작하면 채널에 알린다.
    async fn refresh(self: &Arc<Self>) {
        let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        if sessions.is_empty() {
            return;
        }
        self.ensure_health(HEALTH_EVERY).await;
        let health = self.health.lock().unwrap().0.clone();
        let global = self
            .state
            .app
            .db
            .load_global_settings()
            .voice_listen_allowed;
        for session in sessions {
            let settings = self.state.app.remote.load_guild_settings(session.guild_id);
            let (live, channel) = self.live_for(session.guild_id, &settings, global, &health);
            let listening = live == Live::Listening;
            let previous_channel = session
                .channel
                .swap(channel.unwrap_or(0), Ordering::Relaxed);
            let was = session.active.swap(listening, Ordering::Relaxed);
            *session.live.lock().unwrap() = live;
            // 듣기를 멈췄거나 채널이 바뀌면 모으던 소리·줄 선 발화·권한 판정을 모두 버린다.
            if (was && !listening) || previous_channel != channel.unwrap_or(0) {
                session.cancel();
            }
            if !listening {
                session.announced_channel.store(0, Ordering::Relaxed);
            }
            let words = intent::effective_wake(
                &settings
                    .voice_listen
                    .as_ref()
                    .map(|listen| listen.wake_words.clone())
                    .unwrap_or_default(),
            );
            let debug = settings
                .voice_listen
                .as_ref()
                .is_some_and(|listen| listen.debug_transcripts);
            {
                let mut inner = session.inner.lock().unwrap();
                if inner.wake_words != words {
                    inner.wake_words = words.clone();
                }
                if inner.debug != debug {
                    inner.debug = debug;
                    if !debug {
                        debug_log::clear(&self.state.app.config.data_root, session.guild_id);
                    }
                }
                inner.allowed.retain(|_, (_, at)| at.elapsed() < ALLOW_TTL);
            }
            if listening && !was {
                self.state.app.log.info(
                    "VoiceListen",
                    &format!(
                        "Listening for wake word in guild {} (channel {:?}).",
                        session.guild_id, channel
                    ),
                );
            }
            // 듣기 시작했거나 다른 채널로 옮겼으면 **그 채널에** 알린다.
            if listening
                && let Some(channel) = channel
                && session.announced_channel.swap(channel, Ordering::Relaxed) != channel
            {
                let wake = words
                    .first()
                    .cloned()
                    .unwrap_or_else(|| intent::DEFAULT_WAKE.into());
                let app = self.state.app.clone();
                let guild_id = session.guild_id;
                tokio::spawn(async move {
                    notice_here(
                        &app,
                        guild_id,
                        channel,
                        &format!(
                            "🎙 이 음성 채널에서 「헤이 {wake}」를 듣고 있어요. 허용된 사람의 말만 이 PC 에서 받아쓰고, \
                             녹음과 받아쓴 글은 저장하지 않아요. 예: 「헤이 {wake} 아이유 밤편지 틀어줘」 · \
                             끄기: /보이스 · 권한: 서버 관리 콘솔 → 권한 → 🎙 음성으로 곡 담기"
                        ),
                    )
                    .await;
                });
            }
        }
    }

    /// 틱 하나. **여기서는 DB·HTTP 를 안 한다** — 메모리 판정·버퍼·`try_send` 만.
    fn on_tick(
        self: &Arc<Self>,
        session: &Arc<Session>,
        tick: &songbird::events::context_data::VoiceTick,
    ) {
        if !session.active.load(Ordering::Relaxed) {
            return;
        }
        let now = Instant::now();
        let mut fetch: Vec<u64> = Vec::new();
        let mut finished: Vec<Utterance> = Vec::new();
        {
            let mut inner = session.inner.lock().unwrap();
            let mut speaking: Vec<(u32, u64, &[i16])> = Vec::new();
            for (ssrc, data) in &tick.speaking {
                let Some(&user) = inner.ssrc_user.get(ssrc) else {
                    continue;
                };
                match inner.allowed.get(&user) {
                    Some((true, at)) if at.elapsed() < ALLOW_TTL => {}
                    // 권한 없는 사람·봇: 버퍼에도 안 넣는다.
                    Some((false, at)) if at.elapsed() < ALLOW_TTL => continue,
                    _ => {
                        fetch.push(user);
                        continue;
                    }
                }
                let Some(pcm) = data.decoded_voice.as_ref() else {
                    continue;
                };
                speaking.push((*ssrc, user, pcm.as_slice()));
            }
            let (done, dropped) = inner.segmenter.tick(speaking);
            for reason in dropped {
                match reason {
                    segmenter::Dropped::Short => inner.counters.dropped_short += 1,
                    segmenter::Dropped::Quiet => inner.counters.dropped_quiet += 1,
                }
            }
            for utterance in done {
                inner.counters.utterances += 1;
                let hits = inner.user_hits.entry(utterance.user_id).or_default();
                while hits
                    .front()
                    .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60))
                {
                    hits.pop_front();
                }
                if hits.len() >= PER_USER_PER_MINUTE {
                    inner.counters.dropped_busy += 1;
                    continue;
                }
                hits.push_back(now);
                finished.push(utterance);
            }
            fetch.retain(|user| inner.fetching.insert(*user));
        }
        let generation = session.generation.load(Ordering::SeqCst);
        for user in fetch {
            let hub = self.clone();
            let session = session.clone();
            tokio::spawn(async move {
                let allowed = hub.compute_allowed(session.guild_id, user);
                let mut inner = session.inner.lock().unwrap();
                // 조회하는 사이 설정·권한이 바뀌었으면 옛 판정을 캐시에 되살리지 않는다.
                if session.generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                inner.fetching.remove(&user);
                inner.allowed.insert(user, (allowed, Instant::now()));
            });
        }
        let channel = session.channel.load(Ordering::Relaxed);
        for utterance in finished {
            if channel == 0 || session.pending.load(Ordering::Relaxed) >= PER_GUILD_PENDING {
                session.inner.lock().unwrap().counters.dropped_busy += 1;
                continue;
            }
            let ended =
                now - Duration::from_millis(u64::from(utterance.trailing_silence_ticks) * 20);
            session.pending.fetch_add(1, Ordering::Relaxed);
            let job = Job {
                guild_id: session.guild_id,
                epoch: session.epoch,
                generation,
                user_id: utterance.user_id,
                channel_id: channel,
                pcm: utterance.pcm,
                ended,
            };
            if self.jobs.try_send(job).is_err() {
                session.pending.fetch_sub(1, Ordering::Relaxed);
                session.inner.lock().unwrap().counters.dropped_busy += 1;
            }
        }
    }

    /// 이 사람의 소리를 받아쓸 수 있나 — 봇이 아니고 「음성으로 곡 담기」 권한이 있어야 한다.
    fn compute_allowed(&self, guild_id: u64, user_id: u64) -> bool {
        let state = &self.state;
        if is_bot(&state.app, guild_id, user_id) {
            return false;
        }
        let legacy = super::voice_api::legacy_users_in(
            &super::voice_api::legacy_allow_path(&state.app.config.data_root),
            guild_id,
        );
        let host = AppVoiceHost { state: state.clone(), mention: false };
        // 승인·정지·곡 담기 권한도 받아쓰기 **전에** 본다 — 어차피 못 담을 사람의 소리로 GPU 를 쓰지 않게.
        host.direct_enabled(guild_id)
            && host.voice_allowed(guild_id, user_id, &legacy).is_ok()
            && host.check_access(guild_id, user_id).is_ok()
    }

    /// 이 발화를 **지금** 처리해도 되나 — 받아쓰기 직전과 곡 담기 직전에 본다(캐시 아님).
    /// 듣기 중, 같은 세대, 같은 채널, 요청자가 아직 그 채널에 있고 권한이 있어야 한다.
    /// 멘션은 듣기와 상관없다 — 요청자가 그 음성 채널에 그대로 있나만 본다(권한은 부르기 전과 담기 직전에 따로 본다).
    fn still_valid(&self, session: &Session, job: &JobMeta) -> bool {
        if job.chat.is_some() {
            return job.channel_id == 0
                || user_voice_channel(&self.state.app, job.guild_id, job.user_id) == Some(job.channel_id);
        }
        session.active.load(Ordering::SeqCst)
            && session.generation.load(Ordering::SeqCst) == job.generation
            && session.channel.load(Ordering::SeqCst) == job.channel_id
            && user_voice_channel(&self.state.app, job.guild_id, job.user_id)
                == Some(job.channel_id)
            && self.compute_allowed(job.guild_id, job.user_id)
    }

    async fn handle_job(self: &Arc<Self>, job: Job) {
        let Some(session) = self.session(job.guild_id).filter(|s| s.epoch == job.epoch) else {
            return;
        };
        if job.ended.elapsed() > STALE_AFTER {
            session.inner.lock().unwrap().counters.dropped_stale += 1;
            return;
        }
        let meta = job_meta(&job);
        // 줄 서 있는 사이 끄기·권한 철회·퇴장·채널 이동이 있었으면 받아쓰기로 보내지 않는다.
        if !self.still_valid(&session, &meta) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            return;
        }
        let audio_ms = job.pcm.len() as u64 / segmenter::SAMPLES_PER_MS;
        let started = Instant::now();
        let result = stt::transcribe(&self.http, &self.stt_base, &job.pcm).await;
        // 소리는 곡명 다시 받아쓰기(곡 담기 판정 때만)까지 들고 있다가 이 함수가 끝나면 버린다.
        let pcm = job.pcm;
        let result = match result {
            Ok(result) => result,
            Err(reason) => {
                self.state.app.log.warn(
                    "VoiceListen",
                    &format!("Transcription failed ({reason}) in guild {}.", job.guild_id),
                );
                // 다음 새로 고침 때 서버 상태를 다시 본다.
                self.health.lock().unwrap().1 = None;
                return;
            }
        };
        session.inner.lock().unwrap().counters.transcribed += 1;
        let words = session.inner.lock().unwrap().wake_words.clone();
        // 봇이 방금 한 말이 누군가의 스피커에서 마이크로 되돌아온 것 — 명령으로 보지 않고 기록(디버그 포함)에도 남기지 않는다.
        if self.speaker.is_echo(job.guild_id, &result.text) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            return;
        }
        // 음성 비서와 같은 판정(헤이 + 호출어 → 비슷한 호출어 → 헤이 빠진 맨 앞 호출어는 곡 담기만).
        let decision = intent::decide(&result.text, &words);
        self.debug_record(
            job.guild_id,
            serde_json::json!({
                "id": meta.id,
                "kind": "stt",
                "user": job.user_id.to_string(),
                "audioMs": audio_ms,
                "sttMs": result.ms,
                "engine": result.engine(),
                "text": result.text,
                "filtered": result.filtered,
                "note": decision.note,
                "intent": decision.intent.as_ref().map(|kind| format!("{kind:?}")),
                "span": decision.span,
            }),
        );
        if result.filtered || result.text.trim().is_empty() {
            return;
        }
        // 보여 준 추천 목록이 있으면 「1번 3번만」, 「취소」가 그 대답인지부터 본다.
        let key = (job.guild_id, job.user_id);
        let picked_again = matches!(decision.intent, Some(intent::Intent::Pick(_)));
        let reply = decision
            .rest
            .as_deref()
            .filter(|_| decision.ask.is_none())
            .and_then(picking::answer)
            // 「음악봇 좋아」는 친구에게 한 말일 수 있다 — 또렷이 부르지 않았으면 담으라는 말이나 번호까지 있어야 대답이다.
            .filter(|answer| {
                intent::clear_call(&result.text, &words).is_some()
                    || picking::firm(decision.rest.as_deref().unwrap_or_default(), answer)
            })
            .filter(|answer| self.desk.waiting(key) || (!picked_again && self.desk.too_late(key, answer)));
        // 규칙이 뜻을 못 찾은 말 — 또렷이 부르고 바로 곡 이름만 말한 것일 수 있다. 곡 이름인지는 AI 가 가리므로 AI 를 켠 서버만.
        let named = (reply.is_none() && decision.intent.is_none())
            .then(|| intent::clear_call(&result.text, &words))
            .flatten()
            .and_then(|rest| naming::read(&rest, false))
            .filter(|_| {
                self.state.app.song_infer.is_enabled()
                    && self.state.app.remote.load_guild_settings(job.guild_id).voice_smart_search
            });
        let bare = named.is_some();
        let (kind, span) = match named {
            Some(naming::Named::Song(title)) => {
                let span = intent::title_span(&result.text, &title);
                (Some(intent::Intent::Play(title)), span)
            }
            Some(naming::Named::Several(pick)) => (Some(intent::Intent::Pick(pick)), None),
            None if reply.is_some() => (None, None),
            None => (decision.intent, decision.span),
        };
        if kind.is_none() && reply.is_none() {
            // 음악봇 근처 말인데 안 걸렸다 — 몇 번인지만 센다(글은 남기지 않는다).
            let near = decision.note.as_deref().map(|note| {
                serde_json::json!({
                    "id": meta.id,
                    "kind": "near",
                    "user": job.user_id.to_string(),
                    "audioMs": audio_ms,
                    "sttMs": result.ms,
                    "engine": result.engine(),
                    "wake": { "caught": false, "note": history::safe_note(note) },
                })
            });
            // 애매하면 판단 모델에 묻는다. 받아쓰기 줄을 막지 않게 따로 돌린다.
            if let Some(ask) = decision.ask
                && let Some(judging) = self.may_judge(job.guild_id)
            {
                {
                    let mut rec = meta.rec.lock().unwrap();
                    rec.insert("id".into(), serde_json::json!(meta.id));
                    rec.insert("kind".into(), serde_json::json!("wake"));
                    rec.insert("user".into(), serde_json::json!(job.user_id.to_string()));
                    rec.insert("audioMs".into(), serde_json::json!(audio_ms));
                    rec.insert("sttMs".into(), serde_json::json!(result.ms));
                    rec.insert("engine".into(), serde_json::json!(result.engine()));
                    rec.insert("wake".into(), serde_json::json!({ "caught": true, "note": "판단 모델이 부른 말로 봄 → 곡 담기" }));
                    rec.insert("intent".into(), serde_json::json!(if ask.pick.is_some() { "pick_many" } else { "play" }));
                }
                let play = PlayAsk {
                    query: ask.query,
                    heard: decision.rest.unwrap_or_default(),
                    title: span.map(|span| (pcm, span)),
                    now: false,
                    bare: false,
                    began: Instant::now(),
                    deadline: job.ended + crate::song_infer::WHOLE_LIMIT,
                };
                let wake = words.first().cloned().unwrap_or_else(|| intent::DEFAULT_WAKE.into());
                let hub = self.clone();
                tokio::spawn(async move { hub.judge_and_play(session, meta, judging, ask.heard, wake, play, ask.pick, near).await });
                return;
            }
            if let Some(near) = near {
                self.keep_near(&session, job.guild_id, near);
            }
            return;
        }
        session.inner.lock().unwrap().counters.woke += 1;
        let intent_name = match &kind {
            None => "list_answer",
            Some(intent::Intent::Play(_)) if bare => "title_only",
            Some(intent::Intent::Play(_)) => "play",
            Some(intent::Intent::PlayNow(_)) => "play_now",
            Some(intent::Intent::Pick(pick)) if pick.ask => "recommend",
            Some(intent::Intent::Pick(_)) => "pick_many",
            Some(intent::Intent::AskTitle) => "ask_title",
            // 음성으로 멈추기는 늘 일시정지다. 예전 기록의 "stop"은 안내만 하던 때.
            Some(intent::Intent::Stop) => "pause",
            Some(intent::Intent::Resume) => "resume",
            Some(intent::Intent::NowPlaying) => "now_playing",
            Some(intent::Intent::NextUp) => "next_up",
            Some(intent::Intent::Volume(_)) => "volume",
            Some(intent::Intent::Skip) => "skip",
            Some(intent::Intent::NotCommand) => "not_command",
        };
        let note = decision.note.as_deref().map(|note| match (&reply, note.split_once(" → ")) {
            // 규칙이 「명령 아님」이라고 적은 말도 목록에는 대답이다.
            (Some(_), Some((wake, _))) => format!("{} → 목록에 대답", history::safe_note(wake)),
            (None, Some((wake, _))) if bare => format!("{} → 곡 이름만 말함", history::safe_note(wake)),
            _ => history::safe_note(note),
        });
        {
            let mut rec = meta.rec.lock().unwrap();
            rec.insert("id".into(), serde_json::json!(meta.id));
            rec.insert("kind".into(), serde_json::json!("wake"));
            rec.insert("user".into(), serde_json::json!(job.user_id.to_string()));
            rec.insert("audioMs".into(), serde_json::json!(audio_ms));
            rec.insert("sttMs".into(), serde_json::json!(result.ms));
            rec.insert("engine".into(), serde_json::json!(result.engine()));
            rec.insert(
                "wake".into(),
                serde_json::json!({ "caught": true, "note": note }),
            );
            rec.insert("intent".into(), serde_json::json!(intent_name));
        }
        let handled = Instant::now();
        // 받아쓴 글은 남기지 않는다 — 길이·시간·의도 종류만.
        self.state.app.log.info(
            "VoiceListen",
            &format!(
                "Wake word in guild {} ({} ms audio, stt {} {} ms, total {} ms): {}",
                job.guild_id,
                audio_ms,
                result.engine(),
                result.ms,
                started.elapsed().as_millis(),
                intent_name,
            ),
        );
        if let Some(answer) = reply {
            // 담거나 다시 고르는 데 오래 걸릴 수 있다.
            let hub = self.clone();
            tokio::spawn(async move {
                hub.answer_list(&session, &meta, answer).await;
                hub.keep_record(&meta, handled);
            });
            return;
        }
        let Some(kind) = kind else { return };
        let now = matches!(kind, intent::Intent::PlayNow(_));
        match kind {
            intent::Intent::Pick(pick) => {
                let heard = decision.rest.unwrap_or_default();
                let Some(seat) = self.finding.seat(job.guild_id) else {
                    return self.no_seat(&session, &meta, handled, bare).await;
                };
                // 곡 이름이었으면(「별 다섯 개」) 한 곡 요청처럼 그 자리를 다시 받아쓴다.
                let title = pick.whole.as_deref().and_then(|whole| intent::title_span(&result.text, whole)).map(|span| (pcm, span));
                let hub = self.clone();
                tokio::spawn(async move {
                    let _seat = seat;
                    hub.pick(&session, &meta, picks::PickAsk { pick, heard, title, bare, began: handled }).await;
                    hub.keep_record(&meta, handled);
                });
                return;
            }
            // AI 곡 추론에는 호출어 뒤 요청 부분만 넘긴다 — 호출어 앞 대화는 밖으로 안 나간다
            intent::Intent::Play(query) | intent::Intent::PlayNow(query) => {
                let heard = decision.rest.unwrap_or_default();
                let Some(seat) = self.finding.seat(job.guild_id) else {
                    return self.no_seat(&session, &meta, handled, bare).await;
                };
                // 곡 찾기는 따로 돌린다 — 그동안에도 넘기기·볼륨 같은 다른 명령과 다음 곡을 바로 받는다.
                let deadline = job.ended + crate::song_infer::WHOLE_LIMIT;
                let hub = self.clone();
                tokio::spawn(async move {
                    let _seat = seat;
                    let ask = PlayAsk { query, heard, title: span.map(|span| (pcm, span)), now, bare, began: handled, deadline };
                    hub.play(&session, &meta, ask).await;
                    hub.keep_record(&meta, handled);
                });
                return;
            }
            intent::Intent::AskTitle => {
                let wake = session
                    .inner
                    .lock()
                    .unwrap()
                    .wake_words
                    .first()
                    .cloned()
                    .unwrap_or_else(|| intent::DEFAULT_WAKE.into());
                meta.set("result", serde_json::json!({ "kind": "hint", "why": "곡 이름 없이 불렀어요" }));
                self.notice_user(
                    &session,
                    &meta,
                    &format!(
                        "곡 이름까지 한 번에 말해 주세요. 예: 「헤이 {wake} 아이유 밤편지 틀어줘」"
                    ),
                )
                .await;
            }
            intent::Intent::Stop
            | intent::Intent::Resume
            | intent::Intent::NowPlaying
            | intent::Intent::NextUp
            | intent::Intent::Volume(_) => self.control(&session, &meta, kind).await,
            intent::Intent::Skip => self.skip(&session, &meta).await,
            intent::Intent::NotCommand => {}
        }
        self.keep_record(&meta, handled);
    }

    fn keep_near(&self, session: &Session, guild_id: u64, near: serde_json::Value) {
        session.inner.lock().unwrap().counters.near_miss += 1;
        history::append(&self.state.app.config.data_root, guild_id, near);
    }

    /// 애매한 말을 판단 모델에 물어도 되나 — AI 곡 알아듣기를 켠 서버만, 동시 수와 하루 몫 안에서.
    fn may_judge(&self, guild_id: u64) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let app = &self.state.app;
        if !app.song_infer.is_enabled() || !app.remote.load_guild_settings(guild_id).voice_smart_search {
            return None;
        }
        judging_seat(&self.judging, &app.song_infer, guild_id, chrono::Utc::now().timestamp().div_euclid(86_400))
    }

    /// 부른 말인지 묻고, 그렇다면 담는다. 아니면 조용히 끝낸다 — 친구들끼리 한 말일 수 있다.
    async fn judge_and_play(
        self: Arc<Self>,
        session: Arc<Session>,
        meta: JobMeta,
        judging: tokio::sync::OwnedSemaphorePermit,
        heard: String,
        wake: String,
        play: PlayAsk,
        pick: Option<picking::Pick>,
        near: Option<serde_json::Value>,
    ) {
        let began = play.began;
        let (calling, cost) = self.state.app.song_infer.is_calling(&heard, &wake).await;
        drop(judging);
        // 받아쓴 글은 남기지 않는다.
        self.state.app.log.info(
            "VoiceListen",
            &format!(
                "Unclear wake word in guild {}: judged {} in {} ms (${cost:.5}).",
                meta.guild_id,
                if calling { "a call" } else { "not a call" },
                began.elapsed().as_millis(),
            ),
        );
        let seat = if calling { self.finding.seat(meta.guild_id) } else { None };
        let Some(_seat) = seat else {
            if let Some(near) = near {
                self.keep_near(&session, meta.guild_id, near);
            }
            return;
        };
        session.inner.lock().unwrap().counters.woke += 1;
        match pick {
            Some(pick) => {
                let heard = play.heard;
                self.pick(&session, &meta, picks::PickAsk { pick, heard, title: play.title, bare: false, began: Instant::now() }).await;
            }
            None => self.play(&session, &meta, play).await,
        }
        self.keep_record(&meta, began);
    }

    /// 이 서버에서 이미 찾는 곡이 꽉 찼다.
    async fn no_seat(self: &Arc<Self>, session: &Arc<Session>, meta: &JobMeta, handled: Instant, bare: bool) {
        if bare {
            // 곡 이름이 아닐 수 있는 말에는 끼어들지 않는다.
            meta.set("result", serde_json::json!({ "kind": "dropped", "why": "찾는 곡이 많아요" }));
            return self.keep_record(meta, handled);
        }
        meta.set("result", serde_json::json!({ "kind": "hint", "why": "찾는 곡이 많아요" }));
        self.notice_user(session, meta, "먼저 말한 곡들을 아직 찾고 있어요. 잠시 뒤에 다시 말해 주세요.").await;
        self.say_to(meta, "먼저 말한 곡들을 아직 찾고 있어요.");
        self.keep_record(meta, handled);
    }

    /// 「최근 음성 요청」 화면용 한 줄을 남긴다(받아쓴 글 없이).
    fn keep_record(&self, meta: &JobMeta, handled: Instant) {
        let mut rec = std::mem::take(&mut *meta.rec.lock().unwrap());
        rec.insert(
            "handleMs".into(),
            serde_json::json!(handled.elapsed().as_millis() as u64),
        );
        history::append(
            &self.state.app.config.data_root,
            meta.guild_id,
            serde_json::Value::Object(rec),
        );
    }

    /// 「헤이 음악봇 넘겨줘」 — 디스코드 `/스킵`과 같은 길(`skip_item` → `settle_manual_skip`).
    /// 말한 사람은 이미 봇과 같은 채널에 있고 음성 곡 담기 권한이 있다(틱에서 거름). 거기에 명령 그룹 끄기·
    /// 넘기기 권한 규칙을 보고, 투표로 넘기는 서버면 리모컨과 같은 투표에 한 표를 던진다.
    /// 두 사람이 동시에 말해 두 곡이 넘어가지 않게, 서버마다 [`SKIP_COOLDOWN`] 안의 두 번째 넘기기는 버린다.
    async fn skip(self: &Arc<Self>, session: &Arc<Session>, job: &JobMeta) {
        if !self.still_valid(session, job) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            self.answer_chat(job, MOVED).await;
            return;
        }
        // 막 넘어간 곡을 겨냥한 말일 수 있다. 투표만 한 것은 넘긴 게 아니라 여기 걸리지 않는다.
        if self
            .skips
            .lock()
            .unwrap()
            .get(&job.guild_id)
            .is_some_and(|at| at.elapsed() < SKIP_COOLDOWN)
        {
            job.set("result", serde_json::json!({ "kind": "dropped", "why": "방금 다른 넘기기가 있었어요" }));
            self.answer_chat(job, "방금 다른 넘기기가 있어서 이번에는 넘기지 않았어요.").await;
            return;
        }
        let host = AppVoiceHost { state: self.state.clone(), mention: job.chat.is_some() };
        if let Err(error) = host.control_access(job.guild_id, job.user_id, "skip") {
            return self.refuse(session, job, &error.message()).await;
        }
        let app = &self.state.app;
        let before = app.player.get_state(job.guild_id).await;
        let settings = app.remote.load_guild_settings(job.guild_id);
        let vote = super::remote::vote_to_skip(
            &self.state,
            job.guild_id,
            job.user_id,
            host.is_manager(job.guild_id, job.user_id),
            &settings,
            &before,
            false,
        );
        let Some(current) = before.current_item else {
            job.set("result", serde_json::json!({ "kind": "hint", "why": "넘길 곡이 없어요" }));
            self.say_to(job, "지금 넘길 곡이 없어요.");
            self.notice_user(session, job, "지금 넘길 곡이 없어요.").await;
            return;
        };
        let by_votes = match vote {
            super::remote::SkipVote::Now { by_votes } => by_votes,
            super::remote::SkipVote::Waiting { vote, .. } => {
                let text = format!("넘기기에 한 표 — {}/{}표예요.", vote["have"], vote["need"]);
                self.say_to(job, &format!("한 표 넣었어요. {}표 중에 {}표예요.", vote["need"], vote["have"]));
                return self.reply(job, serde_json::json!({ "kind": "done", "why": text }), "🗳", &text).await;
            }
        };
        // 판정한 그 곡만 넘긴다 — 그사이 끝났거나 누가 넘겼으면 다음 곡은 건드리지 않는다.
        let skip = app.player.skip_item(job.guild_id, Some(&current.id), Some(job.user_id));
        if !app.coordinator.swap(app, job.guild_id, skip).await {
            job.set("result", serde_json::json!({ "kind": "dropped", "why": "그 곡은 이미 지나갔어요" }));
            self.answer_chat(job, "그 곡은 이미 지나갔어요.").await;
            return;
        }
        self.skips.lock().unwrap().insert(job.guild_id, Instant::now());
        self.say_to(job, "넘겼어요.");
        job.set("result", track_result("skipped", &current.track));
        crate::commands::handlers::settle_manual_skip(app, job.guild_id).await;
        let name = host.display_name_of(job.guild_id, job.user_id);
        match by_votes {
            Some(agreed) => {
                super::remote::audit_vote_skip(&self.state, job.guild_id, job.user_id, &name, agreed)
            }
            None => super::remote::audit_ok_as(
                &self.state, job.guild_id, job.user_id, &name, "playback.skip", None, Some(if job.chat.is_some() { "mention" } else { "voice" }),
            ),
        }
        super::remote::broadcast_playback(&self.state, job.guild_id, true).await;
        app.log.info(
            "VoiceListen",
            &format!("Direct voice skip in guild {}.", job.guild_id),
        );
        if job.chat.is_some() {
            return self.answer_chat(job, &format!("⏭ 넘겼어요: {}", current.track.display_title())).await;
        }
        let sent = notice(
            app,
            job.guild_id,
            job.channel_id,
            &format!(
                "⏭ <@{}> 음성으로 넘겼어요: {}",
                job.user_id,
                current.track.display_title()
            ),
        )
        .await;
        job.note_notice(sent);
    }

    /// `heard` 는 받아쓴 말 중 **호출어 뒤** 요청 부분 — AI 곡 추론 입력으로만 쓰고 로그에는 남기지 않는다(`direct`).
    /// 곡명 다시 받아쓰기 — 음성 비서와 같은 사이드카 `/stt-title`(언어 자동 감지). 일본어·영어로 확신할 때만
    /// 그 곡명을 쓴다([`intent::pick_title`]). 실패·시간 초과면 `None`(처음 받아쓴 곡명으로).
    /// 두 번째 값은 확신이 낮아 버렸지만 소리 단서로는 쓸 글([`intent::weak_title`]).
    /// 로그에는 걸린 시간·언어·씀/안 씀만 — 받아쓴 글은 남기지 않는다.
    async fn retitle(
        &self,
        job: &JobMeta,
        pcm: &[i16],
        head: usize,
        tail: usize,
        limit: Duration,
    ) -> (Option<String>, Option<String>) {
        let guild_id = job.guild_id;
        let result =
            stt::transcribe_title(&self.http, &self.stt_base, pcm, head, tail, limit)
                .await;
        let log = |line: String| self.state.app.log.info("VoiceListen", &line);
        match result {
            Ok((Some(pass), ms)) => {
                let pick = intent::pick_title(
                    &pass.text,
                    pass.language.as_deref(),
                    pass.prob,
                    pass.logprob,
                    pass.no_speech,
                );
                self.debug_record(
                    guild_id,
                    serde_json::json!({
                        "id": job.id,
                        "kind": "title",
                        "skip": [head, tail],
                        "text": pass.text,
                        "language": pass.language,
                        "prob": pass.prob,
                        "logprob": pass.logprob,
                        "noSpeech": pass.no_speech,
                        "used": pick.is_some(),
                    }),
                );
                log(format!(
                    "Title re-transcription in guild {guild_id}: {ms} ms, lang {} p={:.2} logprob={:.2} → {}",
                    pass.language.as_deref().unwrap_or("?"),
                    pass.prob,
                    pass.logprob,
                    if pick.is_some() { "used" } else { "kept first" }
                ));
                job.set(
                    "retitle",
                    serde_json::json!({
                        "language": pass.language,
                        "prob": pass.prob,
                        "logprob": pass.logprob,
                        "ms": ms,
                        "used": pick.is_some(),
                    }),
                );
                let weak = if pick.is_none() {
                    intent::weak_title(&pass.text, pass.no_speech)
                } else {
                    None
                };
                (pick, weak)
            }
            Ok((None, ms)) => {
                job.set("retitle", serde_json::json!({ "ms": ms, "used": false, "why": "곡명 자리 못 찾음" }));
                log(format!(
                    "Title re-transcription in guild {guild_id}: {ms} ms, no title span → kept first"
                ));
                (None, None)
            }
            Err(reason) => {
                job.set("retitle", serde_json::json!({ "used": false, "why": "다시 받아쓰기 실패" }));
                log(format!(
                    "Title re-transcription failed in guild {guild_id} ({reason}) → kept first"
                ));
                (None, None)
            }
        }
    }

    async fn play(
        self: &Arc<Self>,
        session: &Arc<Session>,
        job: &JobMeta,
        ask: PlayAsk,
    ) {
        let PlayAsk { query, heard, title, now, bare, began, deadline } = ask;
        // 받아쓰는 사이 끄기·권한 철회·퇴장·채널 이동이 있었으면 담지 않는다.
        // (검색·합류하는 사이 바뀐 것은 `handle_request_live` 가 담기 직전 잠금 안에서 이 세션의
        // 세대·켜짐·채널까지 다시 본다.)
        if !self.still_valid(session, job) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            job.set("result", serde_json::json!({ "kind": "dropped", "why": "받아쓰는 사이 끄기·퇴장·채널 이동" }));
            self.answer_chat(job, MOVED).await;
            return;
        }
        let state = &self.state;
        let legacy = super::voice_api::legacy_users_in(
            &super::voice_api::legacy_allow_path(&state.app.config.data_root),
            job.guild_id,
        );
        let host = AppVoiceHost { state: state.clone(), mention: job.chat.is_some() };
        let live = {
            let hub = self.clone();
            let session = session.clone();
            let job = job.clone();
            move || hub.still_valid(&session, &job)
        };
        let finding = format!("🔎 <@{}> 찾고 있어요… (들은 말 「{}」)", job.user_id, clip_said(&query));
        let policy = VoicePolicy::shared();
        let work = async {
            // 곡명 다시 받아쓰기부터 이미 「찾는 중」이다. 받아쓰기가 오래 걸렸으면 남은 시간의 3분의 1까지만 쓴다.
            let (title_alt, title_weak) = match title {
                Some((pcm, (head, tail))) => {
                    let limit = RETITLE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()) / 3);
                    self.retitle(job, &pcm, head, tail, limit).await
                }
                None => (None, None),
            };
            // 채팅 알림에 보여 줄 「들은 말」(곡명 자리). 로그에는 남기지 않는다.
            let said = match title_alt.as_deref() {
                Some(alt) => format!("{} / {}", clip_said(&query), clip_said(alt)),
                None => clip_said(&query),
            };
            let request = PlayRequest {
                guild_id: job.guild_id,
                user_id: job.user_id,
                voice_channel_id: job.channel_id,
                // 다시 받아쓰기는 AI 에 힌트(title_alt)로만 준다 — 검색어는 첫 받아쓰기 그대로.
                // 곡명 자리를 잘못 잘라 호출어까지 일본어로 읽으면(「えーうまっこーって僕のことと」, 2026-12-17)
                // 그 글이 검색어가 되어 엉뚱한 곡을 담았다.
                query,
                request_id: job.id.clone(),
                ts: chrono::Utc::now().timestamp(),
                transcript: Some(heard.trim().chars().take(500).collect::<String>())
                    .filter(|t| !t.is_empty()),
                title_alt,
                title_weak,
                deadline: Some(deadline),
                // 직접 듣기는 되물어 줄 목소리가 없다 — 확신이 낮아도 고른 곡을 담는다(「맞는 후보 없음」이면 못 찾음).
                can_ask: false,
                exact: false,
                direct: true,
                now,
                typed: job.chat.is_some(),
                bare,
            };
            let result = super::voice_api::handle_request_live(
                &policy,
                &host,
                &legacy,
                request,
                if job.chat.is_some() { Origin::Mention } else { Origin::Direct },
                Instant::now(),
                &live,
            )
            .await;
            (result, said)
        };
        let (result, said) = with_late_notice(work, began + FINDING_NOTICE_AFTER, async {
            // 멘션은 「입력 중」 표시가 이미 떠 있다.
            // 곡 이름만 말했으면 곡이 맞는지 알 때까지 조용히 찾는다.
            if job.chat.is_none() && !bare {
                let _ = notice(&state.app, job.guild_id, job.channel_id, &finding).await;
            }
        })
        .await;
        job.set(
            "ai",
            crate::song_infer::take_trace(&job.id).unwrap_or_else(|| serde_json::json!({ "mode": "none" })),
        );
        match result {
            Ok(queued) => {
                session.inner.lock().unwrap().counters.queued += 1;
                if job.chat.is_some() {
                    let note = queued.note.as_deref().map(|n| format!(" ({})", clip_said(n))).unwrap_or_default();
                    let done = match placed(&queued) {
                        Placed::Now => "⏯ 바로 틀어요",
                        Placed::First => "⏭ 방금 나오기 시작한 곡이 있어서 대기열 맨 앞에 담았어요",
                        Placed::Queue => "🎵 담았어요",
                    };
                    if queued.now {
                        self.skips.lock().unwrap().insert(job.guild_id, Instant::now());
                    }
                    let text = format!("{done}: **{}**{note}", queued.title);
                    if bare {
                        let text = format!("{done}: **{}** {}", picks::plain_text(&queued.title), picks::plain_text(&note));
                        self.post_with_undo(job, &text, queued.item_id).await;
                        return;
                    }
                    return self.answer_chat(job, &text).await;
                }
                self.debug_record(
                    job.guild_id,
                    serde_json::json!({ "id": job.id, "kind": "queued", "said": said, "title": queued.title, "note": queued.note }),
                );
                let state_now = state.app.player.get_state(job.guild_id).await;
                let item = state_now
                    .current_item
                    .iter()
                    .chain(state_now.upcoming.iter())
                    .find(|item| item.id == queued.item_id);
                let mut queued_json = match item {
                    Some(item) => track_result("queued", &item.track),
                    None => serde_json::json!({ "kind": "queued", "title": queued.title }),
                };
                if queued.now {
                    queued_json["now"] = serde_json::json!(true);
                    // 거의 같이 들린 「넘겨줘」가 방금 튼 곡을 넘기지 않게
                    self.skips.lock().unwrap().insert(job.guild_id, Instant::now());
                }
                queued_json["note"] = serde_json::json!(queued.note);
                queued_json["position"] = serde_json::json!(queued.queue_position);
                job.set("result", queued_json);
                state.app.log.info(
                    "VoiceListen",
                    &format!("Direct voice request queued '{}'.", queued.title),
                );
                // 무엇을 담았는지 **늘** 채팅에 남긴다(넘기기 ⏭ 처럼, 30초 제한 없이). 2026-12-17 오너 요청.
                self.say_to(job, &queued_line(&queued.title, placed(&queued)));
                if bare {
                    let (title, said) = (picks::plain_text(&queued.title), picks::plain_text(&said));
                    let note = queued.note.as_deref().map(picks::plain_text);
                    let text = queued_notice(job.user_id, &title, &said, note.as_deref(), placed(&queued));
                    return self.post_with_undo(job, &text, queued.item_id).await;
                }
                let text = queued_notice(job.user_id, &queued.title, &said, queued.note.as_deref(), placed(&queued));
                let sent = notice(&state.app, job.guild_id, job.channel_id, &text).await;
                job.note_notice(sent);
            }
            // 곡 이름만 부른 말인데 곡이 아니었다(또는 맞는 곡이 없다) — 글에는 쓰는 법을, 음성은 조용히.
            Err(error) if bare && not_a_song(&error, job.chat.is_some()) => {
                policy.forgive(job.guild_id, job.user_id);
                job.set("result", serde_json::json!({ "kind": "dropped", "why": "곡 이름이 아니라고 봤어요" }));
                state.app.log.info("VoiceListen", &format!("Bare title not queued: {}.", error.code()));
                self.answer_chat(job, mention::HOW).await;
            }
            // 부른 글에는 어떤 결과든 답한다.
            Err(error) if job.chat.is_some() => {
                state.app.log.info("Mention", &format!("Mention request rejected: {}.", error.code()));
                self.answer_chat(job, &mention::reason(&error)).await;
            }
            // 음성 비서가 같은 말을 방금 담았거나, 기다리는 사이 끄기·퇴장 — 조용히 끝낸다.
            Err(error @ (VoiceError::RecentDuplicate | VoiceError::Cancelled)) => {
                job.set("result", serde_json::json!({ "kind": "dropped", "why": error.message() }));
            }
            // 못 찾음도 늘 남긴다(30초 제한 없이) — 무반응처럼 보이지 않게.
            Err(
                error @ (VoiceError::NotFound(_)
                | VoiceError::Clarify(_)
                | VoiceError::Confirm { .. }),
            ) => {
                state.app.log.info(
                    "VoiceListen",
                    &format!("Direct voice request rejected: {}.", error.code()),
                );
                self.debug_record(
                    job.guild_id,
                    serde_json::json!({ "id": job.id, "kind": "not_found", "said": said, "why": error.message() }),
                );
                job.set("result", serde_json::json!({ "kind": "not_found", "why": error.message() }));
                self.say_to(job, "그 곡은 못 찾았어요.");
                let sent = notice(
                    &state.app,
                    job.guild_id,
                    job.channel_id,
                    &not_found_notice(job.user_id, &said, &error.message()),
                )
                .await;
                job.note_notice(sent);
            }
            Err(error) => {
                state.app.log.info(
                    "VoiceListen",
                    &format!("Direct voice request rejected: {}.", error.code()),
                );
                job.set("result", serde_json::json!({ "kind": "error", "why": error.message() }));
                self.say_to(job, &error.message());
                self.notice_user(session, job, &error.message()).await;
            }
        }
    }

    /// 말로도 답한다 — 멘션에는 글로만 답한다.
    fn say_to(self: &Arc<Self>, job: &JobMeta, text: &str) {
        if job.chat.is_none() {
            self.say(job.guild_id, job.channel_id, text);
        }
    }

    /// 멘션이면 그 글에 답장한다. 음성 요청이면 아무것도 하지 않는다.
    async fn answer_chat(&self, job: &JobMeta, text: &str) {
        if let Some((channel, message)) = job.chat {
            mention::answer(&self.state.app, channel, message, text).await;
        }
    }

    /// 한 사람에게 짧게 알린다(30초에 한 번까지 — 채팅을 도배하지 않게).
    async fn notice_user(&self, session: &Arc<Session>, job: &JobMeta, text: &str) {
        if job.chat.is_some() {
            return self.answer_chat(job, text).await;
        }
        let user_id = job.user_id;
        {
            let mut inner = session.inner.lock().unwrap();
            if inner
                .notices
                .get(&user_id)
                .is_some_and(|at| at.elapsed() < NOTICE_COOLDOWN)
            {
                job.set("notice", serde_json::json!({ "sent": false, "cooldown": true }));
                return;
            }
            inner.notices.insert(user_id, Instant::now());
        }
        let sent = notice(
            &self.state.app,
            session.guild_id,
            job.channel_id,
            &format!("🎙 <@{user_id}> {text}"),
        )
        .await;
        job.note_notice(sent);
    }
}

/// 곡 담기 한 건 — [`Hub::play`] 입력.
struct PlayAsk {
    query: String,
    /// 호출어 뒤 요청 부분(AI 입력으로만).
    heard: String,
    /// 곡명을 다시 받아쓸 소리와 곡명 자리(앞·뒤 글자 수).
    title: Option<(Vec<i16>, (usize, usize))>,
    now: bool,
    /// 「틀어줘」 없이 곡 이름만 불렀다 — 곡이 아니면 담지 않고, 담았으면 빼는 버튼을 붙인다.
    bare: bool,
    /// 처리 시작 — 「찾고 있어요」를 여기서부터 잰다.
    began: Instant,
    /// 말이 끝난 때부터 잰 마감.
    deadline: Instant,
}

/// 곡 이름만 부른 말에서 「곡이 아니었다」로 볼 거절. 음성은 곡인지 알기 전의 거절에도 끼어들지 않는다.
fn not_a_song(error: &VoiceError, typed: bool) -> bool {
    matches!(error, VoiceError::NotFound(_) | VoiceError::Clarify(_) | VoiceError::Confirm { .. })
        || (!typed && matches!(error, VoiceError::RateLimited { .. }))
}

#[derive(Clone)]
struct JobMeta {
    guild_id: u64,
    generation: u64,
    user_id: u64,
    channel_id: u64,
    /// 이 발화의 「최근 음성 요청」 기록 id(디버그 기록·추론 과정과 같은 id).
    id: String,
    /// 처리하면서 채우는 기록 — `handle_job` 끝에서 한 줄로 남긴다([`history`]).
    rec: Arc<Mutex<serde_json::Map<String, serde_json::Value>>>,
    /// 멘션으로 온 요청이면 답장할 (채널, 글). 음성으로 말하지 않고 「최근 음성 요청」에도 남기지 않는다.
    chat: Option<(u64, u64)>,
}

/// 요청을 처리하는 사이 음성 채널을 떠났거나 옮겼다.
const MOVED: &str = "그사이 음성 채널에서 나갔거나 옮겨서 그만뒀어요.";

impl JobMeta {
    fn set(&self, key: &str, value: serde_json::Value) {
        self.rec.lock().unwrap().insert(key.into(), value);
    }

    /// 채팅 알림을 어디에 보냈나(못 보냈으면 sent=false).
    fn note_notice(&self, sent: Option<u64>) {
        self.set(
            "notice",
            serde_json::json!({
                "sent": sent.is_some(),
                "channel": sent.map(|channel| channel.to_string()),
                "voiceChat": sent == Some(self.channel_id),
            }),
        );
    }
}

fn job_meta(job: &Job) -> JobMeta {
    JobMeta {
        guild_id: job.guild_id,
        generation: job.generation,
        user_id: job.user_id,
        channel_id: job.channel_id,
        id: format!("vr-{:x}", rand::random::<u64>()),
        rec: Arc::new(Mutex::new(serde_json::Map::new())),
        chat: None,
    }
}

/// `work` 를 기다리되 `at` 까지 안 끝나면 `tell` 을 한 번 한다. 알리는 동안에도 일은 계속 돈다.
/// 결과 알림이 「찾고 있어요」보다 먼저 나가지 않게 둘 다 끝나야 돌아온다.
async fn with_late_notice<T>(
    work: impl Future<Output = T>,
    at: Instant,
    tell: impl Future<Output = ()>,
) -> T {
    tokio::pin!(work);
    tokio::select! {
        biased;
        done = &mut work => done,
        // 채팅 서버가 늦어도 답과 자리를 붙잡지 않게 알리기에는 짧은 상한을 둔다.
        _ = tokio::time::sleep_until(at.into()) => {
            tokio::join!(work, tokio::time::timeout(FINDING_NOTICE_LIMIT, tell)).0
        }
    }
}

/// 받아쓰기는 한 번에 하나 — 사이드카도 직렬이라 여러 개 보내 봐야 거기서 줄을 선다.
/// 곡 찾기는 이 줄을 붙잡지 않는다(`handle_job` 이 따로 띄운다).
async fn worker(hub: Arc<Hub>, mut rx: mpsc::Receiver<Job>) {
    while let Some(job) = rx.recv().await {
        let session = hub.session(job.guild_id).filter(|s| s.epoch == job.epoch);
        hub.handle_job(job).await;
        if let Some(session) = session {
            session.pending.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

async fn refresher(hub: Arc<Hub>) {
    loop {
        hub.refresh().await;
        hub.state.app.song_infer.requests().sweep(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(REFRESH_EVERY) => {}
            _ = hub.wake_up.notified() => {}
        }
    }
}

/// 음성 곡 담기 결과(🎵·🔎·⏭·🎙 안내)를 채팅에 남긴다. **재생 안내가 가는 채널(마지막 슬래시 명령 채널, DB 에 기억)**
/// 먼저, 없거나 실패하면 음성 채널 내장 채팅. 둘 다 실패하면 로그에 남긴다.
/// (2026-12-17: 음성 채널 채팅에만 보내서 늘 보던 「명령어용」 채널에서는 안 보였다.)
async fn notice(
    app: &Arc<crate::app::App>,
    guild_id: u64,
    voice_channel: u64,
    text: &str,
) -> Option<u64> {
    let targets = notice_targets(app.announce_channel(guild_id), voice_channel);
    send_notice(app, guild_id, &targets, text).await
}

/// 「이 음성 채널에서 듣고 있어요」처럼 그 음성 채널 이야기는 음성 채널 채팅 먼저.
async fn notice_here(app: &Arc<crate::app::App>, guild_id: u64, voice_channel: u64, text: &str) {
    let mut targets = vec![voice_channel];
    targets.extend(app.announce_channel(guild_id).filter(|c| *c != voice_channel));
    let _ = send_notice(app, guild_id, &targets, text).await;
}

/// 보낼 채널 순서 — 알림 채널, 그다음 음성 채널 채팅(같으면 한 번).
fn notice_targets(announce: Option<u64>, voice_channel: u64) -> Vec<u64> {
    let mut targets: Vec<u64> = announce.into_iter().collect();
    if voice_channel != 0 && !targets.contains(&voice_channel) {
        targets.push(voice_channel);
    }
    targets
}

async fn send_notice(
    app: &Arc<crate::app::App>,
    guild_id: u64,
    targets: &[u64],
    text: &str,
) -> Option<u64> {
    let Some(http) = app.http.get() else {
        return None;
    };
    let mut failures = Vec::new();
    for &channel in targets {
        let message = serenity::builder::CreateMessage::new()
            .content(text)
            .allowed_mentions(serenity::builder::CreateAllowedMentions::new());
        match serenity::model::id::ChannelId::new(channel)
            .send_message(http, message)
            .await
        {
            Ok(_) => {
                if !failures.is_empty() {
                    app.log.warn(
                        "VoiceListen",
                        &format!(
                            "Chat notice in guild {guild_id} fell back to channel {channel} ({}).",
                            failures.join("; ")
                        ),
                    );
                }
                return Some(channel);
            }
            Err(error) => failures.push(format!("channel {channel}: {error}")),
        }
    }
    app.log.warn(
        "VoiceListen",
        &format!(
            "Chat notice in guild {guild_id} not sent ({}).",
            if failures.is_empty() {
                "no channel".to_string()
            } else {
                failures.join("; ")
            }
        ),
    );
    None
}

/// 채팅 알림에 넣는 「들은 말」 — 40자까지, 줄바꿈·백틱 없이.
fn clip_said(query: &str) -> String {
    let flat: String = query
        .chars()
        .map(|c| if c.is_control() || c == '`' { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 40 {
        format!("{}…", flat.chars().take(40).collect::<String>())
    } else {
        flat
    }
}

/// 기록·화면용 곡 정보(제목·주소·유튜브 id — 화면이 썸네일을 그린다).
fn track_result(kind: &str, track: &crate::models::TrackRef) -> serde_json::Value {
    let youtube = matches!(
        track.provider,
        crate::models::ProviderKind::YouTube | crate::models::ProviderKind::YouTubeMusic
    );
    let mut track = track.clone();
    track.ensure_source_url();
    serde_json::json!({
        "kind": kind,
        "title": track.display_title(),
        "url": track.source_url,
        "youtubeId": youtube.then(|| track.content_id.clone()),
        "seconds": track.duration.map(|d| d.as_secs_f64().round() as u64),
    })
}

/// 「🎵 @사람 음성으로 담았어요: 곡명 (들은 말 「…」)」 — 들은 말과 고른 곡을 나란히 본다.
fn queued_notice(user_id: u64, title: &str, said: &str, note: Option<&str>, placed: Placed) -> String {
    let note = note
        .map(|n| format!(" · {}", clip_said(n)))
        .unwrap_or_default();
    let done = match placed {
        Placed::Now => "⏯ <@{id}> 음성으로 바로 틀어요",
        Placed::First => "⏭ <@{id}> 방금 나오기 시작한 곡이 있어서 대기열 맨 앞에 담았어요",
        Placed::Queue => "🎵 <@{id}> 음성으로 담았어요",
    }
    .replace("{id}", &user_id.to_string());
    format!("{done}: **{title}** (들은 말 「{said}」{note})")
}

/// 담은 곡을 말로 — 「밤편지, 담았어요.」
fn queued_line(title: &str, placed: Placed) -> String {
    let done = match placed {
        Placed::Now => "바로 틀게요.",
        Placed::First => "방금 나온 곡 다음에 틀게요.",
        Placed::Queue => "담았어요.",
    };
    format!("{}, {done}", speak::spoken_title(title))
}

/// 담은 곡이 간 자리 — 답하는 말이 달라진다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placed {
    Queue,
    /// 지금 곡이 됐다.
    Now,
    /// 「바로」였지만 방금 다른 사람이 바로 틀었거나 넘겨서 나온 곡 뒤, 대기열 맨 앞.
    First,
}

fn placed(queued: &super::voice_api::Queued) -> Placed {
    match (queued.now, queued.held) {
        (true, _) => Placed::Now,
        (false, true) => Placed::First,
        (false, false) => Placed::Queue,
    }
}

/// 「🔎 @사람 못 찾았어요: 「들은 말」 — 까닭」
fn not_found_notice(user_id: u64, said: &str, why: &str) -> String {
    format!("🔎 <@{user_id}> 못 찾았어요: 「{said}」 — {why}")
}

/// 봇 계정(자기 자신 포함)인가 — 다른 봇의 TTS·음악을 받아쓰지 않는다.
fn is_bot(app: &Arc<crate::app::App>, guild_id: u64, user_id: u64) -> bool {
    use serenity::all::{GuildId, UserId};
    let Some(cache) = app.discord_cache.get() else {
        return true;
    };
    if cache.current_user().id.get() == user_id {
        return true;
    }
    let Some(guild) = cache.guild(GuildId::new(guild_id)) else {
        return true;
    };
    let user = UserId::new(user_id);
    guild
        .members
        .get(&user)
        .map(|member| member.user.bot)
        .or_else(|| {
            guild
                .voice_states
                .get(&user)
                .and_then(|voice| voice.member.as_ref().map(|member| member.user.bot))
        })
        .unwrap_or(false)
}

/// 같은 음성 채널을 음성 비서가 **듣고 있나** — 비서가 알려 준 듣는 채널로 본다([`assistant_covers`]).
fn assistant_in_channel(app: &Arc<crate::app::App>, guild_id: u64, channel_id: u64) -> bool {
    let bots = live_assistants();
    bots.iter().any(|(bot, entry)| {
        let present = entry.listening.is_none()
            && user_voice_channel(app, guild_id, *bot) == Some(channel_id);
        assistant_covers(entry, guild_id, channel_id, present)
    })
}

/// 게이트웨이 캐시로 본 이 사람의 음성 채널.
fn user_voice_channel(app: &Arc<crate::app::App>, guild_id: u64, user_id: u64) -> Option<u64> {
    use serenity::all::{GuildId, UserId};
    let cache = app.discord_cache.get()?;
    let guild = cache.guild(GuildId::new(guild_id))?;
    guild
        .voice_states
        .get(&UserId::new(user_id))
        .and_then(|voice| voice.channel_id)
        .map(|channel| channel.get())
}

// ───────────────────────── songbird 이벤트 ─────────────────────────

#[derive(Clone)]
struct Receiver {
    hub: Weak<Hub>,
    guild_id: u64,
}

#[async_trait::async_trait]
impl VoiceEventHandler for Receiver {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        let hub = self.hub.upgrade()?;
        let Some(session) = hub.session(self.guild_id) else {
            return None;
        };
        match ctx {
            EventContext::SpeakingStateUpdate(speaking) => {
                if let Some(user) = speaking.user_id {
                    let mut inner = session.inner.lock().unwrap();
                    if inner.ssrc_user.insert(speaking.ssrc, user.0) != Some(user.0) {
                        // SSRC 가 다른 사람에게 다시 붙었다 — 모으던 소리는 segmenter 가 가른다.
                    }
                }
            }
            EventContext::VoiceTick(tick) => hub.on_tick(&session, tick),
            EventContext::ClientDisconnect(gone) => {
                let user = gone.user_id.0;
                let mut inner = session.inner.lock().unwrap();
                inner.ssrc_user.retain(|_, owner| *owner != user);
                inner.segmenter.forget_user(user);
                inner.allowed.remove(&user);
            }
            EventContext::DriverDisconnect(_) => {
                session.cancel();
                session.inner.lock().unwrap().ssrc_user.clear();
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_on() -> LiveInputs {
        LiveInputs {
            guild_direct: true,
            global_allowed: true,
            bot_in_voice: true,
            connection_ready: true,
            assistant_in_channel: false,
            stt_usable: true,
        }
    }

    /// 서버마다 정해진 수까지만 동시에 찾는다. 끝난 것(작업이 죽은 것도)의 자리는 바로 빈다.
    #[tokio::test]
    async fn finding_seats_are_per_guild_and_come_back() {
        let finding = Seats::new(PER_GUILD_FINDING);
        let mut seats: Vec<_> = (0..PER_GUILD_FINDING).map(|_| finding.seat(1).unwrap()).collect();
        assert!(finding.seat(1).is_none());
        assert!(finding.seat(2).is_some(), "다른 서버는 막지 않는다");
        let dying = seats.pop().unwrap();
        let task = tokio::spawn(async move {
            let _seat = dying;
            panic!("찾다가 죽음(시험)");
        });
        assert!(task.await.is_err());
        assert!(finding.seat(1).is_some());
        drop(seats);
        assert_eq!((0..9).map_while(|_| finding.seat(1).map(std::mem::forget)).count(), PER_GUILD_FINDING);
    }

    /// 부른 말 묻기는 서버마다 정해진 수까지만 같이 돌고, 다 써도 곡 찾기의 자리와 하루 몫은 그대로다.
    #[tokio::test]
    async fn judging_is_limited_and_never_eats_the_song_share() {
        use crate::song_infer::{DAILY_CALLINGS_PER_GUILD, SongInfer, Work};
        let (judging, infer) = (Seats::new(PER_GUILD_JUDGING), SongInfer::disabled());
        let held: Vec<_> = (0..PER_GUILD_JUDGING).map(|_| judging_seat(&judging, &infer, 1, 7).unwrap()).collect();
        for _ in 0..200 {
            assert!(judging_seat(&judging, &infer, 1, 7).is_none(), "자리가 없다");
        }
        assert!(judging_seat(&judging, &infer, 2, 7).is_some(), "다른 서버는 막지 않는다");
        drop(held);
        // 자리가 없어 못 물은 200번은 하루 몫을 쓰지 않았다.
        let asked = (0..500).filter(|_| judging_seat(&judging, &infer, 1, 7).is_some()).count();
        assert_eq!(asked + PER_GUILD_JUDGING, DAILY_CALLINGS_PER_GUILD as usize);
        assert!(infer.take_budget(Work::Song, 1, 7), "판정을 다 써도 곡 찾기는 된다");
    }

    /// 오래 걸릴 때만 「찾고 있어요」를 한 번 — 알리는 동안에도 찾기는 계속되고, 결과보다 늦게 나가지 않는다.
    #[tokio::test]
    async fn slow_searches_tell_once_and_keep_running() {
        for (work_ms, told_expected) in [(0, 0), (120, 1)] {
            let told = AtomicUsize::new(0);
            let began = Instant::now();
            let done = with_late_notice(
                async {
                    tokio::time::sleep(Duration::from_millis(work_ms)).await;
                    "끝"
                },
                began + Duration::from_millis(40),
                async {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    told.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await;
            assert_eq!(done, "끝");
            assert_eq!(told.load(Ordering::SeqCst), told_expected);
            // 알림에 걸린 시간이 찾기에 더해지지 않는다(겹쳐 돈다).
            assert!(began.elapsed() < Duration::from_millis(work_ms + 500));
        }
    }

    /// 담기·못 찾음 채팅 알림 문구(2026-12-17 오너 요청) — 들은 말은 40자·한 줄로.
    #[test]
    fn notice_goes_to_the_announce_channel_first() {
        assert_eq!(notice_targets(Some(10), 20), vec![10, 20]);
        assert_eq!(notice_targets(Some(20), 20), vec![20]);
        assert_eq!(notice_targets(None, 20), vec![20]);
        assert!(notice_targets(None, 0).is_empty());
    }

    #[test]
    fn chat_notices() {
        assert_eq!(
            queued_notice(7, "僕のこと", "복구노코토", None, Placed::Queue),
            "🎵 <@7> 음성으로 담았어요: **僕のこと** (들은 말 「복구노코토」)"
        );
        assert!(queued_notice(7, "アイドル", "신나는 노래", Some("신나는 노래로 골랐어"), Placed::Queue)
            .ends_with("(들은 말 「신나는 노래」 · 신나는 노래로 골랐어)"));
        assert_eq!(
            queued_notice(7, "밤편지", "밤편지", None, Placed::Now),
            "⏯ <@7> 음성으로 바로 틀어요: **밤편지** (들은 말 「밤편지」)"
        );
        assert_eq!(
            not_found_notice(7, "복구노코토", "그 곡을 못 찾았어요."),
            "🔎 <@7> 못 찾았어요: 「복구노코토」 — 그 곡을 못 찾았어요."
        );
        assert_eq!(clip_said("a`b
c"), "a b c");
        assert_eq!(clip_said(&"가".repeat(50)).chars().count(), 41);
    }

    /// 듣는 채널을 알려 주는 비서는 그 채널에서만 양보받는다 — 앉아만 있으면(주인 부재) 양보하지 않는다.
    #[test]
    fn yield_follows_reported_listening() {
        let fresh = |listening: Option<Vec<(u64, u64)>>| AssistantSeen {
            at: Instant::now(),
            listening,
        };
        let reporting = fresh(Some(vec![(1, 10)]));
        assert!(assistant_covers(&reporting, 1, 10, false));
        assert!(!assistant_covers(&reporting, 1, 11, true), "다른 채널에 앉아 있어도 양보 안 함");
        let idle = fresh(Some(vec![]));
        assert!(!assistant_covers(&idle, 1, 10, true), "채널에 있지만 듣지 않는 비서");
        let old = fresh(None);
        assert!(assistant_covers(&old, 1, 10, true), "예전 비서는 채널에 있으면 양보");
        assert!(!assistant_covers(&old, 1, 10, false));
        let stale = AssistantSeen {
            at: Instant::now() - LISTENING_TTL - Duration::from_secs(1),
            listening: Some(vec![(1, 10)]),
        };
        assert!(!assistant_covers(&stale, 1, 10, true), "소식이 끊기면 다시 듣는다");
    }

    #[test]
    fn listens_only_when_everything_lines_up() {
        assert_eq!(compute_live(all_on()), Live::Listening);
        assert_eq!(
            compute_live(LiveInputs::default()),
            Live::Off,
            "기본은 꺼짐"
        );
        let cases = [
            (
                LiveInputs {
                    guild_direct: false,
                    ..all_on()
                },
                Live::Off,
            ),
            (
                LiveInputs {
                    global_allowed: false,
                    ..all_on()
                },
                Live::GlobalOff,
            ),
            (
                LiveInputs {
                    bot_in_voice: false,
                    ..all_on()
                },
                Live::NotConnected,
            ),
            (
                LiveInputs {
                    connection_ready: false,
                    ..all_on()
                },
                Live::NextJoin,
            ),
            (
                LiveInputs {
                    assistant_in_channel: true,
                    ..all_on()
                },
                Live::Yielding,
            ),
            (
                LiveInputs {
                    stt_usable: false,
                    ..all_on()
                },
                Live::SttDown,
            ),
        ];
        for (inputs, expected) in cases {
            assert_eq!(compute_live(inputs), expected, "{inputs:?}");
        }
        // 비서가 있으면 받아쓰기 서버가 죽어 있어도 「양보」가 먼저 보인다(그쪽이 처리 중).
        let both = LiveInputs {
            assistant_in_channel: true,
            stt_usable: false,
            ..all_on()
        };
        assert_eq!(compute_live(both), Live::Yielding);
    }

    #[test]
    fn assistants_expire() {
        let ids = || live_assistants().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        note_assistant(4242, Some(&[(1, 2)]));
        assert!(ids().contains(&4242));
        assistants().lock().unwrap().insert(
            4243,
            AssistantSeen {
                at: Instant::now() - ASSISTANT_TTL - Duration::from_secs(1),
                listening: None,
            },
        );
        assert!(!ids().contains(&4243));
    }
}
