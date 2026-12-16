//! 말로 한 곡 요청 → 실제 곡 추론. 받아쓰기가 깨져도 사용자가 원한 곡을 찾는다.
//!
//! **왜 필요한가.** 음성 받아쓰기(STT)는 일본어·영어 곡명을 한국어 발음으로 적고, 그마저 자주
//! 틀린다. 「보쿠노코토 틀어줘」가 「헤이 음악볶 일본 노래 틀어줘」로 받아써지면 그대로 검색해서
//! J-팝 모음 영상이 담겼다(2026-12 실제 로그). 사람이라면 「보쿠노코토 = 僕のこと」를 바로 안다.
//!
//! **흐름 (Claude 호출은 최대 2번, 응답은 structured outputs).**
//!
//! 1. **계획** — 받아쓴 문장(원문 전체·다른 언어로 다시 받아쓴 곡명), 서버 최근 곡·대기열을 주고
//!    「실제로 원한 곡」의 검색어 1~3개를 받는다. 너무 막연하면(「일본 노래」, 「아무거나」)
//!    되물을 질문을 받는다.
//! 2. **검색** — 검색어마다 유튜브 후보를 모아 [`rank`] 규칙(원곡 우선, 긴 모음 빼기)으로 줄 세운다.
//! 3. **고르기** — 후보 목록을 다시 보여 주고 한 곡을 고르게 한다. 확신이 낮으면 「○○ 맞아?」.
//!    계획 단계에서 확신이 높고 맨 위 후보가 그 곡이 분명하면 이 호출은 건너뛴다.
//!
//! **원래 검색은 처음부터 같이 돈다**(같은 [`rank`] 규칙). AI 가 실패하거나(키 없음·HTTP 오류·
//! 형식 오류) 원래 검색이 끝난 뒤 [`DEFAULT_EXTRA`](3초)를 넘기면 원래 검색 결과를 쓴다 —
//! 추가로 기다리는 시간이 없다.
//!
//! 음성 비서 내부 API(`web::voice_api`)와 음악봇이 직접 듣는 길이 **둘 다 이 모듈을 쓴다.**
//! 앱에 붙는 입구는 [`resolve_spoken`] 하나다.

pub mod rank;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::media::ytdlp::SearchHit;
use crate::models::TrackRef;
use rank::{Ranked, Ranking, Wants};

/// 전역으로 끄는 스위치. `0`/`false`/`off` 면 키가 있어도 끈다. 기본은 **켜짐(키가 있을 때)**.
pub const ENV_SWITCH: &str = "MUSICBOT_VOICE_SMART_SEARCH";

pub const MODEL: &str = "claude-haiku-5-5";
const API_URL: &str = "https://api.anthropic.com/v1/messages";
const API_VERSION: &str = "2026-10-21";

/// Haiku 5.5 단가(달러 / 100만 토큰, 프롬프트 10만 토큰 이하). 로그의 「1회 비용」 계산용.
pub const PRICE_INPUT_PER_MTOK: f64 = 0.10;
pub const PRICE_OUTPUT_PER_MTOK: f64 = 0.50;

/// 원래 검색이 끝난 뒤 AI 를 더 기다려 주는 시간. 넘으면 원래 검색 결과로 간다.
pub const DEFAULT_EXTRA: Duration = Duration::from_secs(3);
/// 원래 검색이 안 끝나도 AI 쪽은 이 시간을 넘기지 않는다.
pub const HARD_CAP: Duration = Duration::from_secs(9);
/// HTTP 한 번의 시간 제한.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// 검색어 하나당 후보 수.
pub const SEARCH_COUNT: usize = 5;
/// 후보가 전부 길거나 모음이라 빠졌을 때 다시 검색하는 수.
pub const WIDE_SEARCH_COUNT: usize = 15;
/// 고르기 단계에 보여 줄 후보 수 상한.
pub const MAX_CANDIDATES: usize = 10;
/// 검색어 수 상한. 보조 PC 실측에서 yt-dlp 3개를 동시에 돌리면 서로 느려져 2개로 줄였다.
pub const MAX_QUERIES: usize = 2;
/// 프롬프트에 넣을 최근 곡·대기열 수.
pub const CONTEXT_RECENT: usize = 12;
pub const CONTEXT_QUEUE: usize = 6;
/// 한 줄 최대 길이(문자).
const LINE_CHARS: usize = 90;

// ───────────────────────── 입력·출력 ─────────────────────────

/// 추론 입력. `query` 는 음성 비서가 잘라 낸 곡명 부분이다(없으면 원문 전체).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongAsk {
    /// 원래 검색에 쓰는 말. 추론이 안 되면 이걸 그대로 검색한다.
    pub query: String,
    /// 그 발화의 받아쓰기 원문 전체(호출어·동사 포함).
    pub transcript: Option<String>,
    /// 곡명 부분을 일본어·영어로 다시 받아쓴 것(있을 때만).
    pub title_alt: Option<String>,
    /// 요청한 사람 이름(표시용).
    pub requester: String,
    /// 서버 최근 재생·자동추천 곡(`제목 — 아티스트`), 최신이 앞.
    pub recent: Vec<String>,
    /// 지금 곡과 대기열.
    pub queue: Vec<String>,
    /// 이보다 긴 영상은 사용자가 따로 말하지 않으면 빼는 상한(분).
    pub max_minutes: u32,
}

impl Default for SongAsk {
    fn default() -> Self {
        Self {
            query: String::new(),
            transcript: None,
            title_alt: None,
            requester: String::new(),
            recent: Vec::new(),
            queue: Vec::new(),
            max_minutes: rank::DEFAULT_MAX_MINUTES,
        }
    }
}

