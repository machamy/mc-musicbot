//! 후보 고르기 규칙 — **원곡 우선, 긴 모음은 빼기.** AI 경로와 일반 검색 경로가 같이 쓴다.
//!
//! 오너 규칙(2026-12-16):
//!
//! - 원곡을 우선한다. 공식 아티스트 채널(인증 ✓), `… - Topic` 채널, Official MV/Audio 를 앞에
//!   두고, 비슷하면 조회수가 많은 쪽.
//! - 커버·불러봤다·歌ってみた·리믹스·nightcore·라이브·노래방은 사용자가 직접 그렇게 말했을 때만
//!   고른다 — 말하지 않았으면 감점이 아니라 **후보에서 뺀다.** 말했으면 그쪽을 앞에 둔다.
//! - 길이를 모르는 영상과 생방송은 늘 뺀다(끝나지 않는 방송·길이 상한을 못 지키는 영상).
//! - 모음·플레이리스트·1시간·메들리처럼 긴 영상은 사용자가 따로 말하지 않으면 **후보에서 뺀다**.
//!   길이 상한(서버 설정, 기본 10분)을 넘는 영상도 뺀다. 전부 빠지면 더 넓게 다시 검색하고,
//!   그래도 없으면 「긴 모음 영상뿐인데 담을까?」로 되묻는다.

//!
//! **예외(오너 승인 2026-12-29)**: 들은 말 그대로 찾은 결과의 1위이고 조회수가 [`FAMOUS_VIEWS`] 이상이면 제목에 Remix 가
//! 있어도 남긴다([`rank_literal`]) — 그 제목 자체가 곡 이름인 패러디 곡이 있다(「… (… 존박 Remix)」).

use crate::media::ytdlp::SearchHit;
use crate::models::TrackRef;

/// 길이 상한 기본값(분).
pub const DEFAULT_MAX_MINUTES: u32 = 10;
pub const MIN_MAX_MINUTES: u32 = 3;
pub const MAX_MAX_MINUTES: u32 = 60;
/// 「널리 알려진 곡」으로 보는 조회수.
pub const FAMOUS_VIEWS: u64 = 1_000_000;

/// 사용자가 말로 바란 것. 받아쓴 말(원문·곡명·다시 받아쓰기)에서 읽는다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wants {
    pub cover: bool,
    pub remix: bool,
    pub live: bool,
    /// 노래방·MR·반주. 「커버」와 따로 본다 — 커버를 원해도 노래방 반주를 원한 건 아니다.
    pub karaoke: bool,
    /// 모음·플레이리스트·1시간·메들리·앨범 전체.
    pub long: bool,
}

const WANT_COVER: &[&str] = &[
    "커버",
    "cover",
    "불러",
    "부른",
    "歌ってみた",
    "弾いてみた",
    "피아노",
    "piano",
    "8비트",
    "8bit",
    "어쿠스틱",
    "acoustic",
];
const WANT_KARAOKE: &[&str] = &["노래방", "karaoke", "반주", "mr ", "inst", "오르골"];
const WANT_REMIX: &[&str] = &[
    "리믹스",
    "remix",
    "나이트코어",
    "nightcore",
    "스페드",
    "sped up",
];
const WANT_LIVE: &[&str] = &["라이브", "live", "ライブ", "콘서트", "concert", "직캠"];
const WANT_LONG: &[&str] = &[
    "모음",
    "플레이리스트",
    "playlist",
    "1시간",
    "한시간",
    "한 시간",
    "메들리",
    "medley",
    "앨범 전체",
    "앨범전체",
    "풀앨범",
    "풀 앨범",
    "full album",
    "compilation",
    "작업용",
    "연속",
    "논스톱",
    "nonstop",
    "メドレー",
    "作業用",
];

impl Wants {
    pub fn from_texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        let text: String = texts
            .into_iter()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        Self {
            cover: has(WANT_COVER),
            remix: has(WANT_REMIX),
            live: has(WANT_LIVE),
            // 「MR」은 끝에 올 수 있어서 공백을 붙여 본다.
            karaoke: has(WANT_KARAOKE) || text.trim_end().ends_with("mr"),
            long: has(WANT_LONG),
        }
    }
}

/// 영상 제목·채널로 읽은 성격.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traits {
    pub compilation: bool,
    pub long: bool,
    pub cover: bool,
    pub karaoke: bool,
    pub remix: bool,
    pub live: bool,
    /// `… - Topic` 자동 생성 아티스트 채널(원곡 음원).
    pub topic: bool,
    /// Official MV/Audio·公式.
    pub official: bool,
    pub verified: bool,
    /// 생방송(검색 결과의 `live_status`)이거나 길이를 모른다 — 늘 뺀다.
    pub unbounded: bool,
}

