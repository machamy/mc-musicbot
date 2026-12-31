//! 여러 곡 고르기 — 「비 오는 날 듣기 좋은 노래 추천해줘」, 「미쿠 2026 노래 담아줘」.
//!
//! 한 곡을 찾는 [`super::resolve_spoken`] 과 달리, 범위(가수·시기·분위기·인기)를 말하면 그 안에서 여러 곡을 고른다.
//! 추천 목록과 바로 담기가 **같은 함수**([`SongInfer::pick`])를 쓴다.
//!
//! 1. **부탁 읽기** — 시기·최신·인기·랜덤은 코드가 읽는다([`Scope`]). 가수 이름의 원래 표기, 어울리는 곡, 볼 차트는
//!    Claude 가 정한다([`Curated`]).
//! 2. **모으기** — 가수나 시기를 말했으면 유튜브를 조회수순(올해면 최근 1년)으로 훑고, 분위기면 Claude 가 떠올린 곡을
//!    하나씩 찾는다. **유튜브에서 실제로 찾은 영상만** 후보가 된다. 「요즘 인기곡」은 매일 바뀌는 인기 차트를 본다.
//! 3. **거르기** — [`rank`] 규칙(원곡 우선, 커버·긴 모음 빼기), 최근에 튼 곡·대기열·차단한 곡·같은 곡의 다른 버전 빼기.
//!    훑어 모은 것은 Claude 가 한 번 더 본다(다른 사람이 부른 것, 노래가 아닌 것).
//! 4. **많이 들은 곡부터** — 어떤 범위든 조회수 많은 순으로 고르고, 조회수가 [`FLOOR`] 에 못 미치는 무명 곡은 넣지 않는다
//!    ([`heard_enough`]). 「안 유명한 노래」라고 말했거나 그 가수의 대표곡도 그만큼 안 될 때만 바닥을 걷는다.
//! 5. **시기 확인** — 시기를 말했으면 그 곡이 **처음** 나온 때를 유튜브 날짜로 확인한다([`first_out`]). Claude 가 아는
//!    연도는 뺄 때만 쓰고 넣을 때는 쓰지 않는다. 확인하지 못한 곡은 넣지 않고, 모자란 만큼 모자라다고 말한다.

use super::rank::{self, Ranked, Wants};
use super::{SongInfer, Usage, clip, clip_to, normalize, rank_for, request_body, sound, structured_text, title_matches};
use crate::media::ytdlp::{SearchHit, VideoDates};
use crate::models::TrackRef;
use chrono::{DateTime, Datelike, Days, NaiveDate};
use futures_util::future::{BoxFuture, join_all};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// 수를 말하지 않았을 때 고르는 곡 수.
pub const DEFAULT_COUNT: usize = 5;
/// 한 번에 고르는 곡 수의 상한.
pub const MAX_COUNT: usize = 10;
/// 부탁 하나에 쓰는 전체 시간.
pub const PICK_LIMIT: Duration = Duration::from_secs(55);
/// Claude 한 번의 시간 제한. 한 곡 추론보다 답이 길다.
pub const CALL_LIMIT: Duration = Duration::from_secs(14);
/// 부탁 하나에 쓰는 유튜브 요청 수.
const MAX_FINDS: usize = 24;
/// 동시에 돌리는 yt-dlp 수 — 보조 PC 에서 3개부터는 서로 느려졌다([`super::MAX_QUERIES`]).
const AT_ONCE: usize = 2;
/// 다 고른 뒤 게시일을 묻는 데 쓰는 시간.
const YEARS_LIMIT: Duration = Duration::from_secs(10);
/// 최근 1년 검색에 나왔지만 게시일이 빠진 영상은 이만큼 된 것으로 친다(순서를 정할 때만).
const WITHIN_A_YEAR: u64 = 180;
/// 훑는 검색 하나에서 받는 영상 수.
const WIDE: usize = 40;
/// 여러 곡을 고를 때의 조회수 바닥. 2026-12-26 유튜브에서 재 보니 최근 1년 조회수순 첫 스무 곡이 初音ミク는 580만 회,
/// 可不는 19만 회부터였고, 이름 없는 새 곡은 대부분 1천~2만 회였다. 작은 밴드(보수동쿨러)도 대표곡 열네 곡이 10만 회를 넘는다.
pub const FLOOR: u64 = 100_000;
/// 나온 지 [`NEW_DAYS`] 일이 안 된 곡은 하루 [`NEW_PER_DAY`] 회씩 듣고 있으면 여기까지 낮춘다.
const NEW_FLOOR: u64 = 50_000;
const NEW_DAYS: i64 = 30;
const NEW_PER_DAY: u64 = 5_000;
/// Claude 에게 한 번에 보여 줄 후보 수.
const JUDGE_LINES: usize = 40;
/// 알려 줄 최근 곡·대기열 제목 수.
const TOLD_TITLES: usize = 25;

// ───────────────────────── 범위 ─────────────────────────

/// 처음 나온 때의 범위(양 끝 포함).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// 사람에게 보여 줄 말(「2026년」).
    pub label: String,
}

/// 말에서 읽은 조건.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// 꼭 지킬 시기.
    pub period: Option<Period>,
    /// 새 곡일수록 좋다(「최신꺼 위주」). 시기처럼 꼭 지키지는 않는다.
    pub recent: bool,
    pub popular: bool,
    pub random: bool,
    /// 덜 알려진 곡을 달라고 했다 — 조회수 바닥을 두지 않는다.
    pub hidden: bool,
}

const FRESH: &[&str] = &["최신", "신곡", "새로 나온", "새로나온", "새 노래", "갓 나온", "최근에 나온", "최근 나온"];
const LATELY: &[&str] = &["요즘", "요새", "최근 노래", "최근 곡", "최근꺼", "최근 꺼", "최근거", "최근 거"];
const POPULAR: &[&str] = &[
    "인기", "유명", "히트", "띵곡", "명곡", "대표곡", "뜨는", "유행", "핫한", "조회수", "많이 듣", "많이듣", "차트", "잘나가", "잘 나가",
];
/// 「안 유명한 노래」, 「숨은 명곡」. [`POPULAR`] 의 낱말이 들어 있어 먼저 본다.
const HIDDEN: &[&str] = &[
    "안 유명", "안유명", "유명하지 않", "유명하지않", "유명하진 않", "유명 안", "숨은", "숨겨진", "숨어 있는", "덜 알려진", "덜알려진", "덜 유명",
    "안 알려진", "알려지지 않", "잘 모르는", "무명", "마이너", "묻힌", "나만 아는", "인기 없는", "비인기",
];
const RANDOM: &[&str] = &["랜덤", "무작위", "아무거나", "섞어", "뽑아"];
const OLD: &[&str] = &["옛날", "예전", "추억의", "올드", "옛 노래", "옛노래"];

impl Scope {
    pub fn read(text: &str, today: NaiveDate) -> Self {
        let text = spelled_decades(&spelled_years(&text.to_lowercase()));
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        let fresh = has(FRESH);
        let lately = has(LATELY);
        let leaning = has(&["위주", "중심"]);
        let period = named_period(&text, today).or_else(|| {
            if fresh && !leaning {
                let from = today.checked_sub_days(Days::new(365))?;
                Some(Period { from, to: today, label: "최근 1년".into() })
            } else if has(OLD) && !leaning {
                let last = today.year() - 10;
                Some(Period { from: year_start(1900)?, to: year_end(last)?, label: format!("{last}년 이전") })
            } else {
                None
            }
        });
        let hidden = has(HIDDEN);
        Self {
            period,
            recent: fresh || lately,
            popular: (has(POPULAR) || lately) && !hidden,
            random: has(RANDOM),
            hidden,
        }
    }
}

fn year_start(year: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, 1, 1)
}