impl SongAsk {
    /// 사용자가 말로 바란 것(커버·리믹스·라이브·모음).
    pub fn wants(&self) -> Wants {
        Wants::from_texts(
            [
                Some(self.query.as_str()),
                self.transcript.as_deref(),
                self.title_alt.as_deref(),
            ]
            .into_iter()
            .flatten(),
        )
    }
}

/// 1단계 — 계획.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub kind: PlanKind,
    pub title: String,
    pub artist: String,
    pub queries: Vec<String>,
    pub confidence: Confidence,
    /// 무엇을 가리키는지 모를 때 되물을 한 문장(한국어).
    pub question: String,
    /// 추천으로 골랐을 때 대답에 붙일 짧은 말(예: 「신나는 노래로 골랐어」).
    pub note: String,
}

/// 요청의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    /// 특정 곡을 말했다(받아쓰기가 깨졌어도).
    Song,
    /// 곡명 없이 분위기·장르·언어만 말했다(「일본 노래」, 「신나는 거」, 「아무거나」) —
    /// 되묻지 않고 Claude 가 한 곡을 골라 담는다(오너 규칙 2026-12-16).
    Recommend,
    /// 가리키는 대상을 알 수 없다(「이거 틀어줘」) — 되묻는다.
    Unclear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    fn parse(value: &str) -> Self {
        match value {
            "high" => Self::High,
            "medium" => Self::Medium,
            _ => Self::Low,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

/// 2단계 — 고르기. `pick` 은 0-based, `None` 이면 맞는 곡이 없다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub pick: Option<usize>,
    pub confident: bool,
    pub reason: String,
}

/// 토큰 수.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input += other.input;
        self.output += other.output;
    }

    pub fn cost_usd(&self) -> f64 {
        self.input as f64 * PRICE_INPUT_PER_MTOK / 1e6
            + self.output as f64 * PRICE_OUTPUT_PER_MTOK / 1e6
    }
}

/// AI 없이 고른 결과(원래 검색 + [`rank`] 규칙).
#[derive(Debug, Clone)]
pub enum PlainPick {
    Track(TrackRef),
    /// 찾은 게 긴 모음 영상뿐이다 — 담을지 되묻는다.
    LongOnly(TrackRef),
    NotFound,
}

/// 추론 결과.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// 꺼져 있다. 호출부는 원래 길로 간다.
    Off,
    /// 한 곡을 골랐다. `confident == false` 면 「○○ 맞아?」라고 되물을 만하다.
    Picked {
        track: TrackRef,
        confident: bool,
        reason: String,
        /// 추천으로 골랐을 때 대답에 붙일 말(「신나는 노래로 골랐어」).
        note: Option<String>,
    },
    /// 무엇을 가리키는지 모른다. 이 질문을 되묻는다.
    Unclear { question: String },
    /// 찾은 게 긴 모음 영상뿐이다.
    LongOnly { track: TrackRef },
    /// 추론 실패·시간 초과. 원래 검색 결과로 간다.
    Fallback { reason: String, baseline: PlainPick },
}