const COMPILATION: &[&str] = &[
    "모음",
    "플레이리스트",
    "playlist",
    "compilation",
    "메들리",
    "medley",
    "メドレー",
    "まとめ",
    "作業用",
    "작업용",
    "노래모음",
    "nonstop",
    "논스톱",
    "1 hour",
    "1hour",
    "1시간",
    "한시간",
    "1時間",
    "耐久",
    "10 hours",
    "10시간",
    "반복재생",
    "연속재생",
    "full album",
    "풀앨범",
    "앨범 전체",
    "best songs",
    "top 10",
    "top 20",
    "top 30",
    "top 50",
    "top 100",
    "광고없는",
];
const COVER: &[&str] = &[
    "cover",
    "커버",
    "불러봤",
    "불러 봤",
    "불러보았",
    "歌ってみた",
    "弾いてみた",
    "叩いてみた",
    "8bit",
    "8-bit",
    "piano ver",
    "피아노 ver",
    "acoustic ver",
];
const KARAOKE: &[&str] = &[
    "karaoke",
    "노래방",
    "instrumental",
    "inst.",
    "(inst)",
    "[inst]",
    " mr",
    "반주",
    "off vocal",
    "music box",
    "오르골",
];
const REMIX: &[&str] = &[
    "remix",
    "리믹스",
    "nightcore",
    "나이트코어",
    "sped up",
    "speed up",
    "slowed",
    "bass boosted",
];
const LIVE: &[&str] = &[
    "live",
    "라이브",
    "ライブ",
    "concert",
    "콘서트",
    "직캠",
    "fancam",
];
const OFFICIAL: &[&str] = &[
    "official",
    "公式",
    "music video",
    "[mv]",
    "(mv)",
    " mv",
    "m/v",
    "뮤직비디오",
    "full audio",
];

/// 노래가 아닌 영상 — 뉴스·강의·리뷰·브이로그 등(제목·채널). AI 가 「무슨 곡인지 모르겠다」고 한 뒤의
/// 받아쓴 말 그대로 검색에서만 쓴다(2026-12-17: 「복구노코토」→ YTN 「수해 복구」 뉴스가 담김).
const NOT_SONG: &[&str] = &[
    "뉴스",
    "news",
    "ytn",
    "kbs",
    "mbc",
    "sbs",
    "jtbc",
    "mbn",
    "tv조선",
    "채널a",
    "연합뉴스",
    "속보",
    "기자",
    "앵커",
    "보도",
    "강의",
    "강좌",
    "lecture",
    "tutorial",
    "튜토리얼",
    "리뷰",
    "review",
    "리액션",
    "reaction",
    "해설",
    "브이로그",
    "vlog",
    "#shorts",
    "shorts",
    "asmr",
    "다큐",
    "인터뷰",
    "interview",
    "podcast",
    "팟캐스트",
    "먹방",
    "설교",
    "강연",
    "예능",
    "게임 플레이",
    "gameplay",
    "공략",
];
/// 노래라는 신호 — 제목이나 채널 이름에 하나는 있어야 노래 영상으로 본다.
const SONG_SIGNS: &[&str] = &[
    "mv",
    "m/v",
    "music",
    "official",
    "audio",
    "lyric",
    "가사",
    "歌詞",
    "feat",
    "ft.",
    "노래",
    "song",
    "歌",
    "曲",
    "ost",
    "뮤직",
    "音楽",
    "「",
    "『",
    "【",
    "vocaloid",
    "보컬로이드",
    "ボカロ",
    "初音ミク",
    "hatsune",
    "cover",
    "커버",
    "remix",
    "vevo",
    "records",
    "entertainment",
    "엔터테인먼트",
    " - ",
    " – ",
];
/// 이보다 짧으면 쇼츠·짧은 클립으로 본다(초).
const MIN_SONG_SECS: f64 = 60.0;

/// 노래 영상인가 — 뉴스·강의·쇼츠 같은 것을 뺀다. 공식·Topic·인증 채널이 아니면 제목·채널에 노래라는 신호가
/// 하나는 있어야 한다. 원곡 우선·커버·긴 모음 규칙은 [`rank`] 가 그대로 본다.
pub fn is_song_video(hit: &SearchHit) -> bool {
    if not_a_song(hit) {
        return false;
    }
    let title = hit.track.display_title().to_lowercase();
    let channel = hit.track.artist.as_deref().unwrap_or("").to_lowercase();
    let both = format!("{title} | {channel}");
    channel.ends_with(" - topic") || SONG_SIGNS.iter().any(|word| both.contains(word))
}

