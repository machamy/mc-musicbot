//! 여러 곡 고르기의 대화 — 목록을 보여 주고 확인받아 담기, 바로 담고 한 번에 빼기.
//!
//! 무엇을 고를지는 [`crate::song_infer::pick`], 말 읽기는 [`super::picking`] 이 하고 여기는 사람과 주고받는 부분이다.
//!
//! - 목록([`List`])은 (서버, 사람)마다 하나이고 메모리에만 있다. [`LIST_TTL`] 동안 답이 없으면 담지 않고 닫는다.
//! - 확인은 버튼(`mbrc:…`)과 말·멘션 모두 [`Desk::claim`] 을 지난다. 집어 간 목록은 끝날 때까지 다른 확인이 집을 수
//!   없어서 두 번 눌러도 한 번만 담긴다.
//! - 담을 때는 **보여 준 바로 그 영상**을 [`admit_many`] 로 담는다. 권한·채널·한도는 그때 다시 본다.
//! - 로그에는 곡 수와 걸린 시간만 남긴다. 부탁한 말은 목록이 닫히면 버린다.

use super::picking::{self, Answer, Pick};
use super::*;
use crate::media::ytdlp::{SearchHit, VideoDates, YtDlp};
use crate::models::{GuildPlayerState, TrackRef};
use crate::remote::{ChartCategory, ChartDef, RemoteGuildSettings};
use crate::song_infer::pick::{
    Around, Chosen, DEFAULT_COUNT, Find, MAX_COUNT, Notes, PICK_LIMIT, Picked, Scope, Sources, Want,
};
use crate::web::voice_api::{Batch, Many, admit_many, legacy_allow_path, legacy_users_in, queue_error};
use futures_util::future::BoxFuture;
use serenity::all::{
    ButtonStyle, ChannelId, ComponentInteraction, ComponentInteractionDataKind, Context, CreateActionRow,
    CreateAllowedMentions, CreateButton, CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage,
    CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, EditMessage, MessageId,
};

/// 버튼 id 앞머리.
pub const BUTTON: &str = "mbrc:";
/// 답을 기다리는 시간. 다시 고르거나 못 담았으면 그때부터 다시 센다.
const LIST_TTL: Duration = Duration::from_secs(5 * 60);
/// 담는 중이라고 표시된 채 이만큼 지나면(그 일이 죽었으면) 치운다.
const STUCK: Duration = Duration::from_secs(3 * 60);
/// 「방금 담은 곡 빼기」를 받는 시간.
const UNDO_TTL: Duration = Duration::from_secs(30 * 60);
/// 끝난 목록에 늦게 답하면 끝났다고 알려 주는 시간.
const LATE_ANSWER: Duration = Duration::from_secs(3 * 60);
/// 「다른 곡으로」를 받는 횟수.
const MAX_ROUNDS: u32 = 5;
/// 다시 고르지 않을 최근 곡 수.
const RECENT: usize = 40;

const GONE: &str = "이 목록은 끝났어요. 「신나는 노래 추천해줘」처럼 다시 불러 주세요.";
const NOT_YOURS: &str = "이 목록을 부탁한 사람만 고를 수 있어요.";
const WORKING: &str = "지금 그 목록을 처리하고 있어요. 잠시만 기다려 주세요.";
const SEARCHING: &str = "🔎 노래를 고르는 중이에요… 유튜브에서 하나씩 확인하느라 1분까지 걸릴 수 있어요.";
const AI_OFF: &str =
    "여러 곡 고르기는 서버 관리 콘솔의 「AI로 곡 알아듣기」가 켜져 있어야 해요. 곡 이름을 하나씩 부르면 담을 수 있어요.";
const AI_SPENT: &str = "오늘은 AI로 곡을 고를 수 있는 횟수를 다 썼어요. 곡 이름을 하나씩 부르면 담을 수 있어요.";
const FAILED: &str = "지금은 여러 곡을 고르지 못했어요. 잠시 뒤에 다시 불러 주세요.";
const NOT_MUSIC: &str = "저는 노래만 고를 수 있어요. 「신나는 노래 추천해줘」처럼 불러 주세요.";

/// (서버, 사람).
type Key = (u64, u64);
/// 글이 있는 (채널, 글).
type Spot = (u64, u64);

// ───────────────────────── 책상 ─────────────────────────

/// 확인을 기다리는 목록 하나.
#[derive(Debug, Clone)]
struct List {
    token: String,
    songs: Vec<Chosen>,
    about: String,
    /// 목록 아래 붙일 말(모자란 까닭, 상한).
    notes: Vec<String>,
    /// 다시 고를 때 쓸 부탁.
    words: String,
    count: usize,
    typed: bool,
    /// 이 부탁에서 지금까지 보여 준 곡.
    shown: Vec<TrackRef>,
    /// 메뉴에서 고른 자리(0부터).
    chosen: Vec<usize>,
    at: Option<Spot>,
    until: Instant,
    rounds: u32,
    /// 멘션으로 부탁했다(음성이면 거짓).
    mention: bool,
    /// 누가 집어 갔다(담는 중·다시 고르는 중).
    busy: bool,
}

/// 담은 뒤 「방금 담은 곡 빼기」에 쓸 것.
#[derive(Debug, Clone)]
struct Added {
    key: Key,
    items: Vec<String>,
    mention: bool,
    until: Instant,
}

#[derive(Debug, PartialEq, Eq)]
enum Miss {
    Gone,
    Busy,
    NotYours,
}

impl Miss {
    fn text(&self) -> &'static str {
        match self {
            Self::Gone => GONE,
            Self::Busy => WORKING,
            Self::NotYours => NOT_YOURS,
        }
    }
}

/// 때가 된 목록을 어떻게 했나.
#[derive(Debug)]
enum Expiry {
    Closed(Box<List>),
    /// 아직 때가 아니거나 누가 쓰는 중이다.
    Later,
    Gone,
}

#[derive(Default)]
pub(super) struct Desk(Mutex<Shelf>);

#[derive(Default)]
struct Shelf {
    lists: HashMap<Key, List>,
    added: HashMap<String, Added>,
    /// 방금 끝난 목록 — 늦은 답에 까닭을 말해 준다.
    ended: HashMap<Key, Instant>,
}

impl Shelf {
    fn close(&mut self, key: Key, now: Instant) -> Option<List> {
        self.ended.retain(|_, at| now.duration_since(*at) < LATE_ANSWER);
        let list = self.lists.remove(&key)?;
        self.ended.insert(key, now);
        Some(list)
    }

    fn mine(&mut self, key: Key, token: &str) -> Option<&mut List> {
        self.lists.get_mut(&key).filter(|list| list.token == token)
    }
}