fn year_end(year: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, 12, 31)
}

/// 「이천이십육년」 → 「2026년」.
fn spelled_years(text: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"이천\s?(?P<tens>[이일삼사오육칠팔구]?십)?(?P<ones>[일이삼사오육칠팔구])?\s*(?P<after>년|노래|곡)").expect("한글 연도 정규식")
    });
    let digit = |text: &str| {
        text.chars().next().and_then(|c| "영일이삼사오육칠팔구".chars().position(|d| d == c)).unwrap_or(1)
    };
    RE.replace_all(text, |found: &regex::Captures| {
        let tens = found.name("tens").map_or(0, |m| digit(m.as_str()));
        let ones = found.name("ones").map_or(0, |m| digit(m.as_str()));
        if tens + ones == 0 && &found["after"] != "년" {
            return found[0].to_string();
        }
        format!("{} {}", 2000 + tens * 10 + ones, &found["after"])
    })
    .into_owned()
}

/// 「구십년대」 → 「90년대」, 「2천년대」 → 「2000년대」.
fn spelled_decades(text: &str) -> String {
    let mut text = text.replace("2천년", "2000년").replace("2천 년", "2000년");
    for (told, digits) in
        [("구십", "90"), ("팔십", "80"), ("칠십", "70"), ("육십", "60"), ("오십", "50"), ("이십", "20"), ("공공", "00"), ("영영", "00")]
    {
        text = text.replace(&format!("{told}년대"), &format!("{digits}년대")).replace(&format!("{told} 년대"), &format!("{digits}년대"));
    }
    text
}

/// 말한 연도·연대. 여럿이면 그 사이 전부.
fn named_period(text: &str, today: NaiveDate) -> Option<Period> {
    static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("숫자 정규식"));
    static LAST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:최근|지난)\s*(?P<n>\d{1,2}|일|이|삼|사|오|십)\s*년\s*(?P<span>간|동안|사이|이내|안)?(?P<after>\s*전|대|생)?").expect("최근 몇 년 정규식")
    });
    if let Some(found) = LAST.captures(text).filter(|found| found.name("after").is_none()) {
        let told = &found["n"];
        let count = told.parse().ok().or_else(|| {
            [("일", 1), ("이", 2), ("삼", 3), ("사", 4), ("오", 5), ("십", 10)].iter().find(|(word, _)| *word == told).map(|(_, n)| *n)
        })?;
        // 「지난 98년」, 「지난 24년」은 해를 말한 것이다.
        if (1..=if found.name("span").is_some() { 50 } else { 10 }).contains(&count) {
            let from = today.checked_sub_days(Days::new(365 * count))?;
            return Some(Period { from, to: today, label: format!("최근 {count}년") });
        }
    }
    let this = today.year();
    let mut years: Vec<(i32, i32, String)> = Vec::new();
    for found in DIGITS.find_iter(text) {
        let digits = found.as_str();
        let Ok(number) = digits.parse::<i32>() else { continue };
        let after = text[found.end()..].trim_start();
        if after.starts_with("년생") {
            continue;
        }
        if after.starts_with("년대") {
            let first = match digits.len() {
                4 => number,
                2 if number >= 30 => 1900 + number,
                2 => 2000 + number,
                _ => continue,
            };
            if first % 10 == 0 && (1900..=this).contains(&first) {
                years.push((first, first + 9, format!("{first}년대")));
            }
            continue;
        }
        let ago = after.strip_prefix('년').is_some_and(|rest| rest.trim_start().starts_with('전'));
        let year = match digits.len() {
            1 | 2 if ago => this - number,
            4 if (1900..2100).contains(&number) => number,
            2 if after.starts_with('년') && number <= this % 100 + 1 => 2000 + number,
            2 if after.starts_with('년') && number >= 50 => 1900 + number,
            _ => continue,
        };
        years.push((year, year, format!("{year}년")));
    }
    // 「재작년」에는 「작년」이 들어 있다.
    let earlier = text.replace("재작년", "\u{0}");
    for (year, told) in [
        (this, ["올해", "금년", "이번 년도", "이번년도"].iter().any(|word| text.contains(word))),
        (this - 1, ["작년", "지난해"].iter().any(|word| earlier.contains(word))),
        (this - 2, text.contains("재작년")),
    ] {
        if told {
            years.push((year, year, format!("{year}년")));
        }
    }
    let first = years.iter().min_by_key(|year| year.0)?.clone();
    let last = years.iter().max_by_key(|year| year.1)?.clone();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let (mut from, mut to) = (year_start(first.0)?, year_end(last.1)?);
    let mut label = if first.2 == last.2 { first.2.clone() } else { format!("{}~{}", first.2, last.2) };
    if first.2 == last.2 {
        if has(&["이후", "부터"]) {
            to = today;
            label.push_str(" 이후");
        } else if has(&["이전", "까지"]) {
            from = year_start(1900)?;
            label.push_str(" 이전");
        }
    }
    // 아직 오지 않은 날은 볼 것이 없다. 통째로 앞날이면 그대로 둔다(찾은 곡이 없다고 말한다).
    if from <= today {
        to = to.min(today);
    }
    Some(Period { from, to, label })
}

/// 말로 바란 버전. 한 곡 요청의 [`Wants::from_texts`] 보다 좁다 — 「노래방에서 부르기 좋은 노래」, 「작업용 노래」,
/// 「아이유가 부른 노래」는 반주·긴 영상·커버를 달라는 말이 아니다.
fn asked_versions(words: &str) -> Wants {
    let text = words.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    Wants {
        cover: has(&["커버", "cover", "불러봤", "불러 봤", "歌ってみた"]),
        remix: has(&["리믹스", "remix", "나이트코어", "nightcore", "스페드", "sped up"]),
        live: has(&["라이브", "live", "콘서트", "직캠"]),
        karaoke: has(&["반주", "오르골", "inst"]) || text.split_whitespace().any(|word| word == "mr"),
        long: has(&["모음", "플레이리스트", "playlist", "메들리", "1시간", "한시간", "한 시간", "앨범 전체", "풀앨범"]),
    }
}

// ───────────────────────── 입력·출력 ─────────────────────────

/// 고르기 부탁 하나.
#[derive(Debug, Clone)]
pub struct Want {
    /// 개수와 명령을 뺀 말(「신나는 일본 노래」).
    pub words: String,
    pub count: usize,
    /// 곡 이름일 수도 있는 말이면 그 말 전체 — Claude 가 곡 이름이라고 하면 [`Picked::OneSong`] 이다.
    pub whole: Option<String>,
    /// 글로 쓴 부탁(받아쓰기 오류가 없다).
    pub typed: bool,
    pub scope: Scope,
    pub today: NaiveDate,
}

/// 이 서버의 사정.
#[derive(Debug, Clone, Default)]
pub struct Around {
    /// 최근에 튼 곡(최신이 앞). 취향을 볼 때도 쓰고, 다시 고르지 않는다.
    pub recent: Vec<TrackRef>,
    /// 지금 곡과 대기열.
    pub queue: Vec<TrackRef>,
    /// 이 부탁에서 이미 보여 준 곡(「다른 곡으로」).
    pub shown: Vec<TrackRef>,
    /// 볼 수 있는 차트 이름.
    pub charts: Vec<String>,
    pub max_minutes: u32,
}

impl Around {
    fn used(&self) -> impl Iterator<Item = &TrackRef> {
        self.shown.iter().chain(&self.queue).chain(&self.recent)
    }
}

/// 유튜브 검색 하나.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Find {
    pub query: String,
    pub count: usize,
    pub by_views: bool,
    /// 최근 1년 안에 올라온 것만.
    pub this_year: bool,
}

