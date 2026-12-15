//! 자동추천 엔진 — C# BuildRecommendation + GetAutoplayRecommendationAsync 포팅.
//! 1순위 공급자 라디오(RD/RDAMVM/SC recommended) → 2순위 제목+아티스트 검색 → 최후 보루.
//!
//! **시드를 어디서 고르는가**(`AutoplayMode`, §8.2)와 **그 후보 목록에서 무엇을 집는가**
//! (`AutoplayPolicy`, §8.5)는 다른 축이다. 시드 선택은 호출부(`side_effects`)가 하고,
//! 이 모듈은 넘겨받은 시드로 라디오를 돌린 뒤 **정책·아티스트 쿨다운·이력 감쇠·차단 기억**을
//! 적용해 한 곡을 고른다.
//!
//! 무작위는 **재현 가능**하다. `(guild_id, 시드 캐시키, 후보 수, 시각/10분)` 해시를 seed 로 쓰는
//! 결정적 PRNG 라, 같은 상황에서 10분 안에는 같은 답이 나오고 로그만 보면 재현할 수 있다.

use crate::blacklist::Blacklist;
use crate::logging::LogService;
use crate::media::ytdlp::YtDlp;
use crate::models::TrackRef;
use crate::player::drift_filter::{DriftFilter, DriftVerdict, JUDGE_LIMIT};
use crate::remote::{AutoplayMode, AutoplayPolicy};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

/// 자동추천에서 제외할 최대 길이(초). 10분을 넘으면 보통 믹스/루프/긴 라이브 등
/// "노래가 아닌" 영상일 확률이 높아, 사용자 요청으로 다른 곡을 다시 추천받는다.
const MAX_AUTOPLAY_SECS: f64 = 600.0;

/// 한 번 추천에 쓸 최대 시도 횟수 (차단·길이 필터에 걸리면 다시 돈다).
const MAX_ATTEMPTS: usize = 8;

/// 결정적 PRNG 의 시간 칸 크기(초). 같은 상황이면 이 시간 안에는 같은 곡이 나온다 (§8.5).
const RNG_SLOT_SECS: i64 = 600;

/// `popular` 정책이 "무난한 길이"로 보는 구간(초). 2~7분.
const POPULAR_SECS: (f64, f64) = (120.0, 420.0);

/// 이력 감쇠에서 이 아래로 떨어진 후보는 아예 안 뽑는다.
/// 방금 튼 곡이 바로 또 나오면 감쇠가 아니라 고장으로 보인다.
const DECAY_FLOOR: f64 = 0.05;

/// 길이를 아는 경우에만 과길이 판정 (flat-playlist 가 duration 을 누락하면 통과시켜
/// 멀쩡한 곡까지 버리지 않는다).
fn is_overlong(t: &TrackRef) -> bool {
    matches!(&t.duration, Some(d) if d.as_secs_f64() > MAX_AUTOPLAY_SECS)
}

fn artist_key(track: &TrackRef) -> Option<String> {
    track
        .artist
        .as_deref()
        .map(|artist| artist.trim().to_lowercase())
        .filter(|artist| !artist.is_empty())
}

/// 길드별 기준 곡 라운드로빈 커서. 재시작하면 0부터 다시 돌아도 문제없는 값이라 메모리에만 둔다.
/// (엔진 필드로 두는 편이 깔끔하지만 그러면 `App::new`의 구조체 리터럴까지 손대야 한다.
/// 프로세스당 엔진이 하나뿐이고 길드별로는 확실히 분리되므로 여기서는 모듈 전역으로 충분하다.)
fn seed_cursors() -> &'static Mutex<HashMap<u64, usize>> {
    static CURSORS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
    CURSORS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 이번에 쓸 기준 곡 인덱스를 돌려주고 커서를 한 칸 민다. 길드마다 따로 돈다.
fn next_seed_index(guild_id: u64, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let mut cursors = seed_cursors()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cursor = cursors.entry(guild_id).or_insert(0);
    let index = *cursor % len;
    *cursor = (*cursor + 1) % len;
    index
}

/// 이번 추천에 쓸 시드 한 곡. 기준 곡이 없으면 지금까지처럼 넘겨받은 곡을 쓴다.
/// 반환값의 첫 요소는 로그에 찍을 "몇 번째 기준 곡"(0-based)이고, 기준 곡이 없으면 `None`이다.
/// 기준 곡도 없고 참고할 곡도 없으면 통째로 `None` — 이때는 추천 자체를 건너뛴다.
fn pick_seed(
    guild_id: u64,
    fallback_seed: Option<&TrackRef>,
    seeds: &[TrackRef],
) -> Option<(Option<usize>, TrackRef)> {
    if seeds.is_empty() {
        return fallback_seed.map(|seed| (None, seed.clone()));
    }
    let index = next_seed_index(guild_id, seeds.len());
    Some((Some(index), seeds[index].clone()))
}

/// `pick_seed` 의 **커서를 안 쓰는** 판. `step` 번째 시드를 집는다.
///
/// `recent` 모드용이다. 그 목록은 `[지금 나오는 곡, 직전 곡, …]` 이라 곡이 바뀔 때마다
/// 한 칸씩 밀리는데, 길드 커서도 한 번에 한 칸씩 밀므로 **같은 곡을 계속 가리킨다**.
/// 실제로 운영에서 한 곡이 세 번 연달아 시드가 됐고, 지금 나오는 곡은 다섯 번에 한 번만
/// 시드가 됐다. 그래서 맨 앞(지금 나오는 곡)부터 쓰고, 후보가 안 나올 때만 다음으로 넘긴다.
fn pick_seed_at(
    fallback_seed: Option<&TrackRef>,
    seeds: &[TrackRef],
    step: usize,
) -> Option<(Option<usize>, TrackRef)> {
    if seeds.is_empty() {
        return fallback_seed.map(|seed| (None, seed.clone()));
    }
    let index = step % seeds.len();
    Some((Some(index), seeds[index].clone()))
}

/// 로그에 찍을 시드 목록 이름. 방식과 상관없이 "등록된 기준 곡" 이라고 찍어서
/// `recent` 모드 로그가 등록해 둔 적도 없는 곡을 "등록된 기준 곡" 이라고 불렀다.
fn seed_list_label(mode: Option<AutoplayMode>) -> &'static str {
    match mode {
        Some(AutoplayMode::Seed) => "등록된 기준 곡",
        Some(AutoplayMode::Recent) => "최근 튼 곡",
        Some(AutoplayMode::Genre) => "차트·재생목록 곡",
        None => "기준 곡",
    }
}

// ───────── 결정적 PRNG (§8.5) ─────────

/// splitmix64. 짧고 상태가 하나뿐이라 같은 입력이면 어디서 돌려도 같은 수열이 나온다.
#[derive(Debug, Clone)]
pub struct DeterministicRng(u64);