impl Desk {
    /// 새 목록을 올린다. 그 사람의 앞 목록은 닫고 돌려준다.
    fn put(&self, key: Key, list: List) -> Option<List> {
        self.0.lock().unwrap().lists.insert(key, list)
    }

    fn placed(&self, key: Key, token: &str, at: Spot) {
        if let Some(list) = self.0.lock().unwrap().mine(key, token) {
            list.at = Some(at);
        }
    }

    /// 이 사람이 답할 목록이 있나.
    pub(super) fn waiting(&self, key: Key) -> bool {
        self.0.lock().unwrap().lists.contains_key(&key)
    }

    /// 방금 끝난 목록에 하는 늦은 답인가. 「다른 노래 틀어줘」는 목록이 없으면 그냥 새 부탁이다.
    pub(super) fn too_late(&self, key: Key, answer: &Answer) -> bool {
        *answer != Answer::Other
            && self.0.lock().unwrap().ended.get(&key).is_some_and(|at| at.elapsed() < LATE_ANSWER)
    }

    /// 누른 버튼의 목록이 이 사람 것인가.
    fn check(&self, key: Key, token: &str) -> Result<(), Miss> {
        let shelf = self.0.lock().unwrap();
        match shelf.lists.iter().find(|(_, list)| list.token == token) {
            Some((owner, _)) if *owner == key => Ok(()),
            Some(_) => Err(Miss::NotYours),
            None => Err(Miss::Gone),
        }
    }

    /// 메뉴에서 고른 곡을 적어 둔다.
    fn choose(&self, key: Key, token: &str, mut chosen: Vec<usize>) -> Result<List, Miss> {
        let mut shelf = self.0.lock().unwrap();
        let list = shelf.mine(key, token).ok_or(Miss::Gone)?;
        if list.busy {
            return Err(Miss::Busy);
        }
        chosen.retain(|place| *place < list.songs.len());
        chosen.sort_unstable();
        chosen.dedup();
        list.chosen = chosen;
        Ok(list.clone())
    }

    /// 목록을 집는다. 한 번에 한 사람(한 번의 누름)만 집을 수 있다. 끝나면 [`Self::finish`] 나 [`Self::release`].
    fn claim(&self, key: Key, token: Option<&str>, now: Instant) -> Result<List, Miss> {
        let mut shelf = self.0.lock().unwrap();
        let list = shelf
            .lists
            .get_mut(&key)
            .filter(|list| token.is_none_or(|token| list.token == token))
            .ok_or(Miss::Gone)?;
        if list.busy {
            return Err(Miss::Busy);
        }
        // 닫는 일꾼이 조금 늦어도 때가 지난 목록은 담지 않는다.
        if now >= list.until {
            return Err(Miss::Gone);
        }
        list.busy = true;
        Ok(list.clone())
    }

    /// 담지 못했다 — 목록을 다시 열어 둔다.
    fn release(&self, key: Key, token: &str, now: Instant) {
        if let Some(list) = self.0.lock().unwrap().mine(key, token) {
            list.busy = false;
            list.until = now + LIST_TTL;
        }
    }

    fn finish(&self, key: Key, token: &str, now: Instant) {
        let mut shelf = self.0.lock().unwrap();
        if shelf.mine(key, token).is_some() {
            shelf.close(key, now);
        }
    }

    /// 다시 고른 목록으로 바꾸려고 앞 목록을 치운다. 그사이 새 목록이 올라와 있으면 거짓.
    fn swap(&self, key: Key, token: &str) -> bool {
        let mut shelf = self.0.lock().unwrap();
        shelf.mine(key, token).is_some() && shelf.lists.remove(&key).is_some()
    }

    fn until(&self, key: Key, token: &str) -> Option<Instant> {
        self.0.lock().unwrap().mine(key, token).map(|list| list.until)
    }

    fn expire(&self, key: Key, token: &str, now: Instant) -> Expiry {
        let mut shelf = self.0.lock().unwrap();
        let Some(list) = shelf.mine(key, token) else {
            return Expiry::Gone;
        };
        if now < list.until || (list.busy && now < list.until + STUCK) {
            return Expiry::Later;
        }
        shelf.close(key, now).map_or(Expiry::Gone, |list| Expiry::Closed(Box::new(list)))
    }

    fn remember(&self, added: Added) -> String {
        let token = new_token();
        let mut shelf = self.0.lock().unwrap();
        let now = Instant::now();
        shelf.added.retain(|_, added| now < added.until);
        shelf.added.insert(token.clone(), added);
        token
    }

    /// 뺄 곡을 집는다 — 두 번 눌러도 한 번만.
    fn take_added(&self, key: Key, token: &str, now: Instant) -> Result<Added, Miss> {
        let mut shelf = self.0.lock().unwrap();
        let added = shelf.added.get(token).ok_or(Miss::Gone)?;
        if added.key != key {
            return Err(Miss::NotYours);
        }
        if now >= added.until {
            return Err(Miss::Gone);
        }
        shelf.added.remove(token).ok_or(Miss::Gone)
    }
}

fn new_token() -> String {
    format!("{:016x}", rand::random::<u64>())
}

// ───────────────────────── 곡을 찾아오는 곳 ─────────────────────────

struct Finder {
    state: Arc<WebState>,
    guild_id: u64,
    ytdlp: YtDlp,
    charts: Vec<ChartDef>,
    max_seconds: i32,
}

impl Sources for Finder {
    fn find<'a>(&'a self, find: &'a Find) -> BoxFuture<'a, Vec<SearchHit>> {
        Box::pin(self.ytdlp.search_dated(&find.query, find.count, find.by_views, find.this_year))
    }

    fn dates<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, HashMap<String, VideoDates>> {
        Box::pin(self.ytdlp.video_dates(ids))
    }

    fn chart<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Vec<TrackRef>> {
        Box::pin(async move {
            let Some(chart) = self.charts.iter().find(|chart| chart.name == name) else {
                return Vec::new();
            };
            match crate::web::remote::fetch_chart_tracks(&self.state, self.guild_id, chart, false).await {
                Ok(snapshot) => snapshot.tracks,
                // 새로 받지 못하면 지난 차트라도 쓴다.
                Err(_) => {
                    self.state.app.remote.chart_cache(chart.id).map(|snapshot| snapshot.tracks).unwrap_or_default()
                }
            }
        })
    }

    fn barred(&self, track: &TrackRef) -> bool {
        self.state.app.blacklist.is_blocked(self.guild_id, track)
            || crate::web::remote::track_too_long(self.max_seconds, track)
    }
}

/// 고르는 데 쓸 차트 — 바깥 인기 차트만. 우리 통계 차트는 최근에 튼 곡이라 고를 것이 없다.
fn useful(chart: &ChartDef) -> bool {
    chart.enabled
        && !chart.is_internal()
        && matches!(
            chart.category,
            ChartCategory::Popular
                | ChartCategory::Region
                | ChartCategory::KoreaGenre
                | ChartCategory::JapanGenre
                | ChartCategory::Genre
        )
}