/// 곡을 찾아오는 곳.
pub trait Sources: Send + Sync {
    fn find<'a>(&'a self, find: &'a Find) -> BoxFuture<'a, Vec<SearchHit>>;
    fn dates<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, HashMap<String, VideoDates>>;
    fn chart<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Vec<TrackRef>>;
    /// 이 서버에 담을 수 없는 곡(차단·길이).
    fn barred(&self, track: &TrackRef) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CuratedKind {
    Songs,
    OneSong,
    NotMusic,
}

/// Claude 가 떠올린 곡. 유튜브에서 찾아야 쓴다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idea {
    pub title: String,
    pub artist: String,
}

/// Claude 가 읽은 부탁.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Curated {
    pub kind: CuratedKind,
    /// 말한 가수의 원래 표기(없으면 빈 글).
    pub singer: String,
    /// 영상에 적힐 만한 그 가수의 다른 표기.
    pub singer_names: Vec<String>,
    /// 여러 작곡가가 쓰는 목소리(하츠네 미쿠 등)인가.
    pub voice_synth: bool,
    pub charts: Vec<String>,
    pub searches: Vec<String>,
    pub songs: Vec<Idea>,
    /// 어떻게 골랐는지 한 마디.
    pub about: String,
}

impl Curated {
    fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.singer.as_str())
            .chain(self.singer_names.iter().map(String::as_str))
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }

    /// 이 영상에 말한 가수가 적혀 있나. 가수를 말하지 않았으면 늘 참.
    fn sung_here(&self, track: &TrackRef) -> bool {
        self.singer.trim().is_empty() || self.names().any(|name| sound::credits(track, name))
    }
}

/// 부탁에 맞는 후보 — `index` 는 보여 준 줄(0부터).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fit {
    pub index: usize,
    pub title: String,
    pub by: String,
}

/// 고른 곡과 목록에 같이 보여 줄 것.
#[derive(Debug, Clone)]
pub struct Chosen {
    pub track: TrackRef,
    pub views: Option<u64>,
    /// 인기 차트에서 골랐으면 그 순위(1부터). 차트에는 조회수가 없다.
    pub chart: Option<usize>,
    /// 언제 것인가 — 처음 나온 해를 확인했으면 「2026년」, 아니면 이 영상이 올라온 때 「2019년 게시」.
    pub when: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Picked {
    Songs {
        songs: Vec<Chosen>,
        about: String,
        /// 바란 수보다 적으면 그 까닭.
        short: Option<String>,
    },
    /// 범위가 아니라 곡 이름이었다 — 한 곡 찾기로 넘긴다.
    OneSong,
    NotMusic,
    /// 조건에 맞는 곡이 없다(사람에게 보일 말).
    Nothing(String),
    /// Claude 를 부르지 못했다.
    Failed,
}

/// 로그에 남길 것. **부탁한 말과 곡 이름은 넣지 않는다.**
#[derive(Debug, Clone, Default)]
pub struct Notes {
    pub finds: usize,
    pub found: usize,
    pub kept: usize,
    pub unproven: usize,
    /// 조회수가 바닥에 못 미쳐 뺀 후보.
    pub low: usize,
    pub calls: u32,
    pub usage: Usage,
    pub took: Duration,
    pub trouble: Option<String>,
}

impl Notes {
    pub fn line(&self) -> String {
        format!(
            "여러 곡 고르기: 유튜브 {}번, 후보 {} → {}곡 (시기 확인 못 함 {}, 조회수 미달 {}), Claude {}번 {}+{}토큰 ${:.5}, {:.1}초{}",
            self.finds,
            self.found,
            self.kept,
            self.unproven,
            self.low,
            self.calls,
            self.usage.input,
            self.usage.output,
            self.usage.cost_usd(),
            self.took.as_secs_f64(),
            self.trouble.as_deref().map(|why| format!(" — {why}")).unwrap_or_default()
        )
    }
}

// ───────────────────────── 본체 ─────────────────────────

/// 요청 수·동시 실행·마감을 한 곳에서 지킨다.
struct Runner<'a> {
    sources: &'a dyn Sources,
    left: AtomicUsize,
    seats: tokio::sync::Semaphore,
    deadline: Instant,
    /// 수나 시간이 모자라 찾지 못한 것이 있다.
    cut: AtomicBool,
}

impl<'a> Runner<'a> {
    fn new(sources: &'a dyn Sources, deadline: Instant) -> Self {
        Self {
            sources,
            left: AtomicUsize::new(MAX_FINDS),
            seats: tokio::sync::Semaphore::new(AT_ONCE),
            deadline,
            cut: AtomicBool::new(false),
        }
    }

    /// 요청 하나. 더 할 수 없으면(수·시간) `None`.
    async fn run<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let done = tokio::time::timeout_at(self.deadline.into(), async {
            let _seat = self.seats.acquire().await.ok()?;
            self.left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
                .ok()?;
            Some(work.await)
        })
        .await
        .ok()
        .flatten();
        if done.is_none() {
            self.cut.store(true, Ordering::SeqCst);
        }
        done
    }

    async fn find(&self, find: &Find) -> Option<Vec<SearchHit>> {
        self.run(self.sources.find(find)).await
    }

    fn used(&self) -> usize {
        MAX_FINDS - self.left.load(Ordering::SeqCst)
    }
}

/// 고른 곡 하나(아직 시기는 확인 전일 수 있다).
#[derive(Debug, Clone)]
struct Song {
    track: TrackRef,
    title: String,
    by: String,
    published: Option<i64>,
    views: Option<u64>,
    chart: Option<usize>,
    /// 처음 나온 해(시기를 확인했을 때만).
    year: Option<i32>,
    /// 이 영상이 올라온 해 — 검색 결과에 게시일이 없어 따로 물었을 때만.
    uploaded: Option<i32>,
}

impl Song {
    fn chosen(mut self, today: NaiveDate) -> Chosen {
        self.track.ensure_source_url();
        let asked = self.uploaded.map(|year| format!("{year}년 게시"));
        let when = self.year.map(|year| format!("{year}년")).or(asked).or_else(|| {
            let span = upload_span(self.published?, today)?;
            let (from, to) = (span.from.year(), span.to.min(today).year());
            Some(if from == to { format!("{to}년 게시") } else { format!("{from}~{to}년 게시") })
        });
        Chosen { track: self.track, views: self.views, chart: self.chart.map(|place| place + 1), when }
    }
}

impl SongInfer {
    /// 부탁에 맞는 곡을 고른다. 하루 예산([`SongInfer::take_budget`])은 부르는 쪽이 먼저 뗀다.
    pub async fn pick(&self, want: &Want, around: &Around, sources: &dyn Sources, deadline: Instant) -> (Picked, Notes) {
        let began = Instant::now();
        let runner = Runner::new(sources, deadline);
        let mut notes = Notes::default();
        let picked = self.pick_with(want, around, &runner, &mut notes).await;
        notes.finds = runner.used();
        notes.took = began.elapsed();
        if let Picked::Songs { songs, .. } = &picked {
            notes.kept = songs.len();
        }
        (picked, notes)
    }