/// FNV-1a 로 문자열까지 한 값에 접는다.
fn fold(hash: u64, bytes: &[u8]) -> u64 {
    let mut hash = hash;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

impl DeterministicRng {
    /// `(guild_id, 시드 캐시키, 후보 수, 시각/10분)` 을 섞은 해시로 시작한다.
    pub fn new(guild_id: u64, seed_key: &str, candidates: usize, slot: i64) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        hash = fold(hash, &guild_id.to_le_bytes());
        hash = fold(hash, seed_key.as_bytes());
        hash = fold(hash, &(candidates as u64).to_le_bytes());
        hash = fold(hash, &(slot as u64).to_le_bytes());
        Self(hash)
    }

    /// 지금 시각으로 만든 PRNG. 10분 안에는 같은 답이 나온다.
    pub fn now(guild_id: u64, seed_key: &str, candidates: usize) -> Self {
        Self::now_salted(guild_id, seed_key, candidates, 0)
    }

    /// 같은 10분 안에서도 **일부러 다른 답**을 뽑고 싶을 때 쓴다.
    ///
    /// 시간 슬롯이 10분이라, 사람이 `🎲 후보 다시 뽑기` 를 눌러도 그 안에서는 입력이
    /// 하나도 안 바뀌어 **똑같은 세 곡**이 그대로 나온다. 눌렀는데 아무것도 안 변하는
    /// 것처럼 보이는 게 그 이유다. 소금을 한 겹 섞어 그 사람이 다시 뽑았다는 사실
    /// 자체를 입력으로 만든다. 소금이 그대로면 결과도 그대로다 — 결정성은 안 깨진다.
    pub fn now_salted(guild_id: u64, seed_key: &str, candidates: usize, salt: u64) -> Self {
        let mut rng = Self::new(
            guild_id,
            seed_key,
            candidates,
            chrono::Utc::now().timestamp() / RNG_SLOT_SECS,
        );
        if salt != 0 {
            rng.0 = fold(rng.0, &salt.to_le_bytes());
        }
        rng
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// `0.0 ..< 1.0`
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

// ───────── 추천 정책 입력 (§8.5) ─────────

/// 추천 한 번에 적용할 정책 값. 길드 설정에서 그대로 온다.
#[derive(Debug, Clone, Copy)]
pub struct AutoplayTuning {
    pub policy: AutoplayPolicy,
    /// 최근 이 곡 수 안에 나온 아티스트는 뺀다. `0`이면 끔.
    pub artist_cooldown: u32,
    /// 이력 회피가 완전히 풀리는 시간. `0`이면 감쇠 없이 최근 곡을 그냥 제외한다(옛 동작).
    pub recent_decay_hours: u32,
}

impl Default for AutoplayTuning {
    fn default() -> Self {
        Self {
            policy: AutoplayPolicy::Balanced,
            artist_cooldown: 3,
            recent_decay_hours: 24,
        }
    }
}

/// 후보를 거를 때 참고하는 것들. 전부 호출부가 한 번씩만 조회해서 넘긴다 —
/// 추천 한 번에 DB 를 여러 번 왕복할 이유가 없다.
#[derive(Debug, Clone, Copy)]
pub struct AutoplayContext<'a> {
    /// 지금 재생 중·대기열에 있는 곡. **무조건 제외**다.
    pub excluded: &'a HashSet<String>,
    /// `📻 이 곡 말고`로 뺀 곡 (§8.5-3). 무조건 제외다.
    /// 재생에 실패한 곡은 여기 안 들어간다 — 이유는 `block_autoplay_candidate` 주석에.
    pub blocked: &'a HashSet<String>,
    /// `cache_key → 마지막 재생 후 지난 시간(시간)`. 최근일수록 강하게 회피한다 (§8.5-2).
    pub recent_ages: &'a HashMap<String, f64>,
    /// 최근 재생 아티스트 (최신순, 소문자). 앞에서 `artist_cooldown`개만 본다 (§8.5-1).
    pub recent_artists: &'a [String],
    pub tuning: AutoplayTuning,
    /// `🎲 후보 다시 뽑기` 를 누른 횟수. 같은 10분 안에서도 다른 답이 나오게 하는
    /// 유일한 입력이다 (`DeterministicRng::now_salted`).
    pub salt: u64,
    /// 시드 목록이 어느 방식에서 왔는지 (폴백까지 내려간 뒤의 최종 방식).
    /// `recent` 면 커서 없이 맨 앞부터 쓴다(`pick_seed_at`). `None` 은 옛 호출부다.
    pub seed_mode: Option<AutoplayMode>,
    /// 흐름 보정 필터의 기준 곡 (사람이 고른 최근 곡, 없으면 등록된 기준 곡).
    /// 비어 있으면 필터를 안 돌린다 (`drift_filter`).
    pub anchors: &'a [TrackRef],
}

impl<'a> AutoplayContext<'a> {
    /// 지금까지와 똑같이 동작하는 컨텍스트 — `excluded` 하나만 보고 정책은 기본값이다.
    pub fn legacy(excluded: &'a HashSet<String>) -> Self {
        static EMPTY_KEYS: OnceLock<HashSet<String>> = OnceLock::new();
        static EMPTY_AGES: OnceLock<HashMap<String, f64>> = OnceLock::new();
        Self {
            excluded,
            blocked: EMPTY_KEYS.get_or_init(HashSet::new),
            recent_ages: EMPTY_AGES.get_or_init(HashMap::new),
            recent_artists: &[],
            tuning: AutoplayTuning::default(),
            salt: 0,
            seed_mode: None,
            anchors: &[],
        }
    }
}

/// 필터를 얼마나 풀었는지. 다 걸러서 후보가 0이 되면 자동재생이 이유 없이 멈춘 것처럼 보인다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relax {
    /// 아티스트 쿨다운 + 이력 감쇠 전부 적용.
    None,
    /// 아티스트 쿨다운을 뺀다.
    NoArtistCooldown,
    /// 이력 감쇠까지 뺀다 (하드 제외·차단·차단규칙·길이만 남는다).
    Everything,
}

impl Relax {
    fn label(self) -> &'static str {
        match self {
            Self::None => "정책 그대로",
            Self::NoArtistCooldown => "아티스트 쿨다운을 풀고",
            Self::Everything => "이력 감쇠까지 풀고",
        }
    }
}

pub struct AutoplayEngine {
    pub ytdlp: YtDlp,
    pub blacklist: Arc<Blacklist>,
    pub log: Arc<LogService>,
    /// 시작 분위기에서 벗어난 후보를 거르는 선택 기능. 기본은 꺼짐(`DriftFilter::disabled`).
    pub drift: DriftFilter,
}