/// 로그·결과표용 기록.
#[derive(Debug, Clone)]
pub struct Report {
    pub outcome: Outcome,
    pub queries: Vec<String>,
    pub calls: u8,
    pub usage: Usage,
    /// 단계별 시간(계획·검색·고르기). 시간 초과로 끊겼으면 끝난 단계까지만.
    pub stages: Vec<(&'static str, Duration)>,
    pub elapsed: Duration,
}

impl Report {
    /// INFO 한 줄: 받아쓴 말 → 추론 검색어 → 고른 곡과 이유.
    ///
    /// `ask` 가 `None` 이면 받아쓴 말과 검색어를 빼고 남긴다(음악봇 직접 듣기 — 받아쓴 글을 남기지 않는다).
    pub fn log_line(&self, ask: Option<&SongAsk>) -> String {
        let heard = match ask {
            Some(ask) => {
                let heard = ask.transcript.as_deref().unwrap_or(&ask.query);
                let alt = ask
                    .title_alt
                    .as_deref()
                    .map(|alt| format!(" (다시 받아쓰기 \"{alt}\")"))
                    .unwrap_or_default();
                let queries = if self.queries.is_empty() {
                    "-".to_string()
                } else {
                    self.queries.join(" | ")
                };
                format!("\"{heard}\"{alt} → [{queries}]")
            }
            None => format!("(받아쓴 말 생략, 검색어 {}개)", self.queries.len()),
        };
        let plain = |pick: &PlainPick| match pick {
            PlainPick::Track(track) => format!("\"{}\"", track.display_title()),
            PlainPick::LongOnly(track) => format!("긴 영상뿐 \"{}\"", track.display_title()),
            PlainPick::NotFound => "결과 없음".into(),
        };
        let result = match &self.outcome {
            Outcome::Off => "추론 꺼짐".to_string(),
            Outcome::Picked {
                track,
                confident,
                reason,
                note,
            } => format!(
                "\"{}\"{}{} — {reason}",
                track.display_title(),
                if *confident { "" } else { " (확신 낮음)" },
                note.as_deref()
                    .map(|note| format!(" [추천: {note}]"))
                    .unwrap_or_default()
            ),
            Outcome::Unclear { question } => format!("대상을 모름, 되묻기: {question}"),
            Outcome::LongOnly { track } => {
                format!("긴 모음 영상뿐 \"{}\" — 되묻기", track.display_title())
            }
            Outcome::Fallback { reason, baseline } => {
                format!("원래 검색으로 ({reason}) → {}", plain(baseline))
            }
        };
        let stages = if self.stages.is_empty() {
            String::new()
        } else {
            format!(
                " ({})",
                self.stages
                    .iter()
                    .map(|(name, took)| format!("{name} {:.1}", took.as_secs_f64()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        format!(
            "음성 곡 추론: {heard} → {result} · {:.1}초{stages} · Claude {}회 · 토큰 {}/{} (${:.5})",
            self.elapsed.as_secs_f64(),
            self.calls,
            self.usage.input,
            self.usage.output,
            self.usage.cost_usd()
        )
    }
}

// ───────────────────────── 바깥과 닿는 부분 ─────────────────────────

/// Claude 쪽. 실제로는 [`AnthropicBrain`], 시험에서는 가짜를 꽂는다.
pub trait SongBrain: Send + Sync {
    fn plan<'a>(&'a self, ask: &'a SongAsk) -> BoxFuture<'a, Result<(Plan, Usage), String>>;
    fn choose<'a>(
        &'a self,
        ask: &'a SongAsk,
        plan: &'a Plan,
        candidates: &'a [String],
    ) -> BoxFuture<'a, Result<(Choice, Usage), String>>;
}

/// 유튜브 검색. 실제로는 yt-dlp `ytsearchN`.
pub trait SongSearch: Send + Sync {
    fn search<'a>(&'a self, query: &'a str, count: usize) -> BoxFuture<'a, Vec<SearchHit>>;
}

impl SongSearch for crate::media::ytdlp::YtDlp {
    fn search<'a>(&'a self, query: &'a str, count: usize) -> BoxFuture<'a, Vec<SearchHit>> {
        Box::pin(self.search_hits(query, count))
    }
}

/// 원래 검색 — AI 없이 [`rank`] 규칙만으로 고른다. 전부 길거나 모음이면 넓게 한 번 더 찾는다.
pub async fn plain_pick(ask: &SongAsk, search: &dyn SongSearch) -> PlainPick {
    let wants = ask.wants();
    let first = search.search(&ask.query, SEARCH_COUNT).await;
    let ranking = rank::rank(std::slice::from_ref(&first), wants, ask.max_minutes);
    if let Some(best) = ranking.kept.first() {
        return PlainPick::Track(best.track().clone());
    }
    let wide = if first.is_empty() {
        Vec::new()
    } else {
        search.search(&ask.query, WIDE_SEARCH_COUNT).await
    };
    let ranking = rank::rank(&[first, wide], wants, ask.max_minutes);
    match (ranking.kept.first(), ranking.long_only.first()) {
        (Some(best), _) => PlainPick::Track(best.track().clone()),
        (None, Some(long)) => PlainPick::LongOnly(long.track().clone()),
        (None, None) => PlainPick::NotFound,
    }
}

// ───────────────────────── 본체 ─────────────────────────

#[derive(Clone)]
pub struct SongInfer {
    brain: Option<Arc<dyn SongBrain>>,
    extra: Duration,
    hard_cap: Duration,
}

impl std::fmt::Debug for SongInfer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 키는 brain 안에 있다. 절대 찍지 않는다.
        formatter
            .debug_struct("SongInfer")
            .field("enabled", &self.is_enabled())
            .finish_non_exhaustive()
    }
}

impl SongInfer {
    pub fn disabled() -> Self {
        Self {
            brain: None,
            extra: DEFAULT_EXTRA,
            hard_cap: HARD_CAP,
        }
    }

    pub fn with_brain(brain: Arc<dyn SongBrain>, extra: Duration, hard_cap: Duration) -> Self {
        Self {
            brain: Some(brain),
            extra,
            hard_cap,
        }
    }