fn around(
    player: &GuildPlayerState,
    history: impl IntoIterator<Item = TrackRef>,
    shown: Vec<TrackRef>,
    charts: &[ChartDef],
    max_minutes: u32,
) -> Around {
    let mut seen = HashSet::new();
    Around {
        recent: player
            .recent_tracks
            .iter()
            .cloned()
            .chain(history)
            .filter(|track| seen.insert(track.content_id.clone()))
            .take(RECENT)
            .collect(),
        queue: player.current_item.iter().chain(&player.upcoming).map(|item| item.track.clone()).collect(),
        shown,
        charts: charts.iter().map(|chart| chart.name.clone()).collect(),
        max_minutes,
    }
}

// ───────────────────────── 글 ─────────────────────────

/// 링크 글 안에 넣을 곡 이름 — 꾸밈 글자가 목록을 깨지 않게.
fn plain_title(track: &TrackRef) -> String {
    plain_text(track.display_title())
}

pub(super) fn plain_text(title: &str) -> String {
    let title = unmarked(title);
    if title.chars().count() > 50 {
        format!("{}…", title.chars().take(49).collect::<String>())
    } else {
        title
    }
}

/// 꾸밈 글자를 뗀 한 줄.
fn unmarked(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| match c {
            '[' | '{' => '(',
            ']' | '}' => ')',
            '`' | '*' | '~' | '|' | '\\' | '<' | '>' => ' ',
            '_' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 「1.2억」, 「88만」, 「9,300」 — 한눈에 보이는 만큼만.
fn views_text(views: u64) -> String {
    match views {
        100_000_000.. => format!("{:.1}억", (views / 10_000_000) as f64 / 10.0),
        10_000.. => format!("{}만", views / 10_000),
        1_000.. => format!("{},{:03}", views / 1_000, views % 1_000),
        _ => views.to_string(),
    }
}

/// 곡마다 길이·조회수(차트에서 골랐으면 순위)·나온 해.
fn song_lines<'a>(songs: impl IntoIterator<Item = &'a Chosen>) -> String {
    songs
        .into_iter()
        .enumerate()
        .map(|(place, song)| {
            let length = song.track.duration.map(|length| {
                let seconds = length.as_secs_f64().round() as u64;
                format!("{}:{:02}", seconds / 60, seconds % 60)
            });
            let heard = match (song.views, song.chart) {
                (Some(views), _) => Some(format!("조회수 {}", views_text(views))),
                (None, Some(place)) => Some(format!("인기 차트 {place}위")),
                (None, None) => None,
            };
            let facts: String =
                [length, heard, song.when.clone()].into_iter().flatten().map(|fact| format!(" · {fact}")).collect();
            format!("{}. [{}](<{}>){facts}\n", place + 1, plain_title(&song.track), song.track.source_url)
        })
        .collect()
}

fn note_lines(notes: &[String]) -> String {
    notes.iter().map(|note| format!("⚠ {note}\n")).collect()
}

/// 음성으로 부탁한 목록에는 누구 것인지 적는다. 멘션은 그 글에 답장이라 알 수 있다.
fn whose(user_id: u64, mention: bool) -> String {
    if mention { String::new() } else { format!("<@{user_id}> ") }
}

fn list_text(user_id: u64, list: &List) -> String {
    let about = plain_text(if list.about.is_empty() { "이런 곡을 골랐어요" } else { list.about.trim_end_matches('.') });
    format!(
        "🎶 {}{about}. 담을까요?\n{}{}-# 5분 안에 골라 주세요. 버튼 대신 「다 넣어줘」, 「1번 3번만」, 「다른 걸로」, 「취소」라고 불러도 돼요.",
        whose(user_id, list.mention),
        song_lines(&list.songs),
        note_lines(&list.notes),
    )
}

fn list_rows(list: &List) -> Vec<CreateActionRow> {
    let id = |what: &str| format!("{BUTTON}{what}:{}", list.token);
    let options = list
        .songs
        .iter()
        .enumerate()
        .map(|(place, song)| {
            CreateSelectMenuOption::new(format!("{}. {}", place + 1, plain_title(&song.track)), place.to_string())
                .default_selection(list.chosen.contains(&place))
        })
        .collect();
    let button = |what: &str, label: String, style| CreateButton::new(id(what)).label(label).style(style);
    let some = if list.chosen.is_empty() {
        "고른 곡만 담기".into()
    } else {
        format!("고른 {}곡만 담기", list.chosen.len())
    };
    vec![
        CreateActionRow::SelectMenu(
            CreateSelectMenu::new(id("sel"), CreateSelectMenuKind::String { options })
                .placeholder("담을 곡 고르기")
                .min_values(0)
                .max_values(list.songs.len() as u8),
        ),
        CreateActionRow::Buttons(vec![
            button("all", "모두 담기".into(), ButtonStyle::Success),
            button("some", some, ButtonStyle::Primary),
            button("other", "다른 곡으로".into(), ButtonStyle::Secondary),
            button("no", "취소".into(), ButtonStyle::Secondary),
        ]),
    ]
}

fn undo_rows(token: &str) -> Vec<CreateActionRow> {
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(format!("{BUTTON}undo:{token}")).label("방금 담은 곡 빼기").style(ButtonStyle::Secondary),
    ])]
}

/// 닫힌 목록 — 무엇을 보여 줬는지는 남기고 버튼만 뗀다.
fn closed_text(why: &str, list: &List) -> String {
    format!("{why}\n{}", song_lines(&list.songs))
}

/// 못 담은 곡이 몇 곡이고 왜인지. 같은 까닭은 한 줄로.
fn missed_notes(missed: &[(usize, VoiceError)]) -> Vec<String> {
    let mut reasons: Vec<(String, usize)> = Vec::new();
    for (_, error) in missed {
        let why = match error {
            VoiceError::Duplicate => "이미 나오고 있거나 대기열에 있어요.".to_string(),
            // 차단 규칙에는 사람이 적은 글자가 그대로 들어 있다.
            VoiceError::Blocked(why) => unmarked(why),
            other => other.message(),
        };
        match reasons.iter_mut().find(|(known, _)| *known == why) {
            Some((_, count)) => *count += 1,
            None => reasons.push((why, 1)),
        }
    }
    reasons.into_iter().map(|(why, count)| format!("{count}곡은 못 담았어요: {why}")).collect()
}

/// 말한 수 → (고를 수, 상한 때문에 줄었으면 그 말).
fn wanted_count(asked: Option<usize>) -> (usize, Option<String>) {
    match asked {
        None | Some(0) => (DEFAULT_COUNT, None),
        Some(count) if count > MAX_COUNT => {
            (MAX_COUNT, Some(format!("한 번에 {MAX_COUNT}곡까지 고를 수 있어서 {MAX_COUNT}곡으로 줄였어요.")))
        }
        Some(count) => (count, None),
    }
}