    async fn pick_with(&self, want: &Want, around: &Around, runner: &Runner<'_>, notes: &mut Notes) -> Picked {
        let Some(brain) = self.brain.as_ref() else {
            return Picked::Failed;
        };
        notes.calls += 1;
        let curated = match tokio::time::timeout_at(runner.deadline.into(), brain.curate(want, around)).await {
            Ok(Ok((curated, usage))) => {
                notes.usage.add(usage);
                curated
            }
            Ok(Err(error)) => {
                notes.trouble = Some(format!("부탁 읽기 실패: {error}"));
                return Picked::Failed;
            }
            Err(_) => {
                notes.trouble = Some("부탁 읽기 시간 초과".into());
                return Picked::Failed;
            }
        };
        match curated.kind {
            CuratedKind::NotMusic => return Picked::NotMusic,
            // 곡 이름일 수 없는 말(「5곡」을 붙인 범위)이면 그대로 여러 곡으로 본다.
            CuratedKind::OneSong if want.whole.is_some() => return Picked::OneSong,
            _ => {}
        }
        let wants = asked_versions(&want.words);
        let Pool { songs: pool, floor, low } = gather(want, &curated, around, wants, runner).await;
        notes.found = pool.len();
        notes.low = low;
        let mut waiting: Vec<Song> = Vec::new();
        if !pool.is_empty() {
            let lines: Vec<String> = pool.iter().map(Candidate::line).collect();
            notes.calls += 1;
            let limit = (want.count * 2 + 4).min(24);
            match tokio::time::timeout_at(runner.deadline.into(), brain.judge(want, &curated, &lines, limit)).await {
                Ok(Ok((fits, usage))) => {
                    notes.usage.add(usage);
                    waiting = in_order(&pool, fits);
                }
                Ok(Err(error)) => notes.trouble = Some(format!("거르기 실패: {error}")),
                Err(_) => notes.trouble = Some("거르기 시간 초과".into()),
            }
        }
        waiting.retain(|song| !around.used().any(|track| same_song(song, track)));
        let mut ideas: VecDeque<Idea> = curated.songs.iter().take(want.count + 4).cloned().collect();
        let caps: &[usize] = if curated.singer.trim().is_empty() || curated.voice_synth {
            &[1, 2]
        } else {
            &[usize::MAX]
        };
        let mut done: Vec<Song> = Vec::new();
        while done.len() < want.count {
            let need = want.count - done.len();
            let batch = take_next(&mut waiting, &done, need, caps);
            if batch.len() < need && !ideas.is_empty() {
                // 훑은 것으로 모자라면(분위기 부탁은 처음부터) 떠올린 곡을 찾아 채운다.
                let now: Vec<Idea> = ideas.drain(..(need - batch.len() + 3).min(ideas.len())).collect();
                let mut found = look_up(&now, &curated, around, wants, runner).await;
                notes.found += found.len();
                let all = found.len();
                found.retain(|song| !floor || heard_enough(song.views, song.published, want.today));
                notes.low += all - found.len();
                // 떠올린 순서가 아니라 많이 들은 순서로.
                if !want.scope.hidden {
                    found.sort_by_key(|song| std::cmp::Reverse(song.views));
                }
                waiting.splice(0..0, batch);
                waiting.extend(found.into_iter().filter(|song| !around.used().any(|track| same_song(song, track))));
                continue;
            }
            if batch.is_empty() {
                break;
            }
            let batch = if floor {
                let (heard, low) = heard_in_chart(batch, want.today, runner).await;
                notes.low += low;
                heard
            } else {
                batch
            };
            match &want.scope.period {
                None => done.extend(batch),
                Some(period) => {
                    let asked = batch.len();
                    let proven = in_period(batch, period, want.today, &curated, runner).await;
                    notes.unproven += asked - proven.len();
                    done.extend(proven);
                }
            }
        }
        let cut = runner.cut.load(Ordering::SeqCst);
        if done.is_empty() && notes.trouble.is_some() {
            return Picked::Failed;
        }
        let heard = format!("조회수 {}만 회가 넘는 곡", FLOOR / 10_000);
        // 무명 곡으로 채우지 않았다고 알려 준다. 그래도 듣고 싶으면 부르는 법까지.
        let hint = if notes.low > 0 { " 덜 알려진 곡도 괜찮으면 「안 유명한 노래」라고 말해 주세요." } else { "" };
        if done.is_empty() {
            return Picked::Nothing(match (&want.scope.period, cut) {
                (Some(period), false) if notes.low > 0 => {
                    format!("{}에 처음 나온 곡 가운데 {heard}을 찾지 못했어요.{hint}", period.label)
                }
                (None, false) if notes.low > 0 => format!("조건에 맞으면서 {heard}을 찾지 못했어요.{hint}"),
                (Some(period), false) => format!("{}에 처음 나온 곡으로 확인된 것을 찾지 못했어요.", period.label),
                (_, true) => "정해진 시간 안에 맞는 곡을 찾지 못했어요. 조건을 조금 줄여서 다시 불러 주세요.".into(),
                _ => "조건에 맞는 곡을 찾지 못했어요. 최근에 튼 곡과 대기열에 있는 곡은 빼고 찾아요.".into(),
            });
        }
        let short = (done.len() < want.count).then(|| match (&want.scope.period, cut) {
            (Some(period), _) if notes.low > 0 => {
                format!("{}에 처음 나온 것이 확인되고 {heard}은 {}곡뿐이에요.{hint}", period.label, done.len())
            }
            (None, false) if notes.low > 0 => {
                format!("조건에 맞고 최근에 틀지 않았으면서 {heard}은 {}곡뿐이에요.{hint}", done.len())
            }
            (Some(period), _) => format!("{}에 처음 나온 곡으로 확인된 것이 {}곡뿐이에요.", period.label, done.len()),
            (None, true) => format!("정해진 시간 안에 {}곡만 찾았어요.", done.len()),
            (None, false) => format!("조건에 맞고 최근에 틀지 않은 곡을 {}곡만 찾았어요.", done.len()),
        });
        fill_years(&mut done, runner).await;
        let about = curated.about.replace(['\n', '\r', '`', '*'], " ");
        Picked::Songs {
            songs: done.into_iter().map(|song| song.chosen(want.today)).collect(),
            about: clip_to(&about, 60),
            short,
        }
    }
}

/// 언제 것인지 모르는 곡의 게시일을 묻는다(검색 결과에 날짜가 빠질 때가 있다). 늦거나 못 물으면 비워 둔다.
async fn fill_years(songs: &mut [Song], runner: &Runner<'_>) {
    let missing: Vec<String> = songs
        .iter()
        .filter(|song| song.year.is_none() && song.published.is_none() && song.uploaded.is_none())
        .map(|song| song.track.content_id.clone())
        .collect();
    if missing.is_empty() {
        return;
    }
    let ask = join_all(missing.chunks(3).map(|ids| runner.run(runner.sources.dates(ids))));
    let Ok(found) = tokio::time::timeout(YEARS_LIMIT, ask).await else { return };
    let dates: HashMap<String, VideoDates> = found.into_iter().flatten().flatten().collect();
    for song in songs {
        if let Some(day) = dates.get(&song.track.content_id).and_then(|dates| dates.upload) {
            song.uploaded = Some(day.year());
        }
    }
}

// ───────────────────────── 모으기 ─────────────────────────

/// 훑어 모은 후보.
struct Candidate {
    ranked: Ranked,
    /// 인기 차트의 몇 번째인가.
    chart: Option<usize>,
    heat: f64,
}

impl Candidate {
    fn line(&self) -> String {
        let mut line = self.ranked.describe();
        if let Some(day) = self.ranked.hit.published.and_then(day_of) {
            line.push_str(&format!(" | 게시 {}쯤", day.format("%Y-%m")));
        }
        if let Some(place) = self.chart {
            line.push_str(&format!(" | 차트 {}위", place + 1));
        }
        line
    }
}

fn day_of(at: i64) -> Option<NaiveDate> {
    DateTime::from_timestamp(at, 0).map(|at| at.date_naive())
}

/// 여러 곡에 넣을 만큼 들은 곡인가. 조회수를 모르면 아니다.
fn heard_enough(views: Option<u64>, published: Option<i64>, today: NaiveDate) -> bool {
    let Some(views) = views else { return false };
    let new = || {
        let days = published.and_then(day_of).map(|day| (today - day).num_days().max(1));
        days.is_some_and(|days| days <= NEW_DAYS && views >= NEW_PER_DAY * days as u64)
    };
    views >= FLOOR || (views >= NEW_FLOOR && new())
}