    /// 키 파일(자동추천 AI 필터와 같은 파일)과 스위치로 만든다. 두 번째 값은 기동 로그 한 줄
    /// (**키 값은 들어가지 않는다**).
    pub fn from_env(data_root: &Path) -> (Self, String) {
        let off = std::env::var(ENV_SWITCH)
            .ok()
            .is_some_and(|value| switch_off(&value));
        if off {
            return (
                Self::disabled(),
                format!("음성 곡 추론: 꺼짐 ({ENV_SWITCH})"),
            );
        }
        let Some((key, source)) = crate::player::drift_filter::load_api_key(data_root) else {
            return (
                Self::disabled(),
                "음성 곡 추론: API 키가 없어서 꺼 둡니다 (받아쓴 말 그대로 검색)".into(),
            );
        };
        match AnthropicBrain::new(key) {
            Ok(brain) => (
                Self::with_brain(Arc::new(brain), DEFAULT_EXTRA, HARD_CAP),
                format!("음성 곡 추론: 켜짐 ({MODEL}, {source})"),
            ),
            Err(error) => (
                Self::disabled(),
                format!("음성 곡 추론: HTTP 클라이언트를 못 만들어 꺼 둡니다: {error}"),
            ),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.brain.is_some()
    }

    /// 추론한다. **에러를 올리지 않는다** — 실패하면 `Fallback` 에 원래 검색 결과를 담아 준다.
    pub async fn infer(&self, ask: &SongAsk, search: &dyn SongSearch) -> Report {
        let started = Instant::now();
        let Some(brain) = &self.brain else {
            return Report {
                outcome: Outcome::Off,
                queries: Vec::new(),
                calls: 0,
                usage: Usage::default(),
                stages: Vec::new(),
                elapsed: started.elapsed(),
            };
        };
        // 원래 검색과 AI 를 같이 돌린다.
        let progress = std::sync::Mutex::new(Progress::default());
        let mut baseline_fut: BoxFuture<'_, PlainPick> = Box::pin(plain_pick(ask, search));
        let mut smart_fut: BoxFuture<'_, Result<Outcome, String>> =
            Box::pin(smart(brain.as_ref(), ask, search, &progress));
        let hard = tokio::time::sleep(self.hard_cap);
        tokio::pin!(hard);
        let mut baseline: Option<PlainPick> = None;
        let mut grace: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
        let report = |outcome: Outcome| {
            let progress = std::mem::take(&mut *progress.lock().unwrap());
            Report {
                outcome,
                queries: progress.queries,
                calls: progress.calls,
                usage: progress.usage,
                stages: progress.stages,
                elapsed: started.elapsed(),
            }
        };
        // 시간이 넘었다 — 검색까지 끝났으면 그 1순위, 아니면 원래 검색.
        let late = |reason: String, baseline: PlainPick| -> Outcome {
            match progress.lock().unwrap().best.take() {
                Some(best) => best,
                None => Outcome::Fallback { reason, baseline },
            }
        };
        let outcome = loop {
            tokio::select! {
                found = &mut baseline_fut, if baseline.is_none() => {
                    baseline = Some(found);
                    grace = Some(Box::pin(tokio::time::sleep(self.extra)));
                }
                done = &mut smart_fut => {
                    break match done {
                        Ok(outcome) => outcome,
                        Err(reason) => {
                            // AI 가 실패했다 — 원래 검색을 기다려 그걸로 간다.
                            let found = match baseline.take() {
                                Some(found) => found,
                                None => baseline_fut.await,
                            };
                            Outcome::Fallback { reason, baseline: found }
                        }
                    };
                }
                _ = async { grace.as_mut().expect("grace").await }, if grace.is_some() => {
                    let reason = format!("원래 검색보다 {}초 넘게 걸림", self.extra.as_secs_f64());
                    break late(reason, baseline.take().unwrap_or(PlainPick::NotFound));
                }
                _ = &mut hard => {
                    let reason = format!("{}초 안에 끝나지 않음", self.hard_cap.as_secs_f64());
                    let found = match baseline.take() {
                        Some(found) => found,
                        None => baseline_fut.await,
                    };
                    break late(reason, found);
                }
            }
        };
        drop(smart_fut);
        report(outcome)
    }
}

/// AI 쪽 진행 기록. 시간이 넘어 미래를 버려도 여기 남은 것(검색어·호출 수·토큰·단계별 시간,
/// 검색까지 끝났으면 1순위 후보)은 쓴다.
#[derive(Default)]
struct Progress {
    queries: Vec<String>,
    calls: u8,
    usage: Usage,
    /// (단계, 걸린 시간).
    stages: Vec<(&'static str, Duration)>,
    /// 검색·순위까지 끝났을 때의 1순위 — 고르기가 시간 안에 안 끝나면 이걸 담는다.
    best: Option<Outcome>,
}

async fn smart(
    brain: &dyn SongBrain,
    ask: &SongAsk,
    search: &dyn SongSearch,
    progress: &std::sync::Mutex<Progress>,
) -> Result<Outcome, String> {
    let step = Instant::now();
    progress.lock().unwrap().calls = 1;
    let (plan, usage) = brain
        .plan(ask)
        .await
        .map_err(|error| format!("계획 실패: {error}"))?;
    {
        let mut progress = progress.lock().unwrap();
        progress.usage.add(usage);
        progress.stages.push(("계획", step.elapsed()));
    }
    if plan.kind == PlanKind::Unclear {
        let question = if plan.question.trim().is_empty() {
            "어떤 곡을 틀까? 곡 이름이나 가수를 말해 줘.".to_string()
        } else {
            plan.question.trim().to_string()
        };
        return Ok(Outcome::Unclear { question });
    }
    let note = (plan.kind == PlanKind::Recommend).then(|| {
        if plan.note.trim().is_empty() {
            "분위기에 맞춰 골랐어".to_string()
        } else {
            plan.note.trim().to_string()
        }
    });
    let mut queries = clean_queries(&plan.queries);
    if queries.is_empty() && !plan.title.trim().is_empty() {
        // 검색어를 안 줬어도 제목을 줬으면 그걸로 찾는다(실측: 「아무거나」에서 빈 목록이 왔다).
        queries = clean_queries(&[format!("{} {}", plan.title, plan.artist)]);
    }
    if queries.is_empty() {
        return Err("검색어가 비어 있음".into());
    }
    progress.lock().unwrap().queries = queries.clone();
    let step = Instant::now();
    let wants = ask.wants();
    let mut lists = futures_util::future::join_all(
        queries
            .iter()
            .map(|query| search.search(query, SEARCH_COUNT)),
    )
    .await;
    let mut ranking = rank::rank(&lists, wants, ask.max_minutes);
    if ranking.kept.is_empty() && lists.iter().any(|list| !list.is_empty()) {
        // 전부 길거나 모음이었다 — 첫 검색어로 넓게 다시 찾는다.
        lists.push(search.search(&queries[0], WIDE_SEARCH_COUNT).await);
        ranking = rank::rank(&lists, wants, ask.max_minutes);
    }
    progress
        .lock()
        .unwrap()
        .stages
        .push(("검색", step.elapsed()));
    let Ranking {
        mut kept,
        long_only,
    } = ranking;
    if kept.is_empty() {
        return match long_only.into_iter().next() {
            Some(long) => Ok(Outcome::LongOnly {
                track: long.hit.track,
            }),
            None => Err("추론 검색어로 찾은 곡이 없음".into()),
        };
    }
    // 계획한 곡 제목이 들어간 후보를 앞으로(안정 정렬 — 그 안에서는 원곡 우선 순위 그대로).
    // 실측: 「배드 애플」에서 다른 곡(「Bad Apple (from Lovelight)」)의 인증 채널이 1순위로 올라왔다.
    kept.sort_by_key(|ranked| !title_matches(ranked.track(), &plan.title));
    kept.truncate(MAX_CANDIDATES);
    let first_matches = clean_pick(&kept[0], wants) && matches_plan(kept[0].track(), &plan);
    // 확신이 낮지 않고 1순위가 그 곡이 분명하면 두 번째 호출을 건너뛴다(≈1초 절약).
    if plan.confidence != Confidence::Low && first_matches {
        return Ok(Outcome::Picked {
            track: kept[0].hit.track.clone(),
            confident: true,
            reason: format!("「{}」로 추론, 1순위 후보가 일치", plan_label(&plan)),
            note,
        });
    }
    // 고르기가 시간 안에 안 끝나면 쓸 1순위. 그 곡이 분명하지 않으면 되물을 수 있게 표시한다.
    progress.lock().unwrap().best = Some(Outcome::Picked {
        track: kept[0].hit.track.clone(),
        confident: first_matches || note.is_some(),
        reason: format!(
            "「{}」로 추론, 고르기는 시간이 모자라 1순위",
            kept[0].track().display_title()
        ),
        note: note.clone(),
    });
    let lines: Vec<String> = kept.iter().map(Ranked::describe).collect();
    progress.lock().unwrap().calls = 2;
    let step = Instant::now();
    let (choice, usage) = brain
        .choose(ask, &plan, &lines)
        .await
        .map_err(|error| format!("고르기 실패: {error}"))?;
    {
        let mut progress = progress.lock().unwrap();
        progress.usage.add(usage);
        progress.stages.push(("고르기", step.elapsed()));
    }
    Ok(match choice.pick.filter(|index| *index < kept.len()) {
        Some(index) => Outcome::Picked {
            track: kept[index].hit.track.clone(),
            // 추천은 「그 곡이 맞나」를 물을 일이 없다 — 고른 것이 곧 답이다.
            confident: choice.confident || note.is_some(),
            reason: choice.reason,
            note,
        },
        // 맞는 곡이 없다고 했다 — 1순위 후보로 되묻는다.
        None => Outcome::Picked {
            track: kept[0].hit.track.clone(),
            confident: note.is_some(),
            note,
            reason: if choice.reason.is_empty() {
                "후보 중 확실한 곡이 없음".into()
            } else {
                choice.reason
            },
        },
    })
}

/// 사용자가 바라지 않은 커버·리믹스·라이브가 아니다.
fn clean_pick(ranked: &Ranked, wants: Wants) -> bool {
    let traits = ranked.traits;
    (wants.karaoke || !traits.karaoke)
        && (wants.cover || !traits.cover)
        && (wants.remix || !traits.remix)
        && (wants.live || !traits.live)
}

fn switch_off(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off" | "no"
    )
}

fn plan_label(plan: &Plan) -> String {
    match (plan.title.trim(), plan.artist.trim()) {
        (title, "") => title.to_string(),
        (title, artist) => format!("{title} — {artist}"),
    }
}

fn clean_queries(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for query in raw {
        let query: String = query
            .replace(['\n', '\r'], " ")
            .trim()
            .chars()
            .take(100)
            .collect();
        if query.is_empty()
            || out
                .iter()
                .any(|existing| existing.to_lowercase() == query.to_lowercase())
        {
            continue;
        }
        out.push(query);
        if out.len() == MAX_QUERIES {
            break;
        }
    }
    out
}

/// 비교용 정규화 — 소문자, 글자·숫자만.
fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 후보 제목·채널에 계획한 곡 제목이 들어 있나.
fn title_matches(track: &TrackRef, title: &str) -> bool {
    let title = normalize(title);
    !title.is_empty()
        && normalize(&format!(
            "{} {}",
            track.display_title(),
            track.artist.as_deref().unwrap_or("")
        ))
        .contains(&title)
}

/// 후보가 계획한 곡(제목, 아티스트가 있으면 그것도)과 맞는가.
fn matches_plan(track: &TrackRef, plan: &Plan) -> bool {
    let title = normalize(&plan.title);
    if title.is_empty() {
        return false;
    }
    let haystack = normalize(&format!(
        "{} {}",
        track.display_title(),
        track.artist.as_deref().unwrap_or("")
    ));
    if !haystack.contains(&title) {
        return false;
    }
    let artist = normalize(&plan.artist);
    artist.is_empty() || haystack.contains(&artist)
}

fn clip(text: &str) -> String {
    let text = text.replace(['\n', '\r'], " ");
    if text.chars().count() > LINE_CHARS {
        text.chars().take(LINE_CHARS).collect()
    } else {
        text
    }
}

// ───────────────────────── 프롬프트·요청 ─────────────────────────

const PLAN_SYSTEM: &str = "You help a Discord music bot understand spoken song requests from Korean users. \
The text comes from speech recognition and is often wrong. The wake word (\"헤이 음악봇\") and the verb \
(\"틀어줘\", \"들려줘\") may be garbled (\"음악볶\", \"음악보웃\", \"들어줘\"), and Japanese or English song titles \
are usually written as their Korean pronunciation, often misheard \
(보쿠노코토 = 僕のこと, 야라라라 = ヤラララ YARARARA, 요루니카케루 = 夜に駆ける, 배드 애플 = Bad Apple, 아이도루 = アイドル). \
Work out which real song the speaker most likely meant. The server's recently played tracks and queue show what \
people here actually listen to; prefer a song from there when the sounds fit, but do not force a match. \
If title_alt is given, it is the same speech re-recognized as Japanese or English and is often closer to the real title. \
Return 1-3 YouTube search queries for that song, most likely first, written in the song's original script \
(e.g. \"僕のこと Mrs. GREEN APPLE\"). Search for the original recording unless the speaker asked for a cover, \
remix, live, karaoke or compilation; if they did, put that word in every query (e.g. \"밤편지 cover\"). Put the real title and artist in title and artist (artist may be empty). \
kind: \"song\" when they named a song (even if garbled). \"recommend\" when they named no song but a mood, genre, \
language, situation or \"anything\" (\"일본 노래\", \"신나는 노래\", \"비 오는 날 듣기 좋은 거\", \"요즘 유행하는 노래\", \
\"아무거나\"): then choose one specific well-known song that fits, leaning on the server's recent tracks for taste, \
avoid songs already in the queue, give queries for that song, and write note, a short casual Korean phrase \
saying how you chose (e.g. \"신나는 노래로 골랐어\"). \"unclear\" only when they point at something you cannot know \
(\"이거 틀어줘\", \"아까 그거\") or the words are too broken to guess anything; then write question, one short casual \
Korean sentence asking which song. confidence: high when you are sure of the exact song, medium when it is a good \
guess, low when unsure (for recommend, how well the song fits).";

const CHOOSE_SYSTEM: &str = "You pick the YouTube video that plays the song a listener asked for by voice. \
You get what they said (speech recognition, may be garbled), the song you guessed earlier, and numbered candidates \
already sorted by the bot's own ranking. Rules: prefer the original recording of that one song: the artist's \
official channel (✓), a \"- Topic\" channel, or an Official MV / Official Audio; when candidates are otherwise \
similar, prefer the one with more views. Pick a cover, \"불러봤다\", 歌ってみた, remix, nightcore or live version \
only if the listener asked for one (listed under \"They asked for\"); if they did, prefer that kind. \
Return pick = the candidate number, or 0 if none is that song. Set confident to false when you are not sure \
the picked song is what they meant, so the bot will ask \"이 곡 맞아?\". reason: one short Korean phrase.";

fn plan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": ["song", "recommend", "unclear"] },
            "title": { "type": "string" },
            "artist": { "type": "string" },
            "queries": { "type": "array", "items": { "type": "string" } },
            "confidence": { "type": "string", "enum": ["high", "medium", "low"] },
            "question": { "type": "string" },
            "note": { "type": "string" }
        },
        "required": ["kind", "title", "artist", "queries", "confidence", "question", "note"],
        "additionalProperties": false
    })
}