/// 「최근 음성 요청」의 AI 칸 — 수와 시간만.
fn trace(notes: &Notes) -> Value {
    json!({
        "mode": "many",
        "finds": notes.finds,
        "found": notes.found,
        "kept": notes.kept,
        "unproven": notes.unproven,
        "low": notes.low,
        "calls": notes.calls,
        "costUsd": notes.usage.cost_usd(),
        "elapsedMs": notes.took.as_millis() as u64,
    })
}

// ───────────────────────── 흐름 ─────────────────────────

/// 여러 곡 부탁 하나.
pub(super) struct PickAsk {
    pub pick: Pick,
    /// 호출어 뒤 말(곡 이름이었을 때 한 곡 찾기로 넘긴다).
    pub heard: String,
    /// 곡 이름이었을 때 다시 받아쓸 소리와 자리(음성만).
    pub title: Option<(Vec<i16>, (usize, usize))>,
    /// 「담아줘」 없이 부른 말이다(「미쿠 노래 5곡」).
    pub bare: bool,
    pub began: Instant,
}

/// 목록에 한 답이 온 길.
struct Turn<'a> {
    session: &'a Arc<Session>,
    job: &'a JobMeta,
    /// 버튼을 눌렀다 — 답은 그 목록 글을 고치는 것으로 한다.
    press: bool,
}