impl AutoplayEngine {
    /// 흐름 보정 (`drift_filter`). 후보 묶음을 **한 번** 심사받아 확실히 어긋난 곡을 뺀다.
    ///
    /// 어차피 못 뽑힐 곡(재생 중·대기열·`이 곡 말고`·너무 긴 곡)은 심사에 보내지 않고,
    /// 남은 것 중 앞쪽(유사도 상위) `JUDGE_LIMIT` 곡만 보낸다. 심사를 받았으면 **통과한 곡만**
    /// 남긴다 — 심사 안 받은 뒤쪽 곡이 그대로 섞이면 거른 의미가 없다.
    ///
    /// 꺼져 있거나, 실패·시간 초과거나, 전부 빼라는 답이면 **받은 목록 그대로** 돌려준다.
    async fn filter_drift(
        &self,
        candidates: Vec<TrackRef>,
        ctx: &AutoplayContext<'_>,
    ) -> Vec<TrackRef> {
        if !self.drift.is_enabled() || ctx.anchors.is_empty() {
            return candidates;
        }
        let subset: Vec<TrackRef> = candidates
            .iter()
            .filter(|track| {
                let key = track.cache_key();
                !ctx.excluded.contains(&key) && !ctx.blocked.contains(&key) && !is_overlong(track)
            })
            .take(JUDGE_LIMIT)
            .cloned()
            .collect();
        match self.drift.review(ctx.anchors, &subset).await {
            DriftVerdict::Off => candidates,
            DriftVerdict::Failed(reason) => {
                self.log.warn(
                    "Autoplay",
                    &format!("흐름 보정 필터를 못 써서 거르지 않고 골라요: {reason}"),
                );
                candidates
            }
            DriftVerdict::Drop(drop) => {
                let (kept, dropped): (Vec<_>, Vec<_>) = subset
                    .into_iter()
                    .enumerate()
                    .partition(|(position, _)| !drop.contains(position));
                if kept.is_empty() {
                    self.log.info(
                        "Autoplay",
                        &format!(
                            "흐름 보정 필터가 후보 {}곡을 전부 빼라고 해서 무시하고 그대로 골라요.",
                            dropped.len()
                        ),
                    );
                    return candidates;
                }
                let dropped_titles: Vec<&str> = dropped
                    .iter()
                    .take(5)
                    .map(|(_, track)| track.display_title())
                    .collect();
                self.log.info(
                    "Autoplay",
                    &format!(
                        "흐름 보정 필터: 후보 {}곡 중 {}곡을 남겼어요 (기준 곡 {}곡).{}",
                        kept.len() + dropped.len(),
                        kept.len(),
                        ctx.anchors.len(),
                        if dropped_titles.is_empty() {
                            String::new()
                        } else {
                            format!(" 뺀 곡: {}", dropped_titles.join(" · "))
                        }
                    ),
                );
                kept.into_iter().map(|(_, track)| track).collect()
            }
        }
    }

    /// 시드의 라디오 + 검색 결과를 한 목록으로 모은다. **순서가 유사도 순위**라 그대로 유지한다.
    async fn gather_candidates(&self, seed: &TrackRef) -> Vec<TrackRef> {
        let seed_key = seed.cache_key();
        let mut seen: HashSet<String> = HashSet::new();
        let mut candidates: Vec<TrackRef> = Vec::new();
        let push = |track: &TrackRef, seen: &mut HashSet<String>, out: &mut Vec<TrackRef>| {
            let key = track.cache_key();
            if key.eq_ignore_ascii_case(&seed_key) || !seen.insert(key) {
                return;
            }
            out.push(track.clone());
        };

        // 1순위: 공급자 라디오 믹스.
        let station = self.ytdlp.station_candidates(seed).await;
        self.log.info(
            "Autoplay",
            &format!(
                "1순위 라디오({:?})에서 후보 {}곡을 모았어요 (시드 '{}').",
                seed.provider,
                station.len(),
                seed.display_title()
            ),
        );
        for track in &station {
            push(track, &mut seen, &mut candidates);
        }

        // 2순위: 제목+아티스트 검색. 라디오가 얇을 때만 부른다 — yt-dlp 를 괜히 한 번 더 돌리지 않는다.
        if candidates.len() < 5 {
            let mut query = String::new();
            if let Some(t) = &seed.title {
                query.push_str(t);
            }
            if let Some(a) = &seed.artist {
                if !query.is_empty() {
                    query.push(' ');
                }
                query.push_str(a);
            }
            if query.trim().is_empty() {
                query = seed.content_id.clone();
            }
            let search = self.ytdlp.search(&query, 5).await;
            self.log.info(
                "Autoplay",
                &format!(
                    "2순위 검색('{}')에서 후보 {}곡을 모았어요.",
                    query.trim(),
                    search.len()
                ),
            );
            for track in &search {
                push(track, &mut seen, &mut candidates);
            }
        }
        candidates
    }

    /// 후보 목록에서 한 곡을 고른다. 필터를 다 통과한 후보가 없으면 단계적으로 풀어 본다 —
    /// 좁은 취향 때문에 자동재생이 멈추는 것보다 조금 다른 곡이 나오는 게 낫다.
    fn choose(
        &self,
        guild_id: u64,
        seed: &TrackRef,
        candidates: &[TrackRef],
        ctx: &AutoplayContext<'_>,
        policy: AutoplayPolicy,
    ) -> Option<TrackRef> {
        self.choose_many(guild_id, seed, candidates, ctx, policy, 1)
            .into_iter()
            .next()
    }

    /// 같은 후보 목록에서 **서로 다른 곡을 여러 개** 뽑는다 (§8.6).
    ///
    /// 다음 곡을 하나만 정해 주는 대신 몇 개를 보여 주고 고르게 하려는 것이다.
    /// **추가 비용이 없다** — 후보를 모으는 일(라디오 424곡 긁기)은 이미 끝났고,
    /// 여기서는 그 목록에서 뽑기만 더 한다.
    ///
    /// 뽑은 것을 목록에서 빼고 다시 뽑는다(비복원). 그래야 같은 곡이 두 번 안 나온다.
    /// 첫 번째가 곧 "안 고르면 나갈 곡" 이라 예전 동작과 정확히 같다.
    fn choose_many(
        &self,
        guild_id: u64,
        seed: &TrackRef,
        candidates: &[TrackRef],
        ctx: &AutoplayContext<'_>,
        policy: AutoplayPolicy,
        want: usize,
    ) -> Vec<TrackRef> {
        for relax in [Relax::None, Relax::NoArtistCooldown, Relax::Everything] {
            let mut weighted = self.weigh(guild_id, candidates, ctx, policy, relax);
            if weighted.is_empty() {
                continue;
            }
            let mut rng =
                DeterministicRng::now_salted(guild_id, &seed.cache_key(), weighted.len(), ctx.salt);
            let picks: Vec<TrackRef> = weighted_pick_many(&mut weighted, &mut rng, want)
                .into_iter()
                .map(|at| candidates[at].clone())
                .collect();
            if picks.is_empty() {
                continue;
            }
            self.log.info(
                "Autoplay",
                &format!(
                    "정책 {}({} 후보 {}곡)에서 골랐어요: {}",
                    policy.as_str(),
                    relax.label(),
                    weighted.len() + picks.len(),
                    picks
                        .iter()
                        .map(|t| t.display_title().to_string())
                        .collect::<Vec<_>>()
                        .join(" · ")
                ),
            );
            return picks;
        }
        Vec::new()
    }