fn choose_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pick": { "type": "integer" },
            "confident": { "type": "boolean" },
            "reason": { "type": "string" }
        },
        "required": ["pick", "confident", "reason"],
        "additionalProperties": false
    })
}

/// 1단계 사용자 메시지.
pub fn build_plan_prompt(ask: &SongAsk) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "query (the song part the assistant cut out): {}\n",
        clip(&ask.query)
    ));
    if let Some(transcript) = ask.transcript.as_deref() {
        text.push_str(&format!("full transcript: {transcript}\n"));
    }
    if let Some(alt) = ask.title_alt.as_deref() {
        text.push_str(&format!("title_alt: {}\n", clip(alt)));
    }
    if !ask.requester.is_empty() {
        text.push_str(&format!("requester: {}\n", clip(&ask.requester)));
    }
    push_list(
        &mut text,
        "Server recently played (newest first)",
        &ask.recent,
    );
    push_list(&mut text, "Now playing and queue", &ask.queue);
    text
}

fn push_list(text: &mut String, label: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    text.push_str(label);
    text.push_str(":\n");
    for line in lines {
        text.push_str("- ");
        text.push_str(&clip(line));
        text.push('\n');
    }
}

fn wants_label(wants: Wants) -> String {
    let mut parts = Vec::new();
    if wants.cover {
        parts.push("cover");
    }
    if wants.remix {
        parts.push("remix");
    }
    if wants.live {
        parts.push("live");
    }
    if wants.long {
        parts.push("compilation/long video");
    }
    if parts.is_empty() {
        "nothing special (original recording)".into()
    } else {
        parts.join(", ")
    }
}