impl Hub {
    /// 여러 곡 부탁 — 고른 뒤 목록을 보여 주거나(추천) 바로 담는다.
    pub(super) async fn pick(self: &Arc<Self>, session: &Arc<Session>, job: &JobMeta, ask: PickAsk) {
        if !self.still_valid(session, job) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            job.set("result", json!({ "kind": "dropped", "why": "받아쓰는 사이 끄기·퇴장·채널 이동" }));
            return self.answer_chat(job, MOVED).await;
        }
        let PickAsk { pick, heard, title, bare, began } = ask;
        // 말로 「별 다섯 개」라고만 했으면 곡인지 잡담인지 알 때까지 아무 말도 하지 않는다.
        let quiet = bare && job.chat.is_none() && pick.whole.is_some();
        let app = &self.state.app;
        let (guild_id, user_id) = (job.guild_id, job.user_id);
        let mention = job.chat.is_some();
        let turn = Turn { session, job, press: false };
        let settings = app.remote.load_guild_settings(guild_id);
        let policy = VoicePolicy::shared();
        let claimed = format!("{} {} {:?}", if pick.ask { "추천" } else { "여러 곡" }, pick.words, pick.count);
        let origin = if mention { Origin::Mention } else { Origin::Direct };
        let claim = match policy.begin(guild_id, user_id, origin, &claimed, Instant::now()) {
            Ok(claim) => claim,
            Err(error) if quiet => return job.set("result", json!({ "kind": "dropped", "why": error.message() })),
            Err(error) => return self.pick_refused(&turn, &error).await,
        };
        let player = app.player.get_state(guild_id).await;
        let (mut count, capped) = wanted_count(pick.count);
        let mut notes: Vec<String> = capped.into_iter().collect();
        if !pick.ask {
            // 다 채운 사람이면 찾느라 기다리게 하지 않는다.
            match crate::web::remote::queue_room(&player, user_id, &settings) {
                Ok(room) if room < count => {
                    notes.push(format!("대기열 제한 때문에 {room}곡만 더 담을 수 있어서 {room}곡만 골랐어요."));
                    count = room;
                }
                Ok(_) => {}
                Err(full) => {
                    policy.release_recent(guild_id, user_id, claim);
                    let error = queue_error(full);
                    if quiet {
                        return job.set("result", json!({ "kind": "dropped", "why": error.message() }));
                    }
                    return self.pick_refused(&turn, &error).await;
                }
            }
        }
        let host = AppVoiceHost { state: self.state.clone(), mention };
        let bot_before = host.bot_channel(guild_id).await;
        if let Err(why) = self.can_pick(guild_id, &settings) {
            policy.take_back(guild_id, user_id, claim);
            // 곡 이름일 수도 있는 말이면 예전처럼 한 곡을 찾는다.
            return match pick.whole {
                Some(whole) => self.one_song(&turn, whole, heard, title, bare).await,
                None => self.tell(&turn, "hint", why).await,
            };
        }
        let want = Want {
            scope: Scope::read(&pick.words, picking::today()),
            words: pick.words.clone(),
            count,
            whole: pick.whole.clone(),
            typed: mention,
            today: picking::today(),
        };
        let early: Mutex<Option<Spot>> = Mutex::new(None);
        let picked = with_late_notice(
            self.find_songs(job, &want, &player, Vec::new(), &settings, began + PICK_LIMIT),
            began + FINDING_NOTICE_AFTER,
            async {
                if quiet {
                    return;
                }
                self.say_to(job, "고르고 있어요. 조금만 기다려 주세요.");
                let spot = self.post(job, SEARCHING, Vec::new()).await;
                *early.lock().unwrap() = spot;
            },
        )
        .await;
        let early = early.into_inner().unwrap();
        let (songs, about) = match picked {
            Picked::Songs { songs, about, short } => {
                notes.extend(short);
                (songs, about)
            }
            Picked::OneSong | Picked::Failed if pick.whole.is_some() => {
                policy.take_back(guild_id, user_id, claim);
                self.erase(early).await;
                return self.one_song(&turn, pick.whole.unwrap_or_default(), heard, title, bare).await;
            }
            other => {
                policy.release_recent(guild_id, user_id, claim);
                let (kind, why) = match other {
                    Picked::NotMusic => ("hint", NOT_MUSIC.to_string()),
                    Picked::Nothing(why) => ("not_found", why),
                    _ => ("error", FAILED.to_string()),
                };
                if quiet {
                    policy.forgive(guild_id, user_id);
                    return job.set("result", json!({ "kind": "dropped", "why": why }));
                }
                job.set("result", json!({ "kind": kind, "why": why }));
                self.say_to(job, &why);
                let text = format!("🔎 {}{why}", whose(user_id, mention));
                self.show(job, early, &text, Vec::new()).await;
                return;
            }
        };
        if pick.ask {
            let list = List {
                token: new_token(),
                shown: songs.iter().map(|song| song.track.clone()).collect(),
                songs,
                about,
                notes,
                words: pick.words,
                count,
                typed: mention,
                chosen: Vec::new(),
                at: None,
                until: Instant::now() + LIST_TTL,
                rounds: 0,
                mention,
                busy: false,
            };
            return self.offer(job, early, list).await;
        }
        let may_join = mention && bot_before.is_none();
        match self.put_in(&turn, &songs, mention, may_join).await {
            Ok(many) if !many.queued.is_empty() => {
                self.report_added(&turn, early, false, mention, &about, &songs, many, notes).await;
            }
            Ok(many) => {
                policy.release_recent(guild_id, user_id, claim);
                self.not_added(job, early, &missed_notes(&many.missed).join(" ")).await;
            }
            Err(error) => {
                policy.release_recent(guild_id, user_id, claim);
                let why = if mention { mention::reason(&error) } else { error.message() };
                self.not_added(job, early, &why).await;
            }
        }
    }

    /// AI 를 쓸 수 있나. 하루 횟수도 여기서 뗀다.
    fn can_pick(&self, guild_id: u64, settings: &RemoteGuildSettings) -> Result<(), &'static str> {
        let app = &self.state.app;
        if !app.song_infer.is_enabled() || !settings.voice_smart_search {
            return Err(AI_OFF);
        }
        if !app.song_infer.take_budget(crate::song_infer::Work::Song, guild_id, chrono::Utc::now().timestamp().div_euclid(86_400)) {
            app.log.info("SongInfer", &format!("여러 곡 고르기: 오늘 호출 상한에 닿음 (guild {guild_id})"));
            return Err(AI_SPENT);
        }
        Ok(())
    }

    async fn find_songs(
        &self,
        job: &JobMeta,
        want: &Want,
        player: &GuildPlayerState,
        shown: Vec<TrackRef>,
        settings: &RemoteGuildSettings,
        deadline: Instant,
    ) -> Picked {
        let app = &self.state.app;
        let guild_id = job.guild_id;
        let charts: Vec<ChartDef> = app.remote.list_charts(guild_id).into_iter().filter(useful).collect();
        let history = app.remote.list_recent(guild_id, RECENT * 2).into_iter().map(|recent| recent.track);
        let around = around(player, history, shown, &charts, settings.voice_max_minutes);
        let finder = Finder {
            state: self.state.clone(),
            guild_id,
            ytdlp: app.ytdlp(),
            charts,
            max_seconds: settings.max_track_seconds,
        };
        let (picked, notes) = app.song_infer.pick(want, &around, &finder, deadline).await;
        app.log.info("SongInfer", &notes.line());
        job.set("ai", trace(&notes));
        picked
    }

    /// 곡 이름이었다 — 한 곡 찾기로.
    async fn one_song(
        self: &Arc<Self>,
        turn: &Turn<'_>,
        query: String,
        heard: String,
        title: Option<(Vec<i16>, (usize, usize))>,
        bare: bool,
    ) {
        let began = Instant::now();
        let deadline = began + crate::song_infer::WHOLE_LIMIT;
        self.play(turn.session, turn.job, PlayAsk { query, heard, title, now: false, bare, began, deadline }).await;
    }

    async fn offer(self: &Arc<Self>, job: &JobMeta, spot: Option<Spot>, list: List) {
        let key = (job.guild_id, job.user_id);
        let (token, count) = (list.token.clone(), list.songs.len());
        let (text, rows) = (list_text(job.user_id, &list), list_rows(&list));
        // 올리자마자 누를 수 있어 먼저 적어 둔다.
        if let Some(old) = self.desk.put(key, list) {
            self.change(old.at, &closed_text("새로 고른 목록이 있어서 이 목록은 닫았어요.", &old), Vec::new()).await;
        }
        let Some(at) = self.show(job, spot, &text, rows).await else {
            self.desk.finish(key, &token, Instant::now());
            job.set("result", json!({ "kind": "error", "why": "채팅에 목록을 올리지 못했어요" }));
            return self.say_to(job, "채팅에 목록을 올리지 못했어요.");
        };
        self.desk.placed(key, &token, at);
        job.set("result", json!({ "kind": "listed", "count": count }));
        self.say_to(job, &format!("{count}곡 골라서 채팅에 적어 뒀어요."));
        let hub = self.clone();
        tokio::spawn(async move { hub.close_when_due(key, token).await });
    }

    /// 답이 없으면 담지 않고 닫는다.
    async fn close_when_due(self: Arc<Self>, key: Key, token: String) {
        while let Some(until) = self.desk.until(key, &token) {
            tokio::time::sleep_until(until.into()).await;
            match self.desk.expire(key, &token, Instant::now()) {
                Expiry::Closed(list) => {
                    self.change(list.at, &closed_text("⏰ 답이 없어서 담지 않고 닫았어요.", &list), Vec::new()).await;
                    return;
                }
                Expiry::Later => tokio::time::sleep(Duration::from_secs(5)).await,
                Expiry::Gone => return,
            }
        }
    }

    /// 말·멘션으로 온 대답. 부르기 전에 [`Desk::waiting`] 이나 [`Desk::too_late`] 를 본다.
    pub(super) async fn answer_list(self: &Arc<Self>, session: &Arc<Session>, job: &JobMeta, answer: Answer) {
        let turn = Turn { session, job, press: false };
        // 목록을 닫는 데는 음성 채널이 필요 없다.
        if answer != Answer::Cancel && !self.still_valid(session, job) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            job.set("result", json!({ "kind": "dropped", "why": "받아쓰는 사이 끄기·퇴장·채널 이동" }));
            return self.answer_chat(job, MOVED).await;
        }
        let key = (job.guild_id, job.user_id);
        let list = match self.desk.claim(key, None, Instant::now()) {
            Ok(list) => list,
            Err(miss) => return self.tell(&turn, "hint", miss.text()).await,
        };
        match &answer {
            Answer::Cancel => {
                self.cancel(key, &list).await;
                self.tell(&turn, "done", "목록을 닫았어요. 담지 않았어요.").await;
            }
            Answer::Other => self.again(&turn, list).await,
            _ => match answer.places(list.songs.len()) {
                Ok(places) => self.confirm(&turn, list, places).await,
                Err(why) => {
                    self.desk.release(key, &list.token, Instant::now());
                    self.tell(&turn, "hint", &why).await;
                }
            },
        }
    }

    async fn cancel(&self, key: Key, list: &List) {
        self.desk.finish(key, &list.token, Instant::now());
        self.change(list.at, &closed_text("취소했어요. 담지 않았어요.", list), Vec::new()).await;
    }

    /// 집어 온 목록에서 `places` 를 담는다.
    async fn confirm(self: &Arc<Self>, turn: &Turn<'_>, list: List, places: Vec<usize>) {
        let job = turn.job;
        let key = (job.guild_id, job.user_id);
        let songs: Vec<Chosen> = places.iter().filter_map(|place| list.songs.get(*place).cloned()).collect();
        let by_mention = list.mention || (job.chat.is_some() && !turn.press);
        let why = match self.put_in(turn, &songs, by_mention, job.chat.is_some()).await {
            Ok(many) if !many.queued.is_empty() => {
                self.desk.finish(key, &list.token, Instant::now());
                return self.report_added(turn, list.at, true, list.mention, &list.about, &songs, many, Vec::new()).await;
            }
            Ok(many) => missed_notes(&many.missed).join(" "),
            Err(error) if job.chat.is_some() => mention::reason(&error),
            Err(error) => error.message(),
        };
        self.reopen(turn, list, &why).await;
    }

    /// 담지도 다시 고르지도 못했다 — 목록을 그대로 다시 열고 까닭을 붙인다.
    async fn reopen(self: &Arc<Self>, turn: &Turn<'_>, mut list: List, why: &str) {
        let user_id = turn.job.user_id;
        self.desk.release((turn.job.guild_id, user_id), &list.token, Instant::now());
        list.notes = vec![why.to_string()];
        self.change(list.at, &list_text(user_id, &list), list_rows(&list)).await;
        if !turn.press {
            self.tell(turn, "error", why).await;
        }
    }

    /// 지금 이 사람이 있는 채널에 담는다. 권한·명령 그룹·채널·한도를 모두 지금 것으로 다시 본다.
    async fn put_in(
        self: &Arc<Self>,
        turn: &Turn<'_>,
        songs: &[Chosen],
        mention: bool,
        may_join: bool,
    ) -> Result<Many, VoiceError> {
        let job = turn.job;
        let host = AppVoiceHost { state: self.state.clone(), mention };
        // 멘션·버튼은 `/재생` 과 같은 명령 그룹을 따른다(한 곡 멘션과 같다).
        if mention {
            host.control_access(job.guild_id, job.user_id, "play")?;
        }
        if job.channel_id == 0 {
            return Err(VoiceError::NotInVoice);
        }
        let legacy = legacy_users_in(&legacy_allow_path(&self.state.app.config.data_root), job.guild_id);
        let live = {
            let (hub, session, job) = (self.clone(), turn.session.clone(), job.clone());
            move || hub.still_valid(&session, &job)
        };
        let tracks: Vec<TrackRef> = songs.iter().map(|song| song.track.clone()).collect();
        let batch = Batch {
            guild_id: job.guild_id,
            user_id: job.user_id,
            channel: job.channel_id,
            tracks: &tracks,
            // 말로 부탁한 목록은 버튼으로 골라도 직접 듣기가 켜져 있어야 담는다.
            origin: if mention { Origin::Mention } else { Origin::Direct },
            may_join,
        };
        admit_many(&VoicePolicy::shared(), &host, &legacy, batch, &live).await
    }

    /// 담은 목록과 「방금 담은 곡 빼기」.
    #[allow(clippy::too_many_arguments)]
    async fn report_added(
        self: &Arc<Self>,
        turn: &Turn<'_>,
        spot: Option<Spot>,
        from_list: bool,
        mention: bool,
        about: &str,
        songs: &[Chosen],
        many: Many,
        mut notes: Vec<String>,
    ) {
        let job = turn.job;
        let count = many.queued.len();
        turn.session.inner.lock().unwrap().counters.queued += count as u64;
        notes.extend(missed_notes(&many.missed));
        let token = self.desk.remember(Added {
            key: (job.guild_id, job.user_id),
            items: many.queued.iter().map(|(_, queued)| queued.item_id.clone()).collect(),
            mention,
            until: Instant::now() + UNDO_TTL,
        });
        let about = if about.is_empty() { String::new() } else { format!(" ({})", plain_text(about)) };
        let text = format!(
            "🎵 {}{count}곡 담았어요{about}\n{}{}",
            whose(job.user_id, mention),
            song_lines(many.queued.iter().filter_map(|(place, _)| songs.get(*place))),
            note_lines(&notes),
        );
        let at = self.show(job, spot, &text, undo_rows(&token)).await;
        // 위에 있던 목록을 고쳤으면 부른 글에도 답한다. 새로 단 답장이면 그것으로 됐다.
        if from_list && !turn.press && at == spot {
            self.answer_chat(job, &format!("🎵 {count}곡 담았어요. 담은 곡은 위 목록에 적어 뒀어요.")).await;
        }
        self.say_to(job, &format!("{count}곡 담았어요."));
        job.set("result", json!({ "kind": "queued_many", "count": count, "missed": many.missed.len() }));
        self.state.app.log.info("VoiceListen", &format!("Queued {count} songs of one request in guild {}.", job.guild_id));
    }

    /// 곡 이름만 듣고 담은 한 곡 — 잘못 담겼으면 부탁한 사람이 뺄 수 있게 버튼을 붙여 알린다.
    pub(super) async fn post_with_undo(self: &Arc<Self>, job: &JobMeta, text: &str, item_id: String) {
        let token = self.desk.remember(Added {
            key: (job.guild_id, job.user_id),
            items: vec![item_id],
            mention: job.chat.is_some(),
            until: Instant::now() + UNDO_TTL,
        });
        self.post(job, text, undo_rows(&token)).await;
    }

    async fn not_added(self: &Arc<Self>, job: &JobMeta, spot: Option<Spot>, why: &str) {
        job.set("result", json!({ "kind": "error", "why": why }));
        self.say_to(job, why);
        let text = format!("⚠ {}담지 못했어요. {why}", whose(job.user_id, job.chat.is_some()));
        self.show(job, spot, &text, Vec::new()).await;
    }

    /// 「다른 곡으로」 — 지금까지 보여 준 곡을 빼고 다시 고른다.
    async fn again(self: &Arc<Self>, turn: &Turn<'_>, list: List) {
        let job = turn.job;
        let (guild_id, user_id) = (job.guild_id, job.user_id);
        if list.rounds >= MAX_ROUNDS {
            let why = format!("다른 곡으로는 {MAX_ROUNDS}번까지만 바꿀 수 있어요. 조건을 바꿔 새로 불러 주세요.");
            return self.reopen(turn, list, &why).await;
        }
        let host = AppVoiceHost { state: self.state.clone(), mention: list.mention };
        let legacy = legacy_users_in(&legacy_allow_path(&self.state.app.config.data_root), guild_id);
        // 말로 부탁한 목록은 직접 듣기를 끄면 버튼으로도 다시 고르지 않는다([`Hub::put_in`] 과 같다).
        let by_mention = list.mention || (job.chat.is_some() && !turn.press);
        let on = if by_mention || host.direct_enabled(guild_id) { Ok(()) } else { Err(VoiceError::Disabled) };
        let allowed = on
            .and_then(|()| host.voice_allowed(guild_id, user_id, &legacy))
            .and_then(|()| host.check_access(guild_id, user_id))
            .and_then(|()| if list.mention { host.control_access(guild_id, user_id, "play") } else { Ok(()) });
        if let Err(error) = allowed {
            return self.reopen(turn, list, &mention::reason(&error)).await;
        }
        let Some(_seat) = self.finding.seat(guild_id) else {
            return self.reopen(turn, list, "먼저 부탁한 곡들을 아직 찾고 있어요. 잠시 뒤에 다시 해 주세요.").await;
        };
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        if let Err(why) = self.can_pick(guild_id, &settings) {
            return self.reopen(turn, list, why).await;
        }
        let player = self.state.app.player.get_state(guild_id).await;
        let today = picking::today();
        let want = Want {
            scope: Scope::read(&list.words, today),
            words: list.words.clone(),
            count: list.count,
            whole: None,
            typed: list.typed,
            today,
        };
        let began = Instant::now();
        let early: Mutex<Option<Spot>> = Mutex::new(None);
        let picked = with_late_notice(
            self.find_songs(job, &want, &player, list.shown.clone(), &settings, began + PICK_LIMIT),
            began + FINDING_NOTICE_AFTER,
            async {
                // 버튼은 누르자마자 그 목록에 「고르는 중」이라고 적었다.
                if !turn.press {
                    self.say_to(job, "다른 곡을 고르고 있어요.");
                    let spot = self.post(job, SEARCHING, Vec::new()).await;
                    *early.lock().unwrap() = spot;
                }
            },
        )
        .await;
        let early = early.into_inner().unwrap();
        let why = match picked {
            Picked::Songs { songs, about, short } => {
                let mut shown = list.shown.clone();
                shown.extend(songs.iter().map(|song| song.track.clone()));
                let next = List {
                    token: new_token(),
                    songs,
                    about,
                    notes: short.into_iter().collect(),
                    shown,
                    chosen: Vec::new(),
                    at: None,
                    until: Instant::now() + LIST_TTL,
                    rounds: list.rounds + 1,
                    busy: false,
                    ..list.clone()
                };
                // 그사이 새로 부탁했으면 그 목록이 이긴다.
                if !self.desk.swap((guild_id, user_id), &list.token) {
                    self.erase(early).await;
                    if turn.press {
                        self.change(list.at, &closed_text("새로 고른 목록이 있어서 이 목록은 닫았어요.", &list), Vec::new())
                            .await;
                    }
                    return;
                }
                if turn.press {
                    return self.offer(job, list.at, next).await;
                }
                self.change(list.at, &closed_text("다른 곡으로 다시 골라서 이 목록은 닫았어요.", &list), Vec::new()).await;
                return self.offer(job, early, next).await;
            }
            Picked::Nothing(_) => "보여 준 곡 말고는 조건에 맞는 곡을 더 찾지 못했어요.".to_string(),
            _ => FAILED.to_string(),
        };
        self.erase(early).await;
        self.reopen(turn, list, &why).await;
    }

    /// 짧은 답 한 줄(말·글).
    async fn tell(self: &Arc<Self>, turn: &Turn<'_>, kind: &str, text: &str) {
        turn.job.set("result", json!({ "kind": kind, "why": text }));
        self.say_to(turn.job, text);
        self.notice_user(turn.session, turn.job, text).await;
    }

    async fn pick_refused(self: &Arc<Self>, turn: &Turn<'_>, error: &VoiceError) {
        // 음성 비서가 같은 말을 이미 받았다 — 조용히.
        if turn.job.chat.is_none() && *error == VoiceError::RecentDuplicate {
            return turn.job.set("result", json!({ "kind": "dropped", "why": error.message() }));
        }
        let why = if turn.job.chat.is_some() { mention::reason(error) } else { error.message() };
        self.tell(turn, "error", &why).await;
    }

    // ───────── 채팅 글 ─────────

    /// 새 글. 멘션이면 부른 글에 답장, 음성이면 재생 안내 채널(없거나 막혔으면 음성 채널 채팅).
    async fn post(&self, job: &JobMeta, text: &str, rows: Vec<CreateActionRow>) -> Option<Spot> {
        let app = &self.state.app;
        let http = app.http.get()?;
        if let Some((channel, message)) = job.chat {
            let to = ChannelId::new(channel);
            return match to.send_message(http, mention::reply_to(to, message, text).components(rows)).await {
                Ok(sent) => Some((channel, sent.id.get())),
                Err(error) => {
                    app.log.warn("Mention", &format!("Could not post a song list in channel {channel} ({error})."));
                    None
                }
            };
        }
        for channel in notice_targets(app.announce_channel(job.guild_id), job.channel_id) {
            let message = CreateMessage::new()
                .content(text)
                .allowed_mentions(CreateAllowedMentions::new())
                .components(rows.clone());
            match ChannelId::new(channel).send_message(http, message).await {
                Ok(sent) => {
                    job.note_notice(Some(channel));
                    return Some((channel, sent.id.get()));
                }
                Err(error) => app.log.warn(
                    "VoiceListen",
                    &format!("Song list not posted in guild {} (channel {channel}: {error}).", job.guild_id),
                ),
            }
        }
        job.note_notice(None);
        None
    }

    /// 있던 글을 고친다. 지워졌거나 못 고치면 거짓.
    async fn change(&self, at: Option<Spot>, text: &str, rows: Vec<CreateActionRow>) -> bool {
        let (Some((channel, message)), Some(http)) = (at, self.state.app.http.get()) else {
            return false;
        };
        let edit = EditMessage::new().content(text).components(rows).allowed_mentions(CreateAllowedMentions::new());
        ChannelId::new(channel).edit_message(http, MessageId::new(message), edit).await.is_ok()
    }

    /// 있던 글을 고치고, 못 고치면 새로 올린다. 글이 있는 곳을 돌려준다.
    async fn show(&self, job: &JobMeta, at: Option<Spot>, text: &str, rows: Vec<CreateActionRow>) -> Option<Spot> {
        if self.change(at, text, rows.clone()).await {
            return at;
        }
        self.post(job, text, rows).await
    }

    async fn erase(&self, at: Option<Spot>) {
        if let (Some((channel, message)), Some(http)) = (at, self.state.app.http.get()) {
            let _ = ChannelId::new(channel).delete_message(http, MessageId::new(message)).await;
        }
    }
}