/// 차트에서 온 곡은 조회수가 없다 — 담기 전에 물어서 바닥을 넘는 것만 남긴다. 끝내 모르면 뺀다.
/// 돌려주는 수는 조회수가 모자라 뺀 곡 수.
async fn heard_in_chart(mut batch: Vec<Song>, today: NaiveDate, runner: &Runner<'_>) -> (Vec<Song>, usize) {
    let ask: Vec<String> = batch.iter().filter(|song| song.views.is_none()).map(|song| song.track.content_id.clone()).collect();
    if ask.is_empty() {
        return (batch, 0);
    }
    let found = join_all(ask.chunks(3).map(|ids| runner.run(runner.sources.dates(ids)))).await;
    let facts: HashMap<String, VideoDates> = found.into_iter().flatten().flatten().collect();
    let mut low = 0;
    batch.retain_mut(|song| {
        if song.views.is_some() {
            return true;
        }
        let Some(fact) = facts.get(&song.track.content_id) else { return false };
        song.views = fact.views;
        song.uploaded = fact.upload.map(|day| day.year());
        let at = fact.upload.and_then(|day| day.and_hms_opt(12, 0, 0)).map(|at| at.and_utc().timestamp());
        let heard = heard_enough(song.views, at, today);
        low += usize::from(song.views.is_some() && !heard);
        heard
    });
    (batch, low)
}

/// 조회수 바닥을 그대로 둘까(참이면 둔다). 이 가수의 대표곡이 바닥을 넘거나, 유튜브가 답하지 않아 모르면 둔다. 넘지 못하는 작은 가수면 바닥 없이 그 안에서 많이 들은 곡을 고른다.
async fn keeps_floor(curated: &Curated, lists: &[Vec<SearchHit>], all_time: bool, runner: &Runner<'_>) -> bool {
    let known = |hits: &[SearchHit]| {
        hits.iter().any(|hit| {
            hit.views.is_some_and(|views| views >= FLOOR)
                && curated.sung_here(&hit.track)
                && (rank::is_song_video(hit) || (hit.verified && !rank::not_a_song(hit)))
        })
    };
    if lists.iter().any(|hits| known(hits)) {
        return true;
    }
    if all_time {
        return false;
    }
    // 올해 것만 훑었다 — 전체 기간의 대표곡을 본다. 보지 못했으면 바닥을 그대로 둔다.
    let best = Find { query: curated.singer.trim().into(), count: WIDE, by_views: true, this_year: false };
    runner.find(&best).await.is_none_or(|hits| hits.is_empty() || known(&hits))
}

/// 인기 — 조회수의 자릿수. 새 곡 위주면 나온 지 오래된 만큼 뺀다: 10년 된 3천만 회보다 두 달 된 100만 회가 앞선다.
fn heat(views: Option<u64>, published: Option<i64>, recent: bool, today: NaiveDate) -> f64 {
    let views = ((views.unwrap_or(0) + 1) as f64).log10();
    if !recent {
        return views;
    }
    let days = published.and_then(day_of).map_or(3650, |day| (today - day).num_days()).max(30);
    views - 0.9 * (days as f64).log10()
}

/// 훑을 검색들. 한 부탁에 셋까지.
fn wide_finds(want: &Want, curated: &Curated) -> Vec<Find> {
    let mut out: Vec<Find> = Vec::new();
    let mut add = |query: String, by_views: bool, this_year: bool| {
        // 조회수순 첫머리에는 유명한 곡뿐이다.
        let find = Find { query, count: WIDE, by_views: by_views && !want.scope.hidden, this_year };
        if !find.query.trim().is_empty() && !out.contains(&find) && out.len() < 3 {
            out.push(find);
        }
    };
    let singer = curated.singer.trim();
    let scope = &want.scope;
    // 유튜브의 「올해」는 최근 1년이다.
    let within_a_year = scope
        .period
        .as_ref()
        .is_some_and(|period| (want.today - period.from).num_days() <= 366 && period.to >= period.from);
    if !singer.is_empty() {
        match &scope.period {
            Some(_) if within_a_year => {
                add(singer.into(), true, true);
                // 1월 초의 「작년」도 여기로 온다 — 올해가 아니라 말한 해로 찾는다.
                let year = scope.period.as_ref().map_or(want.today, |period| period.to).year();
                add(format!("{singer} {year}"), false, true);
            }
            Some(period) => {
                if (want.today - period.to).num_days() < 366 {
                    add(singer.into(), true, true);
                }
                // 「2003년」은 「<가수> 2003」으로, 「2010년대」·「2016년 이전」은 전체 인기순에서 거른다.
                if period.from.year() == period.to.year() {
                    add(format!("{singer} {}", period.from.year()), false, false);
                }
                add(singer.into(), true, false);
            }
            None => {
                if scope.recent {
                    add(singer.into(), true, true);
                }
                add(singer.into(), true, false);
            }
        }
    }
    if !singer.is_empty() || scope.period.is_some() || scope.recent || scope.popular {
        for query in &curated.searches {
            add(clip_to(query, 100), within_a_year, within_a_year);
        }
    }
    out
}

struct Pool {
    songs: Vec<Candidate>,
    /// 조회수 바닥을 지키나.
    floor: bool,
    /// 바닥에 못 미쳐 뺀 수.
    low: usize,
}

async fn gather(want: &Want, curated: &Curated, around: &Around, wants: Wants, runner: &Runner<'_>) -> Pool {
    let finds = wide_finds(want, curated);
    let charts: Vec<&String> = curated.charts.iter().filter(|name| around.charts.contains(name)).take(2).collect();
    let (lists, chart_lists) = futures_util::future::join(
        join_all(finds.iter().map(|find| runner.find(find))),
        join_all(charts.iter().map(|name| runner.run(runner.sources.chart(name)))),
    )
    .await;
    let all_time = finds.iter().zip(&lists).any(|(find, hits)| {
        find.by_views && !find.this_year && find.query == curated.singer.trim() && hits.as_ref().is_some_and(|hits| !hits.is_empty())
    });
    let this_year: HashSet<String> = finds
        .iter()
        .zip(&lists)
        .filter(|(find, _)| find.this_year)
        .flat_map(|(_, hits)| hits.iter().flatten().map(|hit| hit.track.content_id.clone()))
        .collect();
    let lists: Vec<Vec<SearchHit>> = lists.into_iter().flatten().collect();
    let guessed = want.today.checked_sub_days(Days::new(WITHIN_A_YEAR)).and_then(|day| day.and_hms_opt(0, 0, 0)).map(|at| at.and_utc().timestamp());
    let floor = !want.scope.hidden
        && (curated.singer.trim().is_empty() || keeps_floor(curated, &lists, all_time, runner).await);
    let mut pool: Vec<Candidate> = rank::rank(&lists, wants, around.max_minutes)
        .kept
        .into_iter()
        // 인증 채널은 제목에 「MV」 같은 표시가 없어도 노래다(자동 생성 음원 「KICK BACK」).
        .filter(|ranked| {
            rank::is_song_video(&ranked.hit) || (ranked.hit.verified && !rank::not_a_song(&ranked.hit))
        })
        .map(|ranked| Candidate {
            heat: heat(
                ranked.hit.views,
                ranked.hit.published.or(guessed.filter(|_| this_year.contains(&ranked.track().content_id))),
                want.scope.recent,
                want.today,
            ),
            chart: None,
            ranked,
        })
        .collect();
    for list in chart_lists.into_iter().flatten() {
        let places: HashMap<String, usize> =
            list.iter().enumerate().map(|(place, track)| (track.content_id.clone(), place)).collect();
        let hits: Vec<SearchHit> = list
            .into_iter()
            .map(|track| SearchHit { track, views: None, verified: false, published: None })
            .collect();
        for ranked in rank::rank(&[hits], wants, around.max_minutes).kept {
            if pool.iter().any(|seen| seen.ranked.track().content_id == ranked.track().content_id) {
                continue;
            }
            let place = places.get(&ranked.track().content_id).copied().unwrap_or(0);
            // 위에서부터. 조회수는 고른 뒤에 [`heard_in_chart`] 가 묻는다.
            pool.push(Candidate { heat: 8.0 - 0.03 * place as f64, chart: Some(place), ranked });
        }
    }
    let used: HashSet<&str> = around.used().map(|track| track.content_id.as_str()).collect();
    pool.retain(|candidate| {
        let hit = &candidate.ranked.hit;
        !used.contains(hit.track.content_id.as_str())
            && !runner.sources.barred(&hit.track)
            && curated.sung_here(&hit.track)
            && want.scope.period.as_ref().is_none_or(|period| {
                // 시기가 끝난 뒤에 올라온 영상도 음원 공개일로 확인될 수 있어 남긴다. 시작 전에 올라온 것은 아니다.
                hit.published.and_then(|at| upload_span(at, want.today)).is_none_or(|span| span.to >= period.from)
            })
    });
    let all = pool.len();
    pool.retain(|candidate| {
        let hit = &candidate.ranked.hit;
        !floor || candidate.chart.is_some() || heard_enough(hit.views, hit.published, want.today)
    });
    let low = all - pool.len();
    // 「인기」라고 말하지 않아도 많이 들은 곡부터.
    pool.sort_by(|left, right| right.heat.total_cmp(&left.heat));
    // 새 곡 위주면 위쪽만 남겨, 섞은 뒤에도 옛 곡이 섞여 들 자리를 줄인다.
    pool.truncate(if want.scope.recent { (want.count * 4).max(20) } else { JUDGE_LINES });
    if want.scope.random || want.scope.hidden {
        // 같은 말을 다시 해도 같은 묶음만 나오지 않게 섞는다. 덜 알려진 곡을 찾을 때는 많이 들은 순이 아니다.
        shuffle(&mut pool);
    }
    Pool { songs: pool, floor, low }
}