/// 2단계 사용자 메시지. 번호는 1부터.
pub fn build_choose_prompt(ask: &SongAsk, plan: &Plan, candidates: &[String]) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "They said: {}\n",
        ask.transcript.as_deref().unwrap_or(&ask.query)
    ));
    if let Some(alt) = ask.title_alt.as_deref() {
        text.push_str(&format!("title_alt: {alt}\n"));
    }
    text.push_str(&format!("They asked for: {}\n", wants_label(ask.wants())));
    text.push_str(&format!(
        "Your {}: {} (confidence {})\n",
        if plan.kind == PlanKind::Recommend {
            "recommendation (they named no song)"
        } else {
            "guess"
        },
        plan_label(plan),
        plan.confidence.as_str()
    ));
    text.push_str("Candidates:\n");
    for (index, candidate) in candidates.iter().enumerate() {
        text.push_str(&format!("{}. {}\n", index + 1, candidate));
    }
    text
}

fn request_body(system: &str, user: String, schema: Value) -> Value {
    json!({
        "model": MODEL,
        "max_tokens": 2048,
        "thinking": { "type": "adaptive" },
        "system": system,
        "output_config": {
            "effort": "low",
            "format": { "type": "json_schema", "schema": schema }
        },
        "messages": [ { "role": "user", "content": user } ]
    })
}