// ───────────────────────── 버튼 ─────────────────────────

async fn reject(ctx: &Context, comp: &ComponentInteraction, text: &str) {
    let answer = CreateInteractionResponseMessage::new().content(text).ephemeral(true);
    let _ = comp.create_response(&ctx.http, CreateInteractionResponse::Message(answer)).await;
}

/// 누른 목록 글을 바로 고친다(디스코드는 3초 안의 답만 받는다).
async fn redraw(ctx: &Context, comp: &ComponentInteraction, text: &str, rows: Vec<CreateActionRow>) {
    let message = CreateInteractionResponseMessage::new().content(text).components(rows);
    let _ = comp.create_response(&ctx.http, CreateInteractionResponse::UpdateMessage(message)).await;
}

/// `mbrc:` 버튼·메뉴. `ask` 는 앞머리 뒤(`all:<토큰>`).
pub async fn press(ctx: &Context, comp: &ComponentInteraction, guild_id: u64, ask: &str) {
    let Some(hub) = HUB.get() else {
        return reject(ctx, comp, switches::NOT_READY).await;
    };
    let Some((what, token)) = ask.split_once(':') else { return };
    let user_id = comp.user.id.get();
    let key = (guild_id, user_id);
    if what == "undo" {
        return hub.press_undo(ctx, comp, key, token).await;
    }
    if let Err(miss) = hub.desk.check(key, token) {
        return reject(ctx, comp, miss.text()).await;
    }
    if what == "sel" {
        let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind else { return };
        let chosen = values.iter().filter_map(|value| value.parse().ok()).collect();
        return match hub.desk.choose(key, token, chosen) {
            Ok(list) => redraw(ctx, comp, &list_text(user_id, &list), list_rows(&list)).await,
            Err(miss) => reject(ctx, comp, miss.text()).await,
        };
    }
    let mut list = match hub.desk.claim(key, Some(token), Instant::now()) {
        Ok(list) => list,
        Err(miss) => return reject(ctx, comp, miss.text()).await,
    };
    let at = (comp.channel_id.get(), comp.message.id.get());
    list.at = Some(at);
    let job = JobMeta {
        guild_id,
        generation: 0,
        user_id,
        channel_id: user_voice_channel(&hub.state.app, guild_id, user_id).unwrap_or(0),
        id: format!("mb-{:x}", rand::random::<u64>()),
        rec: Arc::default(),
        chat: Some(at),
    };
    let session = Arc::new(Session::new(guild_id, 0));
    let turn = Turn { session: &session, job: &job, press: true };
    match what {
        "no" => {
            hub.desk.finish(key, token, Instant::now());
            redraw(ctx, comp, &closed_text("취소했어요. 담지 않았어요.", &list), Vec::new()).await;
        }
        "other" => {
            redraw(ctx, comp, &closed_text("🔎 다른 곡을 고르는 중이에요… 1분까지 걸릴 수 있어요.", &list), Vec::new()).await;
            hub.again(&turn, list).await;
        }
        "some" if list.chosen.is_empty() => {
            hub.desk.release(key, token, Instant::now());
            reject(ctx, comp, "위 메뉴에서 담을 곡을 먼저 골라 주세요.").await;
        }
        "all" | "some" => {
            let places = if what == "all" { (0..list.songs.len()).collect() } else { list.chosen.clone() };
            redraw(ctx, comp, &closed_text("담는 중이에요…", &list), Vec::new()).await;
            hub.confirm(&turn, list, places).await;
        }
        _ => hub.desk.release(key, token, Instant::now()),
    }
}