    /// 살아남은 후보의 `(원본 인덱스, 가중치)`. 가중치가 클수록 잘 뽑힌다.
    fn weigh(
        &self,
        guild_id: u64,
        candidates: &[TrackRef],
        ctx: &AutoplayContext<'_>,
        policy: AutoplayPolicy,
        relax: Relax,
    ) -> Vec<(usize, f64)> {
        let cooldown = if relax == Relax::None {
            ctx.tuning.artist_cooldown as usize
        } else {
            0
        };
        let blocked_artists: HashSet<&str> = ctx
            .recent_artists
            .iter()
            .take(cooldown)
            .map(String::as_str)
            .collect();
        let window = policy.window();

        let mut kept: Vec<(usize, f64)> = Vec::new();
        // 정책 창(상위 N곡)은 **살아남은 후보 기준**으로 센다. 하드 제외된 곡이 창을 다 잡아먹으면
        // `similar` 이 매번 빈손이 된다.
        let mut rank = 0usize;
        for (index, track) in candidates.iter().enumerate() {
            let key = track.cache_key();
            if ctx.excluded.contains(&key) || ctx.blocked.contains(&key) || is_overlong(track) {
                continue;
            }
            if let Some(rule) = self.blacklist.try_get_blocker(guild_id, track) {
                self.log.info(
                    "Autoplay",
                    &format!(
                        "추천 후보 '{}'는 차단 규칙에 걸려서 뺐어요. ruleId={}, pattern={}.",
                        track.display_title(),
                        rule.id,
                        rule.pattern
                    ),
                );
                continue;
            }
            if !blocked_artists.is_empty()
                && artist_key(track).is_some_and(|artist| blocked_artists.contains(artist.as_str()))
            {
                continue;
            }
            let decay = if relax == Relax::Everything {
                1.0
            } else {
                decay_factor(ctx.recent_ages.get(&key).copied(), ctx.tuning.recent_decay_hours)
            };
            if decay < DECAY_FLOOR {
                continue;
            }
            if let Some(window) = window {
                if rank >= window {
                    rank += 1;
                    continue;
                }
            }
            let base = policy_weight(policy, rank, track);
            rank += 1;
            let weight = base * decay;
            if weight > 0.0 {
                kept.push((index, weight));
            }
        }
        kept
    }

    /// 차단 규칙을 통과한 추천 한 곡 (최대 8회 재시도).
    /// 기준 곡을 안 쓰는 경로 — 넘겨받은 곡 하나만 시드로 삼는다.
    pub async fn recommend(
        &self,
        guild_id: u64,
        seed: &TrackRef,
        excluded: &HashSet<String>,
    ) -> Option<TrackRef> {
        self.recommend_with_seeds(guild_id, Some(seed), &[], excluded)
            .await
    }

    /// 등록된 기준 곡(`seeds`)이 있으면 그중 하나를 **라운드로빈**으로 골라 그 곡의 라디오에서 뽑는다.
    /// 정책·쿨다운·감쇠를 안 쓰는 옛 호출부용 얇은 껍데기다.
    pub async fn recommend_with_seeds(
        &self,
        guild_id: u64,
        fallback_seed: Option<&TrackRef>,
        seeds: &[TrackRef],
        excluded: &HashSet<String>,
    ) -> Option<TrackRef> {
        let ctx = AutoplayContext::legacy(excluded);
        self.recommend_with_context(guild_id, fallback_seed, seeds, &ctx)
            .await
    }

    /// 추천 본체 (§8.2 + §8.5).
    ///
    /// 시드를 라운드로빈으로 고르고, 그 라디오 후보에 **정책 · 아티스트 쿨다운 · 이력 감쇠 ·
    /// 차단 기억**을 적용해 한 곡을 집는다. 한 시드에서 못 구하면 다음 시드로 넘어가고,
    /// 넘어갈 때마다 **정책을 한 단계 느슨하게** 한다 (§8.5-4).
    pub async fn recommend_with_context(
        &self,
        guild_id: u64,
        fallback_seed: Option<&TrackRef>,
        seeds: &[TrackRef],
        ctx: &AutoplayContext<'_>,
    ) -> Option<TrackRef> {
        self.recommend_many_with_context(guild_id, fallback_seed, seeds, ctx, 1)
            .await
            .into_iter()
            .next()
    }

    /// 추천을 **여러 개** 받는다 (§8.6). 첫 번째가 "안 고르면 나갈 곡" 이다.
    ///
    /// `want == 1` 이면 예전 경로와 완전히 같다 — 후보를 모으는 일도, 고르는 규칙도,
    /// 시드를 갈아타는 규칙도 그대로다. 달라지는 것은 같은 후보 목록에서 몇 개를 더
    /// 뽑느냐뿐이라 **라디오를 다시 긁지 않는다.**
    pub async fn recommend_many_with_context(
        &self,
        guild_id: u64,
        fallback_seed: Option<&TrackRef>,
        seeds: &[TrackRef],
        ctx: &AutoplayContext<'_>,
        want: usize,
    ) -> Vec<TrackRef> {
        let front_first = matches!(ctx.seed_mode, Some(AutoplayMode::Recent));
        let first = if front_first {
            pick_seed_at(fallback_seed, seeds, 0)
        } else {
            pick_seed(guild_id, fallback_seed, seeds)
        };
        let Some((mut picked, mut seed)) = first else {
            self.log.info(
                "Autoplay",
                "기준 곡도 없고 참고할 최근 곡도 없어서 이번 추천은 건너뛰어요.",
            );
            return Vec::new();
        };
        if let Some(index) = picked {
            self.log.info(
                "Autoplay",
                &format!(
                    "{} {}곡 중 {}번째 '{}'을 기준으로 추천을 받아요.",
                    seed_list_label(ctx.seed_mode),
                    seeds.len(),
                    index + 1,
                    seed.display_title()
                ),
            );
        }
        let mut policy = ctx.tuning.policy;
        // 기준 곡을 몇 번 갈아탔는지 — 한 곡이 막혔다고 자동 재생이 멈추면 안 된다.
        let mut rotations = 0usize;
        // 흐름 보정은 추천 한 번에 **한 번만** 부른다 (비용·지연을 묶어 둔다).
        // 그 뒤의 재시도는 거르지 않은 후보로 간다 — 자동 재생이 멈추는 것보다 낫다.
        let mut drift_checked = false;
        for attempt in 1..=MAX_ATTEMPTS {
            self.log.info(
                "Autoplay",
                &format!(
                    "추천을 {attempt}/{MAX_ATTEMPTS}번째로 시도해요 (시드 '{}', 정책 {}, 제외 {}곡).",
                    seed.display_title(),
                    policy.as_str(),
                    ctx.excluded.len() + ctx.blocked.len()
                ),
            );
            let mut candidates = self.gather_candidates(&seed).await;
            if !drift_checked && !candidates.is_empty() && self.drift.is_enabled() {
                drift_checked = true;
                candidates = self.filter_drift(candidates, ctx).await;
            }
            let picks = self.choose_many(guild_id, &seed, &candidates, ctx, policy, want);
            if let Some(next) = picks.first().cloned() {
                let dur_txt = next
                    .duration
                    .map(|d| format!("{:.0}초", d.as_secs_f64()))
                    .unwrap_or_else(|| "길이미상".into());
                self.log.info(
                    "Autoplay",
                    &format!(
                        "추천을 확정했어요: '{}'({:?}, {}) ← 시드 '{}' (시도 {attempt}/{MAX_ATTEMPTS}, 정책 {}).",
                        next.display_title(),
                        next.provider,
                        dur_txt,
                        seed.display_title(),
                        policy.as_str()
                    ),
                );
                return picks;
            }

            // 아직 안 써 본 기준 곡이 남아 있으면 다음 곡으로 넘어가면서 정책을 한 단계 푼다.
            if rotations + 1 < seeds.len() {
                rotations += 1;
                let previous = seed.display_title().to_string();
                let rotated = if front_first {
                    pick_seed_at(fallback_seed, seeds, rotations)
                } else {
                    pick_seed(guild_id, fallback_seed, seeds)
                };
                let Some(rotated) = rotated else {
                    return Vec::new();
                };
                (picked, seed) = rotated;
                let loosened = policy.loosened();
                self.log.info(
                    "Autoplay",
                    &format!(
                        "기준 곡 '{previous}'에서는 후보가 안 나와서 {}번째 '{}'으로 넘어가요 (정책 {} → {}).",
                        picked.map(|index| index + 1).unwrap_or(0),
                        seed.display_title(),
                        policy.as_str(),
                        loosened.as_str()
                    ),
                );
                policy = loosened;
                continue;
            }

            // 시드가 하나뿐이어도 정책은 풀어 볼 수 있다. 더 풀 게 없으면 그때 포기한다.
            let loosened = policy.loosened();
            if loosened != policy {
                self.log.info(
                    "Autoplay",
                    &format!(
                        "정책 {}로는 후보가 없어서 {}로 풀어서 다시 골라요.",
                        policy.as_str(),
                        loosened.as_str()
                    ),
                );
                policy = loosened;
                continue;
            }
            self.log.warn(
                "Autoplay",
                &format!(
                    "시드 '{}'({:?}) 기준으로는 추천을 못 찾았어요. 라디오가 막혔거나 쿠키가 만료됐을 수 있어요. 다음 곡이 끝날 때까지 자동추천을 쉬어요.",
                    seed.display_title(),
                    seed.provider
                ),
            );
            return Vec::new();
        }
        self.log.warn(
            "Autoplay",
            &format!(
                "차단 규칙과 길이 제한 때문에 {MAX_ATTEMPTS}번 안에 쓸 만한 추천을 못 찾았어요."
            ),
        );
        Vec::new()
    }
}