pub fn build_plan_request(ask: &SongAsk) -> Value {
    request_body(PLAN_SYSTEM, build_plan_prompt(ask), plan_schema())
}

pub fn build_choose_request(ask: &SongAsk, plan: &Plan, candidates: &[String]) -> Value {
    request_body(
        CHOOSE_SYSTEM,
        build_choose_prompt(ask, plan, candidates),
        choose_schema(),
    )
}

/// 응답 본문에서 text 블록의 JSON 과 토큰 수를 꺼낸다. 끝까지 오지 않았으면 실패.
fn structured_text(body: &str) -> Result<(Value, Usage), String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("응답이 JSON 이 아니에요: {error}"))?;
    let stop = value
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    if stop != "end_turn" {
        return Err(format!("응답이 끝까지 오지 않았어요 (stop_reason={stop})"));
    }
    let usage = Usage {
        input: value
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output: value
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    let text = value
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| {
            blocks.iter().find_map(|block| {
                (block.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| block.get("text").and_then(Value::as_str))
                    .flatten()
            })
        })
        .ok_or_else(|| "응답에 text 블록이 없어요".to_string())?;
    let start = text.find('{').ok_or("답에 JSON 객체가 없어요")?;
    let end = text.rfind('}').ok_or("답에 JSON 객체가 없어요")?;
    if end < start {
        return Err("답에 JSON 객체가 없어요".into());
    }
    let parsed = serde_json::from_str(&text[start..=end])
        .map_err(|error| format!("답을 해석하지 못했어요: {error}"))?;
    Ok((parsed, usage))
}

pub fn parse_plan_response(body: &str) -> Result<(Plan, Usage), String> {
    let (value, usage) = structured_text(body)?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let kind = match text("kind").as_str() {
        "song" => PlanKind::Song,
        "recommend" => PlanKind::Recommend,
        "unclear" => PlanKind::Unclear,
        other => return Err(format!("알 수 없는 kind: {other}")),
    };
    let queries = value
        .get("queries")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok((
        Plan {
            kind,
            title: text("title"),
            artist: text("artist"),
            queries,
            confidence: Confidence::parse(&text("confidence")),
            question: text("question"),
            note: text("note"),
        },
        usage,
    ))
}

pub fn parse_choose_response(
    body: &str,
    candidate_count: usize,
) -> Result<(Choice, Usage), String> {
    let (value, usage) = structured_text(body)?;
    let pick = value
        .get("pick")
        .and_then(Value::as_i64)
        .ok_or("답에 pick 이 없어요")?;
    let pick = (pick >= 1 && (pick as usize) <= candidate_count).then(|| pick as usize - 1);
    Ok((
        Choice {
            pick,
            confident: value
                .get("confident")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reason: value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        },
        usage,
    ))
}

/// Anthropic Messages API. Rust 공식 SDK 가 없어서 HTTP 로 직접 부른다(`drift_filter` 와 같은 방식).
pub struct AnthropicBrain {
    client: reqwest::Client,
    api_key: String,
}

impl AnthropicBrain {
    pub fn new(api_key: String) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(CALL_TIMEOUT)
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { client, api_key })
    }

    async fn post(&self, body: &Value) -> Result<String, String> {
        let response = self
            .client
            .post(API_URL)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .json(body)
            .send()
            .await
            // reqwest 오류 문구에는 키가 안 들어간다(헤더는 찍지 않는다).
            .map_err(|error| format!("요청 실패: {error}"))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| format!("응답을 못 읽었어요: {error}"))?;
        if !status.is_success() {
            // 오류 본문에서 type/message 만 뽑는다. 본문 전체를 로그에 남기지 않는다.
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value.get("error").map(|error| {
                        format!(
                            "{}: {}",
                            error.get("type").and_then(Value::as_str).unwrap_or("?"),
                            error.get("message").and_then(Value::as_str).unwrap_or("")
                        )
                    })
                })
                .unwrap_or_default();
            return Err(format!("HTTP {} {detail}", status.as_u16()));
        }
        Ok(text)
    }
}

impl SongBrain for AnthropicBrain {
    fn plan<'a>(&'a self, ask: &'a SongAsk) -> BoxFuture<'a, Result<(Plan, Usage), String>> {
        Box::pin(async move {
            let body = self.post(&build_plan_request(ask)).await?;
            parse_plan_response(&body)
        })
    }

    fn choose<'a>(
        &'a self,
        ask: &'a SongAsk,
        plan: &'a Plan,
        candidates: &'a [String],
    ) -> BoxFuture<'a, Result<(Choice, Usage), String>> {
        Box::pin(async move {
            let body = self
                .post(&build_choose_request(ask, plan, candidates))
                .await?;
            parse_choose_response(&body, candidates.len())
        })
    }
}

// ───────────────────────── 앱 입구 ─────────────────────────

/// 말로 한 요청 하나. 음성 비서 API 와 음악봇 직접 듣기가 이걸 채워 [`resolve_spoken`] 을 부른다.
#[derive(Debug, Clone, Default)]
pub struct Spoken {
    pub query: String,
    pub transcript: Option<String>,
    pub title_alt: Option<String>,
    pub requester: String,
    /// 확인된 곡명(「응, 맞아」 뒤 다시 보낸 요청 등) — 추론하지 않고 원래 검색만 한다.
    pub exact: bool,
    /// 받아쓴 말·검색어를 로그에 남기지 않는다(음악봇 직접 듣기).
    pub quiet: bool,
}