/// 뺀 뒤의 말. 이미 다 튼 곡은 그대로 둔다. `stopped` 는 나오다 멈춘 곡.
fn undone_text(asked: usize, removed: &[String], stopped: Option<&str>) -> String {
    let left = asked.saturating_sub(removed.len() + usize::from(stopped.is_some()));
    if let Some(title) = stopped {
        let more = if removed.is_empty() { String::new() } else { format!(" 대기열에서도 {}곡을 뺐어요.", removed.len()) };
        let rest = if left == 0 { String::new() } else { format!(" 나머지 {left}곡은 이미 틀었거나 대기열에 없어요.") };
        let titles: String = removed.iter().map(|title| format!("- {title}\n")).collect();
        return format!("↩ 나오던 「{title}」 곡을 껐어요.{more}{rest}\n{titles}");
    }
    if removed.is_empty() {
        return "뺄 곡이 없어요. 담은 곡을 이미 다 틀었거나 누가 먼저 뺐어요.".into();
    }
    let titles: String = removed.iter().map(|title| format!("- {title}\n")).collect();
    let rest = if left == 0 { String::new() } else { format!(" 나머지 {left}곡은 이미 틀었거나 대기열에 없어서 그대로 뒀어요.") };
    format!("↩ 방금 담은 곡 중 {}곡을 대기열에서 뺐어요.{rest}\n{titles}", removed.len())
}