/// 최근 재생 이력 회피 강도 (§8.5-2). `1.0`이면 회피 없음, `0.0`이면 사실상 금지.
/// 하루 지난 곡은 다시 나와도 괜찮으니 `decay_hours` 를 넘으면 회피가 완전히 풀린다.
///
/// **`decay_hours == 0` 은 "회피 창이 무제한"이다** (§23.1 `0 = 무제한`).
/// 이 값은 회피가 *풀리는 데 걸리는 시간*이라, 무제한이면 영원히 안 풀린다 —
/// `auditRetentionDays = 0` 이 "영원히 안 지움"인 것과 같은 방향이고,
/// 관리 콘솔도 `무제한 · 한 번 튼 곡은 계속 피해요` 라고 같은 말을 한다.
/// (횟수 계열인 `autoplay_artist_cooldown` 의 `0` 은 반대로 "끔"이다 — 그쪽은 *막을 곡 수*라
/// 0이면 아무도 안 막는다. 두 값의 `0` 이 다른 방향인 건 세는 대상이 달라서다.)
fn decay_factor(age_hours: Option<f64>, decay_hours: u32) -> f64 {
    let Some(age) = age_hours else {
        return 1.0; // 최근에 튼 적이 없는 곡.
    };
    if decay_hours == 0 {
        return 0.0;
    }
    (age / decay_hours as f64).clamp(0.0, 1.0)
}

/// 정책별 기본 가중치. `rank` 는 살아남은 후보 안에서의 순위(0-based)다.
fn policy_weight(policy: AutoplayPolicy, rank: usize, track: &TrackRef) -> f64 {
    match policy {
        // 상위 3곡 중 균등 — 시드와 제일 비슷하게.
        AutoplayPolicy::Similar => 1.0,
        // 상위 10곡 중 앞쪽이 더 잘 뽑히게.
        AutoplayPolicy::Balanced => (10 - rank.min(9)) as f64,
        // 전체 균등.
        AutoplayPolicy::Explore => 1.0,
        // 조회수는 flat-playlist 에서 안 오므로 **길이**로 "무난함"을 본다.
        // 2~7분이면 노래일 확률이 높고, 앞 순위일수록 조금 더 잘 뽑힌다.
        AutoplayPolicy::Popular => {
            let length_bonus = match track.duration.map(|d| d.as_secs_f64()) {
                Some(secs) if secs >= POPULAR_SECS.0 && secs <= POPULAR_SECS.1 => 3.0,
                Some(_) => 0.5,
                None => 1.0,
            };
            length_bonus * (1.0 + 1.0 / (rank as f64 + 1.0))
        }
    }
}

/// 가중 무작위. 가중치 합이 0이면 `None`.
fn weighted_pick(weighted: &[(usize, f64)], rng: &mut DeterministicRng) -> Option<usize> {
    let total: f64 = weighted.iter().map(|(_, weight)| weight).sum();
    if total <= 0.0 {
        return None;
    }
    let mut roll = rng.next_f64() * total;
    for (index, weight) in weighted {
        roll -= weight;
        if roll <= 0.0 {
            return Some(*index);
        }
    }
    weighted.last().map(|(index, _)| *index)
}