/// 같은 곡의 영상이 여럿이면 원본 — 그 가수의 채널, 인증 채널 순. 다시 올린 영상이 더 많이 들렸어도 원본을 고른다.
fn original<'a>(pool: &'a [Candidate], found: &'a Candidate, title: &str, by: &str) -> &'a Candidate {
    let by = normalize(by);
    let rank = |candidate: &Candidate| {
        let owner = normalize(&channel(candidate.ranked.track()));
        let own = by.chars().count() > 1 && !owner.is_empty() && (owner.contains(&by) || by.contains(&owner));
        (own, candidate.ranked.hit.verified)
    };
    let mut best = found;
    for other in pool {
        let track = other.ranked.track();
        if says_title(track, title) && rank(other).0 && rank(other) > rank(best) {
            best = other;
        }
    }
    best
}

fn shuffle<T>(items: &mut [T]) {
    use rand::seq::SliceRandom;
    items.shuffle(&mut rand::rng());
}

/// Claude 가 고른 후보를 보여 준 순서(많이 들은 순, 랜덤이면 섞은 순)로.
fn in_order(pool: &[Candidate], mut fits: Vec<Fit>) -> Vec<Song> {
    fits.sort_by_key(|fit| fit.index);
    let mut seen = HashSet::new();
    fits.into_iter()
        .filter(|fit| seen.insert(fit.index))
        .filter_map(|fit| {
            let found = pool.get(fit.index)?;
            let track = found.ranked.track();
            // 제목을 엉뚱하게 옮겨 적었으면 영상 제목에서 읽는다.
            let title = if holds_title(track, &fit.title) { fit.title } else { own_title(track) };
            let by = if fit.by.trim().is_empty() { channel(track) } else { fit.by };
            let best = original(pool, found, &title, &by);
            let hit = &best.ranked.hit;
            Some(Song {
                track: hit.track.clone(),
                title,
                by,
                published: hit.published,
                views: hit.views,
                chart: best.chart,
                year: None,
                uploaded: None,
            })
        })
        .collect()
}

/// 떠올린 곡을 유튜브에서 찾는다. 제목과 가수가 맞는 영상이 없으면 지어낸 곡으로 보고 버린다.
async fn look_up(ideas: &[Idea], curated: &Curated, around: &Around, wants: Wants, runner: &Runner<'_>) -> Vec<Song> {
    let found = join_all(ideas.iter().map(|idea| async move {
        let query = clip_to(format!("{} {}", idea.title, idea.artist).trim(), 100);
        let hits = runner.find(&Find { query, count: super::SEARCH_COUNT, by_views: false, this_year: false }).await?;
        let used: HashSet<&str> = around.used().map(|track| track.content_id.as_str()).collect();
        rank_for(&[hits], wants, "", &idea.artist, around.max_minutes)
            .kept
            .into_iter()
            .find(|ranked| {
                let track = ranked.track();
                title_matches(track, &idea.title)
                    && (idea.artist.trim().is_empty() || sound::credits(track, &idea.artist))
                    && curated.sung_here(track)
                    && !rank::not_a_song(&ranked.hit)
                    && !used.contains(track.content_id.as_str())
                    && !runner.sources.barred(track)
            })
            .map(|ranked| Song {
                title: idea.title.clone(),
                by: if idea.artist.trim().is_empty() { channel(ranked.track()) } else { idea.artist.clone() },
                published: ranked.hit.published,
                views: ranked.hit.views,
                chart: None,
                year: None,
                uploaded: None,
                track: ranked.hit.track,
            })
    }))
    .await;
    found.into_iter().flatten().collect()
}

// ───────────────────────── 같은 곡·몰림 ─────────────────────────

fn channel(track: &TrackRef) -> String {
    let name = track.artist.as_deref().unwrap_or("").trim();
    name.strip_suffix(" - Topic").unwrap_or(name).to_string()
}

/// 영상 제목에서 곡 이름으로 볼 토막 — 채널 이름이 아닌 첫 토막.
fn own_title(track: &TrackRef) -> String {
    let channel = normalize(&channel(track));
    let parts = sound::title_parts(track.display_title());
    parts
        .iter()
        .find(|part| {
            let part = normalize(part);
            !part.is_empty() && !channel.contains(&part) && !(channel.chars().count() > 1 && part.contains(&channel))
        })
        .or(parts.first())
        .cloned()
        .unwrap_or_else(|| track.display_title().to_string())
}

/// 이 영상 제목에 그 곡 이름이 있나. 짧은 이름(「봄」)은 토막이나 낱말이 통째로 같아야 한다(「봄날」이 아니다).
fn holds_title(track: &TrackRef, title: &str) -> bool {
    let title = normalize(title);
    if title.is_empty() {
        return false;
    }
    let shown = track.display_title();
    (title.chars().count() >= 3 && normalize(shown).contains(&title)) || says_title(track, &title)
}

/// 제목의 한 토막이나 낱말이 바로 그 이름인가. 「Butter」는 「Butterfly」가 아니다.
fn says_title(track: &TrackRef, title: &str) -> bool {
    let title = normalize(title);
    !title.is_empty()
        && sound::title_parts(track.display_title())
            .iter()
            .any(|part| normalize(part) == title || part.split_whitespace().any(|word| normalize(word) == title))
}

/// 이미 튼 영상과 같은 곡인가 — 다른 버전·다른 채널이어도.
fn same_song(song: &Song, track: &TrackRef) -> bool {
    song.track.content_id == track.content_id || holds_title(track, &song.title)
}