impl Hub {
    /// 「방금 담은 곡 빼기」 — 기다리는 것은 빼고, 지금 나오는 곡이 그 부탁으로 담은 것이면 끄고 다음 곡으로 넘어간다.
    async fn press_undo(self: &Arc<Self>, ctx: &Context, comp: &ComponentInteraction, key: Key, token: &str) {
        let (guild_id, user_id) = key;
        let host = AppVoiceHost { state: self.state.clone(), mention: true };
        if let Err(error) = host.check_approved(guild_id, user_id) {
            return reject(ctx, comp, &error.message()).await;
        }
        let added = match self.desk.take_added(key, token, Instant::now()) {
            Ok(added) => added,
            Err(Miss::NotYours) => return reject(ctx, comp, "이 곡들을 담은 사람만 뺄 수 있어요.").await,
            Err(_) => return reject(ctx, comp, "이미 뺐거나 시간이 지나서 한꺼번에 뺄 수 없어요.").await,
        };
        let _ = comp.create_response(&ctx.http, CreateInteractionResponse::Acknowledge).await;
        let app = &self.state.app;
        let undo = app.player.undo_request(guild_id, &added.items, user_id);
        let crate::player::manager::Undone { removed, stopped } = app.coordinator.swap(app, guild_id, undo).await;
        let titles: Vec<String> = removed.iter().map(|item| plain_title(&item.track)).collect();
        let name = host.display_name_of(guild_id, user_id);
        for item in removed.iter().chain(&stopped) {
            crate::web::remote::audit_ok_as(
                &self.state,
                guild_id,
                user_id,
                &name,
                "queue.remove",
                Some(item.track.display_title()),
                Some(if added.mention { "mention" } else { "voice" }),
            );
        }
        // 소리는 이미 끊겼다 — 글을 고치기 전에 다음 곡부터 맞춘다.
        if stopped.is_some() {
            crate::commands::handlers::settle_manual_skip(app, guild_id).await;
        } else if !removed.is_empty() {
            app.coordinator.sync_guild(app, guild_id).await;
        }
        if stopped.is_some() || !removed.is_empty() {
            crate::web::remote::broadcast_queue(&self.state, guild_id).await;
        }
        let off = stopped.as_ref().map(|item| plain_title(&item.track));
        let at = Some((comp.channel_id.get(), comp.message.id.get()));
        self.change(at, &undone_text(added.items.len(), &titles, off.as_deref()), Vec::new()).await;
    }
}

#[cfg(test)]
#[path = "picks_tests.rs"]
mod tests;