/// 가중 목록에서 **서로 다른** 항목을 최대 `want` 개 뽑는다 (비복원).
///
/// 뽑은 것을 목록에서 빼고 다시 뽑는다. 그래야 같은 곡이 두 번 안 나온다.
/// **`weighted_pick` 이 주는 값은 원본 후보 인덱스**이지 목록 위치가 아니다 —
/// 지울 때 위치로 착각해 지우면 엉뚱한 후보가 사라진다. 그래서 값으로 찾아 지운다.
///
/// `want == 1` 이면 한 번만 돌아 예전 동작과 정확히 같다.
fn weighted_pick_many(
    weighted: &mut Vec<(usize, f64)>,
    rng: &mut DeterministicRng,
    want: usize,
) -> Vec<usize> {
    let mut picks = Vec::new();
    while picks.len() < want && !weighted.is_empty() {
        let Some(at) = weighted_pick(weighted, rng) else { break };
        if let Some(pos) = weighted.iter().position(|(index, _)| *index == at) {
            weighted.remove(pos);
        }
        picks.push(at);
    }
    picks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CsTimeSpan, ProviderKind};

    fn track(id: &str) -> TrackRef {
        TrackRef {
            provider: ProviderKind::YouTube,
            content_id: id.into(),
            source_url: format!("https://example.test/{id}"),
            title: Some(id.into()),
            artist: None,
            duration: None,
            variant_key: None,
            is_live: false,
        }
    }

    fn track_by(id: &str, artist: &str) -> TrackRef {
        TrackRef {
            artist: Some(artist.into()),
            ..track(id)
        }
    }

    /// **네트워크를 안 타는 진짜 엔진.** 후보를 거르는 `weigh` 가 만지는 바깥 세계는
    /// 차단 규칙 조회와 로그 두 개뿐이다 — `ytdlp` 는 후보를 *모을 때*만 쓰이므로
    /// 실행 파일이 없어도 상관없다. 그래서 빈 임시 DB 와 임시 로그 폴더만 있으면
    /// 규칙이 실제로 사는 자리에서 검사할 수 있다 (`manager.rs` 의 `temp_player` 와 같은 방식).
    fn temp_engine(tag: &str) -> (AutoplayEngine, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "macham-autoplay-{tag}-{}",
            crate::models::uuid_like()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let db = Arc::new(crate::db::Db::open(&root.join("musicbot.sqlite")).unwrap());
        let engine = AutoplayEngine {
            ytdlp: YtDlp {
                exe: "yt-dlp".into(),
                browser_profile: String::new(),
                cookie_file: None,
                retry_rounds: 1,
            },
            blacklist: Arc::new(Blacklist::new(db)),
            log: Arc::new(LogService::new(root.join("logs"))),
            drift: DriftFilter::disabled(),
        };
        (engine, root)
    }

    /// 커서는 길드마다 따로 돈다. 다른 테스트와 겹치지 않게 전용 길드 id를 쓴다.
    #[test]
    fn seed_cursor_rotates_per_guild() {
        let (a, b) = (900_101, 900_102);
        let picked: Vec<usize> = (0..7).map(|_| next_seed_index(a, 3)).collect();
        assert_eq!(picked, vec![0, 1, 2, 0, 1, 2, 0]);
        // b 길드는 a 가 아무리 돌았어도 처음부터 시작한다.
        assert_eq!(next_seed_index(b, 2), 0);
        assert_eq!(next_seed_index(b, 2), 1);
        assert_eq!(next_seed_index(b, 2), 0);
        /* 곡 수가 줄어도 인덱스가 범위를 벗어나지 않는다.
         *
         * 예전에는 `assert!(next_seed_index(a, 1) < 1)` 이었는데, 길이가 1이면 무엇을
         * 돌려주든 `x % 1 == 0` 이라 **참일 수밖에 없는** 단언이었다. 실제로 위험한 건
         * 기준 곡을 지워서 목록이 짧아졌을 때 커서가 옛 길이대로 남아 있는 경우다 —
         * 그때 남은 곡 수로 다시 접지 않으면 `seeds[index]` 가 그 자리에서 터진다. */
        let c = 900_104;
        assert_eq!(next_seed_index(c, 3), 0);
        assert_eq!(next_seed_index(c, 3), 1);
        // 여기서 커서는 2 — 그런데 기준 곡이 2곡으로 줄었다.
        assert_eq!(next_seed_index(c, 2), 0, "짧아진 길이로 다시 접어야 한다");
        assert_eq!(next_seed_index(c, 2), 1, "접은 뒤에도 그대로 돌아간다");
        // 목록이 통째로 비면 뽑을 것이 없으니 0 (호출부가 빈 목록을 먼저 걸러낸다).
        assert_eq!(next_seed_index(a, 0), 0);
    }

    #[test]
    fn seeds_are_used_round_robin_and_fall_back_when_empty() {
        let guild = 900_103;
        let fallback = track("현재곡");
        let seeds = vec![track("기준1"), track("기준2")];

        let (index, chosen) = pick_seed(guild, Some(&fallback), &seeds).unwrap();
        assert_eq!(index, Some(0));
        assert_eq!(chosen.content_id, "기준1");
        let (index, chosen) = pick_seed(guild, Some(&fallback), &seeds).unwrap();
        assert_eq!(index, Some(1));
        assert_eq!(chosen.content_id, "기준2");
        let (index, chosen) = pick_seed(guild, Some(&fallback), &seeds).unwrap();
        assert_eq!(index, Some(0));
        assert_eq!(chosen.content_id, "기준1");

        // 기준 곡이 없으면 지금 동작 그대로 — 넘겨받은 곡을 쓴다.
        let (index, chosen) = pick_seed(guild, Some(&fallback), &[]).unwrap();
        assert_eq!(index, None);
        assert_eq!(chosen.content_id, "현재곡");

        /* 아직 아무 곡도 안 튼 서버라도 기준 곡만 있으면 추천을 시작할 수 있다.
         *
         * `is_some()` 만 보면 안 된다 — 기준 곡이 비어 있지 않은 한 **무조건 참**이라,
         * 라운드로빈이 통째로 죽어서 늘 첫 곡만 돌려줘도 통과한다. 어떤 곡을 집었는지와
         * 다음 호출이 다음 곡으로 넘어가는지까지 봐야 규칙을 지킨다. */
        let (index, chosen) = pick_seed(guild, None, &seeds).unwrap();
        assert_eq!(index, Some(1), "참고할 곡이 없어도 커서는 이어서 돈다");
        assert_eq!(chosen.content_id, "기준2");
        let (index, chosen) = pick_seed(guild, None, &seeds).unwrap();
        assert_eq!(index, Some(0), "다음 호출은 다음 기준 곡이다");
        assert_eq!(chosen.content_id, "기준1");
        // 둘 다 없으면 이번 추천은 건너뛴다.
        assert!(pick_seed(guild, None, &[]).is_none());
    }

    /// `recent` 모드는 **지금 나오는 곡**을 시드로 쓴다. 커서를 쓰면 곡마다 한 칸씩 밀리는
    /// 목록과 함께 밀려서 같은 옛 곡에 계속 머물렀다(운영: 한 곡이 세 번 연속 시드).
    #[test]
    fn recent_seeds_start_from_the_front_every_time() {
        let fallback = track("현재곡");
        // 곡이 바뀔 때마다 목록이 한 칸씩 밀린다. 매번 맨 앞(지금 곡)이어야 한다.
        for list in [
            vec![track("A"), track("B"), track("C")],
            vec![track("D"), track("A"), track("B")],
            vec![track("E"), track("D"), track("A")],
        ] {
            let (index, chosen) = pick_seed_at(Some(&fallback), &list, 0).unwrap();
            assert_eq!(index, Some(0));
            assert_eq!(chosen.content_id, list[0].content_id);
        }
        // 맨 앞에서 후보가 안 나오면 그다음으로 넘어간다.
        let list = vec![track("A"), track("B")];
        assert_eq!(pick_seed_at(None, &list, 1).unwrap().1.content_id, "B");
        assert_eq!(pick_seed_at(None, &list, 2).unwrap().1.content_id, "A");
        // 목록이 비면 넘겨받은 곡, 그것도 없으면 건너뛴다.
        assert_eq!(pick_seed_at(Some(&fallback), &[], 0).unwrap().0, None);
        assert!(pick_seed_at(None, &[], 0).is_none());
    }

    /// **무작위는 재현 가능해야 한다** (§8.5). 같은 (길드·시드·후보수·시간칸)이면 같은 답이 나오고,
    /// 하나라도 다르면 달라진다. 안 그러면 왜 그 곡이 나왔는지 추적을 못 한다.
    #[test]
    fn the_random_pick_is_reproducible() {
        let sample = |guild: u64, seed: &str, count: usize, slot: i64| {
            let mut rng = DeterministicRng::new(guild, seed, count, slot);
            (0..5).map(|_| rng.next_u64()).collect::<Vec<_>>()
        };
        assert_eq!(sample(1, "youtube:aaa", 20, 100), sample(1, "youtube:aaa", 20, 100));
        assert_ne!(sample(1, "youtube:aaa", 20, 100), sample(2, "youtube:aaa", 20, 100));
        assert_ne!(sample(1, "youtube:aaa", 20, 100), sample(1, "youtube:bbb", 20, 100));
        assert_ne!(sample(1, "youtube:aaa", 20, 100), sample(1, "youtube:aaa", 21, 100));
        assert_ne!(sample(1, "youtube:aaa", 20, 100), sample(1, "youtube:aaa", 20, 101));

        // 0.0 ~ 1.0 을 벗어나면 가중 무작위가 통째로 망가진다.
        let mut rng = DeterministicRng::new(7, "seed", 3, 9);
        for _ in 0..200 {
            let value = rng.next_f64();
            assert!((0.0..1.0).contains(&value), "{value} 가 범위를 벗어났다");
        }
    }

    /// 하루 지난 곡은 회피가 완전히 풀리고, 방금 튼 곡은 사실상 안 나온다 (§8.5-2).
    #[test]
    fn recent_history_fades_instead_of_banning_forever() {
        assert_eq!(decay_factor(None, 24), 1.0);
        assert_eq!(decay_factor(Some(0.0), 24), 0.0);
        // **`.abs()` 가 빠지면 안 된다.** `x - 0.25 < 1e-9` 는 0.0 이든 음수든 다 통과해서
        // 감쇠가 통째로 죽어도 초록불이 켜진다 — 부동소수 비교는 반드시 양쪽으로 재야 한다.
        assert!((decay_factor(Some(6.0), 24) - 0.25).abs() < 1e-9);
        assert_eq!(decay_factor(Some(24.0), 24), 1.0);
        assert_eq!(decay_factor(Some(100.0), 24), 1.0);
        // 감쇠를 끄면 옛 동작 — 최근 목록에 있으면 그냥 제외.
        assert_eq!(decay_factor(Some(100.0), 0), 0.0);
    }

    /// 정책 창과 가중치: `similar` 은 앞 3곡만, `balanced` 는 앞쪽이 더 무겁다.
    #[test]
    fn policy_weights_follow_the_spec_table() {
        assert!(policy_weight(AutoplayPolicy::Balanced, 0, &track("a")) > policy_weight(AutoplayPolicy::Balanced, 9, &track("a")));
        assert_eq!(policy_weight(AutoplayPolicy::Explore, 0, &track("a")), 1.0);
        assert_eq!(policy_weight(AutoplayPolicy::Similar, 2, &track("a")), 1.0);

        // popular 은 2~7분 곡을 확실히 선호한다.
        let song = TrackRef {
            duration: Some(CsTimeSpan::from_secs_f64(210.0)),
            ..track("노래")
        };
        let long_mix = TrackRef {
            duration: Some(CsTimeSpan::from_secs_f64(590.0)),
            ..track("믹스")
        };
        assert!(
            policy_weight(AutoplayPolicy::Popular, 0, &song)
                > policy_weight(AutoplayPolicy::Popular, 0, &long_mix)
        );
    }

    /// 가중 무작위가 가중치를 실제로 따르는지. 0 가중치는 절대 안 뽑혀야 한다.
    /// 후보 여러 개를 뽑을 때 **같은 곡이 두 번 안 나온다** (§8.6).
    ///
    /// 뽑은 것을 목록에서 안 빼면 같은 곡이 세 줄 다 차지해서 고를 것이 없어진다.
    /// 그리고 `weighted_pick` 이 주는 값은 원본 후보 인덱스라, 지울 때 위치로 착각하면
    /// 엉뚱한 후보가 사라진다 — 그 둘을 여기서 못 박는다.
    #[test]
    fn picking_several_never_repeats_a_candidate() {
        // 인덱스를 일부러 위치와 다르게 준다. 위치로 지우는 구현이면 여기서 걸린다.
        let mut weighted = vec![(10usize, 1.0), (20, 1.0), (30, 1.0), (40, 1.0)];
        let mut rng = DeterministicRng::new(7, "seed", weighted.len(), 0);
        let picks = weighted_pick_many(&mut weighted, &mut rng, 3);
        assert_eq!(picks.len(), 3, "셋을 달라고 했으면 셋이어야 한다");
        let mut sorted = picks.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 3, "같은 후보가 두 번 나왔다: {picks:?}");
        for at in &picks {
            assert!([10, 20, 30, 40].contains(at), "없는 후보를 뽑았다: {at}");
        }
        assert_eq!(weighted.len(), 1, "뽑은 만큼 목록에서 빠져야 한다");
    }

    /// 후보가 모자라면 있는 만큼만 준다. 하나만 달라면 예전과 같이 하나다.
    #[test]
    fn picking_several_stops_when_the_pool_runs_out() {
        let mut two = vec![(0usize, 1.0), (1, 1.0)];
        let mut rng = DeterministicRng::new(7, "seed", 2, 0);
        assert_eq!(weighted_pick_many(&mut two, &mut rng, 5).len(), 2);

        let mut one = vec![(3usize, 1.0), (4, 1.0), (5, 1.0)];
        let mut rng = DeterministicRng::new(7, "seed", 3, 0);
        assert_eq!(weighted_pick_many(&mut one, &mut rng, 1).len(), 1);

        let mut none: Vec<(usize, f64)> = Vec::new();
        let mut rng = DeterministicRng::new(7, "seed", 1, 0);
        assert!(weighted_pick_many(&mut none, &mut rng, 3).is_empty());
    }

    #[test]
    fn weighted_pick_respects_the_weights() {
        let weighted = vec![(0usize, 0.0), (1, 1.0)];
        let mut rng = DeterministicRng::new(1, "s", 2, 0);
        for _ in 0..50 {
            assert_eq!(weighted_pick(&weighted, &mut rng), Some(1));
        }
        assert!(weighted_pick(&[], &mut rng).is_none());
        assert!(weighted_pick(&[(0, 0.0)], &mut rng).is_none());
    }

    /// 아티스트 쿨다운은 **최근 N곡 안**의 가수만 막는다. N을 넘어선 가수는 다시 나올 수 있다.
    ///
    /// **규칙이 사는 자리(`AutoplayEngine::weigh`)를 직접 돌린다.** 예전 이 테스트는 자기 손으로
    /// `recent.iter().take(2)` 집합을 만들고 그 집합에만 물어봤다 — `weigh` 에서 쿨다운을 통째로
    /// 지워도 초록불이 켜지는, 아무것도 지키지 못하는 테스트였다. 규칙을 두 번 적는 순간
    /// 테스트는 자기 복사본만 검사하게 된다.
    #[test]
    fn artist_cooldown_only_covers_the_recent_window() {
        let (engine, root) = temp_engine("cooldown");
        let guild_id = 900_201u64;
        // 최신순(소문자 정규화 완료). 쿨다운이 2면 앞의 둘만 막힌다.
        let recent = ["아이브".to_string(), "뉴진스".to_string(), "에스파".to_string()];
        let candidates = vec![
            track_by("a", "아이브"),
            // 공백·대소문자가 달라도 같은 가수다 — `artist_key` 가 다듬어서 비교한다.
            track_by("b", " 뉴진스 "),
            track_by("c", "에스파"),
            // 아티스트가 아예 없는 곡은 쿨다운이 잡을 근거가 없다.
            track("d"),
        ];
        let (excluded, blocked, ages) = (HashSet::new(), HashSet::new(), HashMap::new());
        let ctx = AutoplayContext {
            excluded: &excluded,
            blocked: &blocked,
            recent_ages: &ages,
            recent_artists: &recent,
            tuning: AutoplayTuning {
                artist_cooldown: 2,
                ..AutoplayTuning::default()
            },
            salt: 0,
            seed_mode: None,
            anchors: &[],
        };
        let survivors = |ctx: &AutoplayContext<'_>, relax| -> Vec<usize> {
            engine
                .weigh(guild_id, &candidates, ctx, AutoplayPolicy::Balanced, relax)
                .into_iter()
                .map(|(index, _)| index)
                .collect()
        };

        assert_eq!(
            survivors(&ctx, Relax::None),
            vec![2, 3],
            "창(2곡) 안의 가수만 빠지고, 창 밖 가수와 무명 곡은 남아야 한다"
        );
        // 다 걸러져서 빈손이 되면 쿨다운부터 푼다 (§8.5-4). 그때는 아무도 안 막힌다.
        assert_eq!(survivors(&ctx, Relax::NoArtistCooldown), vec![0, 1, 2, 3]);

        // 횟수 계열의 `0` 은 "끔"이다 (§23.1) — 막을 곡 수가 0이면 아무도 안 막는다.
        let off = AutoplayContext {
            tuning: AutoplayTuning {
                artist_cooldown: 0,
                ..ctx.tuning
            },
            ..ctx
        };
        assert_eq!(survivors(&off, Relax::None), vec![0, 1, 2, 3]);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// **소금이 바뀌면 답도 바뀌어야 한다.**
    ///
    /// 추천 RNG 는 10분 슬롯으로 돈다. 그래서 `🎲 후보 다시 뽑기` 를 눌러도 그 안에서는
    /// 입력이 하나도 안 바뀌어 같은 곡이 그대로 나온다 — 버튼이 아무 일도 안 하는 것처럼
    /// 보이는 게 그 경로다. 소금이 그걸 깨는 유일한 수단이라, 실제로 깨는지 못 박는다.
    #[test]
    fn a_different_salt_gives_a_different_answer_inside_the_same_time_slot() {
        let draw = |salt: u64| {
            let mut rng = DeterministicRng::now_salted(7, "seed-key", 40, salt);
            (0..8).map(|_| rng.next_u64() % 40).collect::<Vec<_>>()
        };
        // 같은 소금이면 같은 답 — 결정성은 그대로다.
        assert_eq!(draw(0), draw(0));
        assert_eq!(draw(3), draw(3));
        // 소금이 다르면 답이 달라진다. 하나라도 같으면 다시 뽑기가 헛돈다.
        assert_ne!(draw(0), draw(1));
        assert_ne!(draw(1), draw(2));
        // `now()` 는 소금 0 과 같아야 한다 — 기존 경로의 동작이 바뀌면 안 된다.
        let plain = {
            let mut rng = DeterministicRng::now(7, "seed-key", 40);
            (0..8).map(|_| rng.next_u64() % 40).collect::<Vec<_>>()
        };
        assert_eq!(plain, draw(0));
    }

    // ───────── 흐름 보정 필터 ─────────

    use crate::player::drift_filter::tests::FixedJudge;
    use crate::player::drift_filter::{CandidateJudge, DriftFilter};

    fn drift_engine(
        tag: &str,
        judge: Option<Arc<dyn CandidateJudge>>,
    ) -> (AutoplayEngine, std::path::PathBuf) {
        let (mut engine, root) = temp_engine(tag);
        if let Some(judge) = judge {
            engine.drift = DriftFilter::with_judge(judge, std::time::Duration::from_secs(1));
        }
        (engine, root)
    }

    fn drift_ctx<'a>(
        excluded: &'a HashSet<String>,
        empty: &'a HashSet<String>,
        ages: &'a HashMap<String, f64>,
        anchors: &'a [TrackRef],
    ) -> AutoplayContext<'a> {
        AutoplayContext {
            anchors,
            ..AutoplayContext {
                blocked: empty,
                recent_ages: ages,
                ..AutoplayContext::legacy(excluded)
            }
        }
    }

    #[tokio::test]
    async fn drift_filter_off_keeps_every_candidate() {
        let (engine, root) = drift_engine("drift-off", None);
        let candidates = vec![track("a"), track("b"), track("c")];
        let (excluded, empty, ages) = (HashSet::new(), HashSet::new(), HashMap::new());
        let anchors = vec![track("anchor")];
        let ctx = drift_ctx(&excluded, &empty, &ages, &anchors);
        let out = engine.filter_drift(candidates.clone(), &ctx).await;
        assert_eq!(out.len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 켜져 있으면 심사자가 뺀 곡만 빠진다. 재생 중인 곡은 심사에 안 보내므로 번호가 그만큼 당겨진다.
    #[tokio::test]
    async fn drift_filter_on_drops_what_the_judge_rejects() {
        // 심사 목록은 [b, c, d] (a 는 재생 중이라 제외) → 1번(c) 을 뺀다.
        let (engine, root) = drift_engine("drift-on", Some(Arc::new(FixedJudge(Ok([1].into())))));
        let candidates = vec![track("a"), track("b"), track("c"), track("d")];
        let excluded: HashSet<String> = [track("a").cache_key()].into();
        let (empty, ages) = (HashSet::new(), HashMap::new());
        let anchors = vec![track("anchor")];
        let ctx = drift_ctx(&excluded, &empty, &ages, &anchors);
        let out = engine.filter_drift(candidates, &ctx).await;
        let ids: Vec<&str> = out.iter().map(|t| t.content_id.as_str()).collect();
        assert_eq!(ids, vec!["b", "d"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 실패하거나, 전부 빼라고 하거나, 기준 곡이 없으면 **받은 목록 그대로** 간다.
    #[tokio::test]
    async fn drift_filter_falls_back_to_the_original_list() {
        let candidates = vec![track("a"), track("b"), track("c")];
        let (excluded, empty, ages) = (HashSet::new(), HashSet::new(), HashMap::new());
        let anchors = vec![track("anchor")];

        let (failing, root1) = drift_engine(
            "drift-fail",
            Some(Arc::new(FixedJudge(Err("HTTP 529".into())))),
        );
        let ctx = drift_ctx(&excluded, &empty, &ages, &anchors);
        assert_eq!(
            failing.filter_drift(candidates.clone(), &ctx).await.len(),
            3
        );

        let (greedy, root2) = drift_engine(
            "drift-all",
            Some(Arc::new(FixedJudge(Ok([0, 1, 2].into())))),
        );
        assert_eq!(greedy.filter_drift(candidates.clone(), &ctx).await.len(), 3);

        let no_anchor = drift_ctx(&excluded, &empty, &ages, &[]);
        let (picky, root3) =
            drift_engine("drift-noanchor", Some(Arc::new(FixedJudge(Ok([0].into())))));
        assert_eq!(picky.filter_drift(candidates, &no_anchor).await.len(), 3);

        for root in [root1, root2, root3] {
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