/// 앞에서부터 `need` 곡. 같은 곡은 버리고, 한 가수(목소리 합성이면 작곡가)가 `caps` 를 넘지 않게 —
/// 먼저 한 곡씩 고르고 그래도 모자랄 때만 두 곡까지.
fn take_next(waiting: &mut Vec<Song>, done: &[Song], need: usize, caps: &[usize]) -> Vec<Song> {
    let mut out: Vec<Song> = Vec::new();
    for cap in caps {
        let mut index = 0;
        while index < waiting.len() && out.len() < need {
            let song = &waiting[index];
            let taken = || done.iter().chain(&out);
            if taken().any(|other| same_song(song, &other.track) || same_song(other, &song.track)) {
                waiting.remove(index);
                continue;
            }
            let by = normalize(&song.by);
            if taken().filter(|other| normalize(&other.by) == by).count() < *cap {
                out.push(waiting.remove(index));
            } else {
                index += 1;
            }
        }
    }
    out
}

// ───────────────────────── 시기 확인 ─────────────────────────

/// 이 곡이 나와 있었다는 증거 하나 — 그 날짜가 들어가는 범위(정확한 날이면 양 끝이 같다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    from: NaiveDate,
    to: NaiveDate,
}

impl Span {
    fn day(day: NaiveDate) -> Self {
        Self { from: day, to: day }
    }
}

/// 어림 게시일이 뜻하는 범위. 유튜브는 「7개월 전」처럼 내림해서 적으므로 실제 날짜는 그보다 한 단위까지 이르다.
fn upload_span(at: i64, today: NaiveDate) -> Option<Span> {
    let told = day_of(at)?;
    let unit = match (today - told).num_days() {
        ..=1 => 1,
        2..=13 => 2,
        14..=30 => 8,
        31..=363 => 32,
        _ => 367,
    };
    Some(Span { from: told.checked_sub_days(Days::new(unit))?, to: told.checked_add_days(Days::new(1))? })
}

fn date_spans(dates: &VideoDates) -> Vec<Span> {
    let year = dates.release_year.and_then(|year| Some(Span { from: year_start(year)?, to: year_end(year)? }));
    dates
        .upload
        .map(Span::day)
        .into_iter()
        // 공개일을 알면 그것으로, 모르면 ℗ 연도로.
        .chain(dates.release.map(Span::day).or(year))
        .collect()
}

/// 증거를 모두 보아 이 곡이 **처음** 나온 때가 그 시기인가. 시기 전에 나왔을 수 있는 증거가 하나라도 있으면 아니고,
/// 시기 안에 나왔다는 분명한 증거가 있어야 한다.
fn first_out(period: &Period, seen: &[Span]) -> bool {
    seen.iter().all(|span| span.from >= period.from)
        && seen.iter().any(|span| span.from >= period.from && span.to <= period.to)
}

/// 처음 나온 때가 그 시기로 확인된 곡만. 같은 곡의 더 오래된 영상을 찾아 보고(옛 곡을 다시 올린 것 거르기),
/// 고른 영상의 정확한 날짜를 늘 묻는다 — 음원의 공개 연도는 거기에만 있다. 어림값은 뺄 때만 쓰고 넣을 때는 쓰지 않는다.
async fn in_period(
    batch: Vec<Song>,
    period: &Period,
    today: NaiveDate,
    curated: &Curated,
    runner: &Runner<'_>,
) -> Vec<Song> {
    let others = join_all(batch.iter().map(|song| async move {
        let query = clip_to(&format!("{} {}", song.title, song.by), 100);
        let hits = runner.find(&Find { query, count: 10, by_views: false, this_year: false }).await?;
        // 아무것도 안 나왔으면 찾아 본 것이 아니다.
        (!hits.is_empty()).then(|| {
            hits.into_iter()
                .filter(|hit| {
                    hit.track.content_id != song.track.content_id
                        && holds_title(&hit.track, &song.title)
                        // 한 글자 이름(「비」)은 누구 곡인지 가릴 수 없다 — 제목이 같으면 증거로 친다(빼는 쪽으로만 틀린다).
                        && (sound::credits(&hit.track, &song.by)
                            || normalize(&song.by).chars().count() < 2
                            || (!curated.singer.trim().is_empty() && curated.sung_here(&hit.track)))
                })
                .collect::<Vec<_>>()
        })
    }))
    .await;
    let mut ask: Vec<String> = Vec::new();
    for (song, others) in batch.iter().zip(&others) {
        let Some(others) = others else { continue };
        if others.iter().any(|hit| spans_of(hit, today).iter().any(|span| span.to < period.from)) {
            continue;
        }
        ask.push(song.track.content_id.clone());
        ask.extend(
            others
                .iter()
                .filter(|hit| {
                    spans_of(hit, today).iter().all(|span| span.from < period.from && span.to >= period.from)
                })
                .take(4)
                .map(|hit| hit.track.content_id.clone()),
        );
    }
    let dates: HashMap<String, VideoDates> = if ask.is_empty() {
        HashMap::new()
    } else {
        // 한 번에 넷씩 — 하나가 실행 제한(30초)을 넘기지 않게.
        let parts = join_all(ask.chunks(4).map(|ids| runner.run(runner.sources.dates(ids)))).await;
        parts.into_iter().flatten().flatten().collect()
    };
    batch
        .into_iter()
        .zip(others)
        .filter_map(|(mut song, others)| {
            let known = |id: &str, listed: Vec<Span>| match dates.get(id).map(date_spans) {
                Some(exact) if !exact.is_empty() => exact,
                _ => listed,
            };
            let mut seen = known(&song.track.content_id, Vec::new());
            // 정확한 날짜를 못 얻었으면 확인하지 못한 것이다.
            if !seen.iter().any(|span| span.from >= period.from && span.to <= period.to) {
                return None;
            }
            for hit in others? {
                // 날짜를 끝내 모르는 영상은 증거가 아니다. 어림값이 걸치면 [`first_out`] 이 확인 못 한 것으로 본다.
                seen.extend(known(&hit.track.content_id, spans_of(&hit, today)));
            }
            // 가장 이른 증거가 처음 나온 해다.
            song.year = seen
                .iter()
                .min_by_key(|span| span.to)
                .filter(|span| span.from.year() == span.to.year())
                .map(|span| span.to.year());
            first_out(period, &seen).then_some(song)
        })
        .collect()
}

fn spans_of(hit: &SearchHit, today: NaiveDate) -> Vec<Span> {
    hit.published.and_then(|at| upload_span(at, today)).into_iter().collect()
}

// ───────────────────────── 프롬프트 ─────────────────────────

const CURATE_SYSTEM: &str = "You choose songs for a Discord music bot used by a group of Korean friends. The request asks \
for several songs that fit a description: a mood, situation, language, genre, singer, period, popularity, or any mix. \
Every song you name is looked up on YouTube and dropped if it does not exist, so name only real songs you are sure of, \
with the title and artist in their original script, and never invent one. \
kind: \"songs\" normally. \"one_song\" only when whole_phrase is given and that phrase is itself the title of one real song \
(\"너의 노래\", \"별 다섯 개\"), or a song title followed by the word 노래 (\"밤편지 노래\"); a singer, genre or mood followed by 노래 \
is \"songs\". \"not_music\" when they clearly want something other than music (food, movies, games to play). \
singer: when they named a singer, group, producer or singing-voice character, its name in the original script as YouTube \
titles write it (요네즈 켄시 = 米津玄師, 미쿠 / 하츠네 미쿠 = 初音ミク, 뉴진스 = NewJeans), else empty. Speech recognition may have \
garbled it (\"하츠네 미꾸\", \"하치네 미쿠\"); resolve it to the real name. singer_names: up to 4 other spellings found in video \
titles (Hatsune Miku, 하츠네 미쿠, ミク). voice_synth: true only for singing-voice software characters used by many producers \
(初音ミク, 重音テト, GUMI, 可不); they then mean original songs sung by that voice, and artist must be the producer. \
charts: at most 2 names copied exactly from available_charts whose songs suit the request; always choose one for \
\"요즘 인기곡\" style requests (their language or country; Korean if unsaid) and when a genre chart matches; else empty. \
searches: at most 2 YouTube queries that list single songs, only when a singer, period or popularity is asked and the \
singer's name alone is not enough; else empty. \
songs: suggest_count songs that fit, best first, each with title and artist. Follow every condition they said. Lean on \
the taste shown by recently_played, but never repeat a song from recently_played, in_queue or already_shown, not even \
another version. Suggest songs many people listen to: unless they ask for little-known songs, each needs at least \
min_views YouTube views and is dropped otherwise. Use many different artists unless they named one, and do not always \
answer with the same famous few. If period is given, only songs first released in it; leave songs empty when \
you know none. Prefer original recordings unless they ask for covers, remixes or live versions. \
about: one short casual Korean phrase (under 25 letters) saying what you picked, e.g. \"비 오는 날 어울리는 잔잔한 곡으로 골랐어요\".";