/// [`resolve_spoken`] 결과.
#[derive(Debug, Clone)]
pub enum Resolved {
    /// 담을 곡. `confident == false` 면 되물을 수 있는 쪽이 「○○ 맞아?」라고 물을 만하다.
    Track {
        track: TrackRef,
        confident: bool,
        /// 고른 이유(로그에는 이미 남는다). 직접 듣기 쪽이 화면·대답에 쓸 수 있게 둔다.
        #[allow(dead_code)]
        reason: String,
        /// 추천으로 골랐으면 대답에 붙일 말(「○○ 담았어(신나는 노래로 골랐어)」).
        note: Option<String>,
    },
    /// 무엇을 가리키는지 모른다 — 이 질문으로 되묻는다.
    Unclear { question: String },
    /// 찾은 게 긴 모음 영상뿐 — 「그걸로 담을까?」로 되묻는다. 담겠다고 하면 이 곡의 주소로 다시 요청한다.
    LongOnly { track: TrackRef },
    /// 못 찾았다(사람에게 읽어 줄 문장).
    NotFound(String),
}

/// 긴 모음뿐일 때 되묻는 말.
pub const LONG_ONLY_QUESTION: &str = "찾은 게 긴 모음 영상뿐이야, 그걸로 담을까?";
const NOT_FOUND: &str = "찾은 곡이 없어요. 다른 검색어를 쓰거나 주소를 직접 넣어 주세요.";

/// 서버 최근 곡·대기열을 프롬프트 줄로.
fn guild_context(state: &crate::models::GuildPlayerState) -> (Vec<String>, Vec<String>) {
    let line = |track: &TrackRef| match track.artist.as_deref().map(str::trim) {
        Some(artist) if !artist.is_empty() && !track.display_title().contains(artist) => {
            format!("{} — {artist}", track.display_title())
        }
        _ => track.display_title().to_string(),
    };
    let recent = state
        .recent_tracks
        .iter()
        .rev()
        .take(CONTEXT_RECENT)
        .map(line)
        .collect();
    let queue = state
        .current_item
        .iter()
        .chain(state.upcoming.iter())
        .take(CONTEXT_QUEUE)
        .map(|item| line(&item.track))
        .collect();
    (recent, queue)
}

fn finish(mut track: TrackRef, confident: bool, reason: String, note: Option<String>) -> Resolved {
    track.ensure_source_url();
    Resolved::Track {
        track,
        confident,
        reason,
        note,
    }
}

fn from_plain(pick: PlainPick) -> Resolved {
    match pick {
        PlainPick::Track(track) => finish(track, true, String::new(), None),
        PlainPick::LongOnly(mut track) => {
            track.ensure_source_url();
            Resolved::LongOnly { track }
        }
        PlainPick::NotFound => Resolved::NotFound(NOT_FOUND.into()),
    }
}

/// 말로 한 요청을 한 곡으로.
///
/// - 주소면 원래 길(`resolve_input`)로 바로 찾는다. 재생목록 링크는 호출부가 먼저 거른다.
/// - 추론이 꺼져 있거나(서버 설정·키 없음) `exact` 면 원래 검색 + [`rank`] 규칙(원곡 우선,
///   긴 모음 빼기)으로 고른다.
/// - 아니면 [`SongInfer::infer`] 를 돌리고 INFO 로그 한 줄을 남긴다.
pub async fn resolve_spoken(
    app: &Arc<crate::app::App>,
    guild_id: u64,
    spoken: &Spoken,
) -> Resolved {
    if crate::media::resolver::can_resolve(&spoken.query) {
        use crate::commands::handlers::{ResolveOutcome, resolve_input};
        return match resolve_input(app, &spoken.query).await {
            Ok(ResolveOutcome::Single(track)) => finish(track, true, String::new(), None),
            Ok(ResolveOutcome::Collection(_)) => Resolved::NotFound(
                "재생목록은 음성으로 담을 수 없어요. 한 곡을 말해 주세요.".into(),
            ),
            Err(reason) => Resolved::NotFound(reason),
        };
    }
    let settings = app.remote.load_guild_settings(guild_id);
    let ytdlp = app.ytdlp();
    let mut ask = SongAsk {
        query: spoken.query.clone(),
        transcript: spoken.transcript.clone(),
        title_alt: spoken.title_alt.clone(),
        requester: spoken.requester.clone(),
        max_minutes: settings.voice_max_minutes,
        ..SongAsk::default()
    };
    if !app.song_infer.is_enabled() || spoken.exact || !settings.voice_smart_search {
        return from_plain(plain_pick(&ask, &ytdlp).await);
    }
    let state = app.player.get_state(guild_id).await;
    (ask.recent, ask.queue) = guild_context(&state);
    let report = app.song_infer.infer(&ask, &ytdlp).await;
    app.log.info(
        "SongInfer",
        &report.log_line((!spoken.quiet).then_some(&ask)),
    );
    match report.outcome {
        Outcome::Off => from_plain(plain_pick(&ask, &ytdlp).await),
        Outcome::Picked {
            track,
            confident,
            reason,
            note,
        } => finish(track, confident, reason, note),
        Outcome::Unclear { question } => Resolved::Unclear { question },
        Outcome::LongOnly { mut track } => {
            track.ensure_source_url();
            Resolved::LongOnly { track }
        }
        Outcome::Fallback { baseline, .. } => from_plain(baseline),
    }
}

#[cfg(test)]
mod tests;