/// 뉴스·강의·쇼츠처럼 노래가 아닌 것이 분명한 영상.
pub fn not_a_song(hit: &SearchHit) -> bool {
    let title = hit.track.display_title().to_lowercase();
    let channel = hit.track.artist.as_deref().unwrap_or("").to_lowercase();
    let both = format!("{title} | {channel}");
    NOT_SONG.iter().any(|word| both.contains(word))
        || hit
        .track
        .duration
        .as_ref()
        .is_some_and(|duration| duration.as_secs_f64() < MIN_SONG_SECS)
        || hit.track.source_url.contains("/shorts/")
}

/// 널리 알려진 영상인가(노래인지는 따로 본다).
pub fn is_famous(hit: &SearchHit) -> bool {
    hit.views.unwrap_or(0) >= FAMOUS_VIEWS
}

/// 널리 알려진 노래 영상인가.
pub fn is_famous_song(hit: &SearchHit) -> bool {
    is_famous(hit) && is_song_video(hit)
}

pub fn traits_of(hit: &SearchHit, max_secs: f64) -> Traits {
    let title = hit.track.display_title().to_lowercase();
    let channel = hit.track.artist.as_deref().unwrap_or("").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| title.contains(word));
    Traits {
        compilation: has(COMPILATION),
        long: hit
            .track
            .duration
            .as_ref()
            .is_some_and(|duration| duration.as_secs_f64() > max_secs),
        cover: has(COVER),
        karaoke: has(KARAOKE),
        remix: has(REMIX),
        // 「Live」 가 채널 이름에만 있는 공식 라이브 채널도 라이브로 본다.
        live: has(LIVE),
        topic: channel.ends_with(" - topic"),
        official: has(OFFICIAL) || channel.contains("official"),
        verified: hit.verified,
        unbounded: hit.track.is_live || hit.track.duration.is_none(),
    }
}

impl Traits {
    /// 사용자가 바라지 않은 버전(커버·노래방·리믹스·라이브)인가.
    pub fn unwanted(&self, wants: Wants) -> bool {
        (self.cover && !wants.cover)
            || (self.karaoke && !wants.karaoke)
            || (self.remix && !wants.remix)
            || (self.live && !wants.live)
    }
}

/// 순위가 매겨진 후보.
#[derive(Debug, Clone)]
pub struct Ranked {
    pub hit: SearchHit,
    pub traits: Traits,
    pub score: f64,
}

impl Ranked {
    pub fn track(&self) -> &TrackRef {
        &self.hit.track
    }

    /// 모델에게 보여 줄 한 줄 — 채널·길이·조회수·성격 표시.
    pub fn describe(&self) -> String {
        let clip =
            |text: &str| -> String { text.replace(['\n', '\r'], " ").chars().take(90).collect() };
        let mut line = clip(self.hit.track.display_title());
        if let Some(channel) = self.hit.track.artist.as_deref().map(str::trim)
            && !channel.is_empty()
        {
            line.push_str(&format!(" | 채널: {}", clip(channel)));
            if self.traits.verified {
                line.push_str(" ✓");
            }
        }
        if let Some(duration) = &self.hit.track.duration {
            let secs = duration.as_secs_f64().round() as u64;
            line.push_str(&format!(" | {}:{:02}", secs / 60, secs % 60));
        }
        if let Some(views) = self.hit.views {
            line.push_str(&format!(" | 조회수 {}", pretty_views(views)));
        }
        let mut marks = Vec::new();
        if self.traits.topic {
            marks.push("Topic 음원");
        }
        if self.traits.official {
            marks.push("공식");
        }
        if self.traits.cover {
            marks.push("커버");
        }
        if self.traits.karaoke {
            marks.push("노래방/반주");
        }
        if self.traits.remix {
            marks.push("리믹스");
        }
        if self.traits.live {
            marks.push("라이브");
        }
        if self.traits.compilation {
            marks.push("모음");
        }
        if self.traits.long {
            marks.push("긴 영상");
        }
        if !marks.is_empty() {
            line.push_str(&format!(" | {}", marks.join(", ")));
        }
        line
    }
}

fn pretty_views(views: u64) -> String {
    match views {
        v if v >= 100_000_000 => format!("{:.1}억", v as f64 / 1e8),
        v if v >= 10_000 => format!("{}만", v / 10_000),
        v => v.to_string(),
    }
}