const JUDGE_SYSTEM: &str = "You filter YouTube videos for a Discord music bot. You get a request for several songs and \
numbered videos found on YouTube. Return in fits only the videos that play one full song and meet every condition of the \
request, best first, at most limit of them. Leave out: anything that is not one song (talk, news, trailers, mixes, albums, \
dance practice, shorts, reactions), covers, remixes and live versions unless the request asks for them, repeats of the same \
song, and songs by someone other than the singer when a singer is given. If voice_synth is true, keep only original songs \
sung by that voice and leave out covers by human singers and that voice covering older songs. If period is given, leave out \
every song you know was first released before or after it, even when this video was uploaded in it (re-uploads, remasters, \
anniversary versions); when you do not know the song, keep it, because the bot checks dates itself. For each kept video \
give number, title (only the song's title, copied from the video title) and by (the artist; for voice_synth the producer). \
When the same song appears \
more than once, keep the artist's own or official upload. Keep a video when only its popularity or date is unclear.";

fn told(tracks: &[TrackRef]) -> Value {
    json!(tracks.iter().take(TOLD_TITLES).map(|track| clip_to(track.display_title(), 60)).collect::<Vec<_>>())
}

/// 부탁한 말·조건·곡 제목뿐이다. 사람 이름이나 다른 대화는 넣지 않는다.
fn asked(want: &Want) -> serde_json::Map<String, Value> {
    let mut data = serde_json::Map::new();
    data.insert("request".into(), json!(clip_to(&want.words, 200)));
    data.insert("today".into(), json!(want.today.to_string()));
    data.insert("typed_in_chat".into(), json!(want.typed));
    if let Some(period) = &want.scope.period {
        data.insert("period".into(), json!({ "from": period.from.to_string(), "to": period.to.to_string() }));
    }
    let mut leaning = Vec::new();
    for (on, name) in [
        (want.scope.recent, "newer songs first"),
        (want.scope.popular, "popular songs"),
        (want.scope.random, "random mix"),
        (want.scope.hidden, "little-known songs"),
    ] {
        if on {
            leaning.push(name);
        }
    }
    if !leaning.is_empty() {
        data.insert("leaning".into(), json!(leaning));
    }
    data
}

pub fn curate_request(want: &Want, around: &Around) -> Value {
    let mut data = asked(want);
    data.insert("suggest_count".into(), json!(want.count + 4));
    if !want.scope.hidden {
        data.insert("min_views".into(), json!(FLOOR));
    }
    if let Some(whole) = &want.whole {
        data.insert("whole_phrase".into(), json!(clip(whole)));
    }
    if !around.recent.is_empty() {
        data.insert("recently_played".into(), told(&around.recent));
    }
    if !around.queue.is_empty() {
        data.insert("in_queue".into(), told(&around.queue));
    }
    if !around.shown.is_empty() {
        data.insert("already_shown".into(), told(&around.shown));
    }
    data.insert("available_charts".into(), json!(around.charts));
    let text = json!({ "type": "string" });
    let texts = json!({ "type": "array", "items": text });
    let mut body = request_body(
        CURATE_SYSTEM,
        Value::Object(data).to_string(),
        json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": ["songs", "one_song", "not_music"] },
                "singer": text,
                "singer_names": texts,
                "voice_synth": { "type": "boolean" },
                "charts": texts,
                "searches": texts,
                "songs": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": { "title": text, "artist": text },
                        "required": ["title", "artist"],
                        "additionalProperties": false
                    }
                },
                "about": text
            },
            "required": ["kind", "singer", "singer_names", "voice_synth", "charts", "searches", "songs", "about"],
            "additionalProperties": false
        }),
    );
    // 곡 목록이라 한 곡 추론보다 길다.
    body["max_tokens"] = json!(4096);
    body
}

pub fn judge_request(want: &Want, curated: &Curated, lines: &[String], limit: usize) -> Value {
    let mut data = asked(want);
    data.insert("limit".into(), json!(limit));
    if !curated.singer.trim().is_empty() {
        data.insert("singer".into(), json!(clip(curated.singer.trim())));
        data.insert("voice_synth".into(), json!(curated.voice_synth));
    }
    let videos: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| json!({ "number": index + 1, "video": clip_to(line, 200) }))
        .collect();
    data.insert("videos".into(), json!(videos));
    let mut body = request_body(
        JUDGE_SYSTEM,
        Value::Object(data).to_string(),
        json!({
            "type": "object",
            "properties": {
                "fits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "number": { "type": "integer" },
                            "title": { "type": "string" },
                            "by": { "type": "string" }
                        },
                        "required": ["number", "title", "by"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["fits"],
            "additionalProperties": false
        }),
    );
    // 후보마다 따지느라 생각이 길어진다 — 2027-01-01 실제로 후보 40개에서 14초를 넘겨 한 곡도 못 골랐다. 한 줄씩 거르기만 하면 된다.
    body["thinking"] = json!({ "type": "disabled" });
    body["max_tokens"] = json!(4096);
    body
}

pub fn read_curated(body: &str) -> Result<(Curated, Usage), String> {
    let (value, usage) = structured_text(body)?;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let texts = |key: &str| -> Vec<String> {
        value
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect()
    };
    let kind = match text(&value, "kind").as_str() {
        "songs" => CuratedKind::Songs,
        "one_song" => CuratedKind::OneSong,
        "not_music" => CuratedKind::NotMusic,
        other => return Err(format!("알 수 없는 kind: {other}")),
    };
    let songs = value
        .get("songs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|song| Idea { title: text(song, "title"), artist: text(song, "artist") })
        .filter(|idea| !idea.title.is_empty())
        .collect();
    Ok((
        Curated {
            kind,
            singer: text(&value, "singer"),
            singer_names: texts("singer_names").into_iter().take(4).collect(),
            voice_synth: value.get("voice_synth").and_then(Value::as_bool).unwrap_or(false),
            charts: texts("charts"),
            searches: texts("searches").into_iter().take(2).collect(),
            songs,
            about: text(&value, "about"),
        },
        usage,
    ))
}

pub fn read_fits(body: &str, shown: usize) -> Result<(Vec<Fit>, Usage), String> {
    let (value, usage) = structured_text(body)?;
    let fits = value.get("fits").and_then(Value::as_array).ok_or("답에 fits 가 없어요")?;
    let text = |fit: &Value, key: &str| fit.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    Ok((
        fits.iter()
            .filter_map(|fit| {
                let number = usize::try_from(fit.get("number")?.as_i64()?).ok()?;
                (1..=shown).contains(&number).then(|| Fit {
                    index: number - 1,
                    title: text(fit, "title"),
                    by: text(fit, "by"),
                })
            })
            .collect(),
        usage,
    ))
}

#[cfg(test)]
#[path = "pick_tests.rs"]
mod tests;