/// 점수. 원곡 신호 + 원치 않는 버전 감점 + 검색 순위 + 조회수(비슷할 때 가르는 몫).
fn score(traits: &Traits, wants: Wants, position: usize, views: Option<u64>) -> f64 {
    let mut score = 0.0;
    if traits.topic {
        score += 3.0;
    }
    if traits.official {
        score += 2.5;
    }
    if traits.verified {
        score += 2.0;
    }
    for (has, wanted) in [
        (traits.cover, wants.cover),
        (traits.karaoke, wants.karaoke),
        (traits.remix, wants.remix),
        (traits.live, wants.live),
    ] {
        match (has, wanted) {
            // 바라지 않은 버전은 [`rank`] 가 아예 뺀다. 여기 점수는 남겨도 순서에 영향이 없다.
            (true, false) => score -= 8.0,
            (true, true) => score += 4.0,
            (false, true) => score -= 1.5,
            (false, false) => {}
        }
    }
    score -= 0.8 * position as f64;
    // 조회수 10배 ≈ 검색 순위 0.75칸. 「비슷하면 조회수 많은 쪽」 정도의 힘만 준다.
    score += 0.6 * ((views.unwrap_or(0) + 1) as f64).log10();
    score
}

/// 고른 결과.
#[derive(Debug, Clone, Default)]
pub struct Ranking {
    /// 담을 수 있는 후보, 점수 높은 순.
    pub kept: Vec<Ranked>,
    /// 길거나 모음이라 뺀 후보(점수 순). `kept` 가 비면 「이걸로 담을까?」에 쓴다.
    pub long_only: Vec<Ranked>,
    /// 바라지 않은 버전·생방송·길이 모름이라 뺀 후보. 되묻기에도 쓰지 않는다(시험·진단용으로 남긴다).
    #[allow(dead_code)]
    pub dropped: Vec<Ranked>,
}

/// 검색 결과 묶음(검색어별)을 합쳐 순위를 매긴다. 같은 영상은 한 번만(가장 좋은 순위로).
pub fn rank(lists: &[Vec<SearchHit>], wants: Wants, max_minutes: u32) -> Ranking {
    rank_sparing(lists, wants, max_minutes, None)
}

/// [`rank`] 과 같되 **들은 말 그대로 찾은** 결과 `heard`(거르기 전 순서)의 1위가 널리 알려진 곡이면 제목의 Remix 를
/// 탓하지 않는다. 커버·라이브·노래방·긴 모음은 그대로 뺀다.
pub fn rank_literal(heard: &[SearchHit], lists: &[Vec<SearchHit>], wants: Wants, max_minutes: u32) -> Ranking {
    let spare = heard.first().filter(|hit| hit.views.unwrap_or(0) >= FAMOUS_VIEWS).map(|hit| hit.track.content_id.clone());
    rank_sparing(lists, wants, max_minutes, spare.as_deref())
}

fn rank_sparing(lists: &[Vec<SearchHit>], wants: Wants, max_minutes: u32, spare_remix: Option<&str>) -> Ranking {
    let max_secs = f64::from(max_minutes.clamp(MIN_MAX_MINUTES, MAX_MAX_MINUTES)) * 60.0;
    let mut all: Vec<Ranked> = Vec::new();
    for list in lists {
        for (position, hit) in list.iter().enumerate() {
            let mut traits = traits_of(hit, max_secs);
            if spare_remix == Some(hit.track.content_id.as_str()) {
                traits.remix = false;
            }
            let ranked = Ranked {
                score: score(&traits, wants, position, hit.views),
                hit: hit.clone(),
                traits,
            };
            match all
                .iter_mut()
                .find(|existing| existing.hit.track.content_id == hit.track.content_id)
            {
                Some(existing) if existing.score < ranked.score => *existing = ranked,
                Some(_) => {}
                None => all.push(ranked),
            }
        }
    }
    all.sort_by(|left, right| right.score.total_cmp(&left.score));
    let (dropped, rest): (Vec<Ranked>, Vec<Ranked>) = all
        .into_iter()
        .partition(|ranked| ranked.traits.unbounded || ranked.traits.unwanted(wants));
    let (long_only, kept): (Vec<Ranked>, Vec<Ranked>) = rest
        .into_iter()
        .partition(|ranked| !wants.long && (ranked.traits.compilation || ranked.traits.long));
    Ranking {
        kept,
        long_only,
        dropped,
    }
}
