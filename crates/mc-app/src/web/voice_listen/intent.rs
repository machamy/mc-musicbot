//! 호출어·의도 판정 — 「헤이 음악봇 ○○ 틀어줘」.
//!
//! **원본: discord-voice-assistant `bot/src/music.rs`** (커밋 [`UPSTREAM_COMMIT`]). 두 봇이 같은 말을 같게
//! 알아들어야 하므로 판정 함수와 시험은 **원본 그대로** 옮겼다(바뀐 곳: `convo::name_key` 를 이 파일로,
//! 시험 전용이던 `parse_play` 를 공개). 판정을 바꿀 때는 원본을 먼저 고치고 이 파일을 통째로 다시 옮긴다.
//! 음성 비서에만 있는 부분(1차 권한·서명·대답 문구, 판단 모델 프롬프트 `judge_prompt`, 곡명 다시 받아쓰기
//! `pick_title`)은 옮기지 않았다.
//!
//! **원본에 없는 것(v4.98)**: 바로 틀기·지금/다음 곡 묻기·일시정지·이어 틀기·볼륨([`parse_question`]·[`parse_control`]).
//! 넘기기처럼 음악봇이 직접 들을 때만 처리한다. 원본에는 아직 없으니 통째로 다시 옮길 때 지우지 않게 주의한다.
//!
//! **원본에 없는 것(v5.01)**: 끝소리만 다른 호출어([`find_wake_vowel`]).
//!
//! **원본에 없는 것(v5.05)**: 말 맨 앞의 깨진 「헤이」([`SOFT_HEY`])·「음악부」·「마참보」([`soft_name`]), 곡 제목 속 부정 말([`negated`]),
//! 판단 모델에 묻기(후보 [`Decision::ask`] 를 `song_infer::SongInfer::is_calling` 이 본다).
//!
//! **원본에 없는 것(v5.08)**: 여러 곡 부탁([`Intent::Pick`]) — 규칙은 [`super::picking`] 에 있다.
//!
//! **원본에 없는 것(v5.08)**: 동사 없이 곡 이름만 부른 말([`clear_call`]·[`without_verb`]) — 규칙은 [`super::naming`] 에 있다.
//!
//! 순수 함수만 있다(디스코드·HTTP·두뇌 없음).

use super::picking::{self, Pick};
use regex::Regex;

/// 옮겨 온 원본 커밋(discord-voice-assistant main).
pub const UPSTREAM_COMMIT: &str = "d85685f";

/// 비교용 — 공백·문장부호를 빼고 소문자로(원본 `convo::name_key`).
pub fn name_key(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 실제로 쓸 호출어 — 비었으면 기본 호출어(원본 `App::music_wake` 와 같다).
pub fn effective_wake(words: &[String]) -> Vec<String> {
    if words.is_empty() {
        vec![DEFAULT_WAKE.to_string()]
    } else {
        words.to_vec()
    }
}

/// 서버별로 바꾸지 않았을 때의 호출어("헤이 음악봇"·"헤이 음악 봇")
pub const DEFAULT_WAKE: &str = "음악봇";
/// 서버별 호출어 개수·길이 한도
pub const MAX_WAKE_WORDS: usize = 5;
pub const MAX_WAKE_CHARS: usize = 10;
/// 음악봇 쪽 곡 검색어 한도(1~200자)
pub(super) const MAX_QUERY_CHARS: usize = 200;

/// 받아쓰기가 "헤이"를 적는 모양 — convo.rs HEY에 large-v3-turbo가 적는 꼴(헤의·해의·해외·헤일·하이·케이·K)을 더했다
const HEY: &str = r"헤이|해이|에이|헤의|해의|해외|헤일|하이|케이|(?i:hey|hi|k)";
/// Cohere Transcribe가 짧은 말에서 적는 꼴(2026-12-24 합성 음성) — 카드 결제·가수 이름으로도 쓰는 말이라 **정확한 호출어** 앞에서만 받는다
/// ("테이 음악 복고풍 틀어줘"를 비슷한 호출어로 보지 않게)
const HEY_EXACT: &str = "페이|테이";
/// "헤이"가 깨진 꼴 중 흔한 낱말과 겹치는 것(2026-12-28 운영) — **말 맨 앞**에서, 곡 담기만 받는다
const SOFT_HEY: [&str; 5] = ["베이", "배이", "해", "A", "a"];
/// 봇 이름(마참뮤직)으로 부른 꼴 — 기본 호출어를 쓰는 서버에서 곡 담기만 받는다("에이 마참보 …", 2026-12-28 운영)
const NICKNAME: &str = "마참봇";

// ───────────────────────── 호출어 ─────────────────────────

/// 서버별 호출어 검증 — 1~5개, 각 2~10글자(공백 제외), 한글·영문·숫자·공백만. 공백은 하나로 모은다
pub fn check_wake(words: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = vec![];
    for w in words {
        let w = w.split_whitespace().collect::<Vec<_>>().join(" ");
        if w.is_empty() {
            continue;
        }
        let n = w.chars().filter(|c| !c.is_whitespace()).count();
        if !(2..=MAX_WAKE_CHARS).contains(&n) {
            return Err(format!("음악봇 호출어 '{w}'은(는) 2~{MAX_WAKE_CHARS}글자"));
        }
        if !w.chars().all(|c| c.is_alphanumeric() || c == ' ') {
            return Err(format!(
                "음악봇 호출어 '{w}'에 쓸 수 없는 글자가 있어요(한글·영문·숫자만)"
            ));
        }
        // "헤이"는 자동으로 붙는다 — 호출어에 넣으면 "헤이 헤이 …"가 돼 안 걸린다
        if ["헤이", "해이", "에이", "hey"]
            .iter()
            .any(|h| key(&w).starts_with(h))
        {
            return Err(
                "음악봇 호출어에 '헤이'는 빼고 넣어 주세요(헤이는 항상 붙여 불러요)".into(),
            );
        }
        if !out.iter().any(|x| key(x) == key(&w)) {
            out.push(w);
        }
    }
    if out.len() > MAX_WAKE_WORDS {
        return Err(format!("음악봇 호출어는 {MAX_WAKE_WORDS}개까지"));
    }
    Ok(out)
}

/// 비교용 — 공백·문장부호를 빼고 소문자로(convo::name_key와 같다)
fn key(w: &str) -> String {
    name_key(w)
}

/// 헤이(필수) + 음악봇 호출어. 호출어 글자 사이 띄어쓰기는 받는다("헤이 음악 봇").
/// 1번 묶음 = 헤이, 2번 묶음 = 호출어
fn wake_regex(words: &[String]) -> Option<Regex> {
    let mut ws: Vec<String> = words
        .iter()
        .map(|w| w.chars().filter(|c| !c.is_whitespace()).collect())
        .filter(|w: &String| !w.is_empty())
        .collect();
    if ws.is_empty() {
        return None;
    }
    // 긴 것부터 — 대안은 왼쪽부터 맞춘다
    ws.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    let alt = ws
        .iter()
        .map(|w| {
            w.chars()
                .map(|c| regex::escape(&c.to_string()))
                .collect::<Vec<_>>()
                .join(r"\s*")
        })
        .collect::<Vec<_>>()
        .join("|");
    regex::RegexBuilder::new(&format!(
        r"(?:^|[^\p{{L}}\p{{N}}])({HEY}|{HEY_EXACT})[^\p{{L}}\p{{N}}]*(?i:({alt}))"
    ))
    .size_limit(1 << 20)
    .build()
    .ok()
}

/// 음악봇을 불렀으면 호출어 뒤 말(같은 발화)을 돌려준다. 헤이가 꼭 있어야 한다 — "음악 봇 좋더라"는 아니다.
/// 호출어 뒤는 낱말 끝이거나 부르는 말 '아/야'여야 한다("헤이 음악봇들"·"헤이 음악봇이랑"은 아님)
#[cfg(test)]
pub fn find_wake(text: &str, words: &[String]) -> Option<String> {
    // 약한 꼴(호출어 뒤 '이'·붙여 씀)은 [`decide`]에서 곡 담기일 때만 받는다
    find_wake_ex(text, words)
        .filter(|(_, weak)| !weak)
        .map(|(r, _)| r)
}

/// 한글 음절 → (초성 묶음, 중성 묶음, 받침 번호). 초성은 예사·된·거센소리를 한 묶음으로(ㅂㅃㅍ·ㄱㄲㅋ·ㄷㄸㅌ·ㅈㅉㅊ·ㅅㅆ),
/// 중성은 ㅐ/ㅔ·ㅒ/ㅖ·ㅙ/ㅚ/ㅞ·ㅓ/ㅗ를 같게 본다(보조 PC 사이드카 TTS→받아쓰기 왕복: "음악봇" → "음악법"·"음악보"·"음악볶")
fn jamo(c: char) -> Option<(u32, u32, u32)> {
    let u = c as u32;
    if !(0xAC00..=0xD7A3).contains(&u) {
        return None;
    }
    let i = u - 0xAC00;
    let ini = match i / 588 {
        1 | 15 => 0,
        4 | 16 => 3,
        8 | 17 => 7,
        10 => 9,
        13 | 14 => 12,
        x => x,
    };
    let med = match (i % 588) / 28 {
        5 => 1,
        8 => 4,
        7 => 3,
        11 | 15 => 10,
        x => x,
    };
    Some((ini, med, i % 28))
}

/// 두 글자가 받아쓰기 변형으로 같은가 — 한글은 초성 묶음·중성 묶음(받침 무시), 나머지는 대소문자 무시
fn same_sound(a: char, b: char) -> bool {
    match (jamo(a), jamo(b)) {
        (Some(x), Some(y)) => (x.0, x.1) == (y.0, y.1),
        _ => a.to_lowercase().eq(b.to_lowercase()),
    }
}

/// 들린 글자들(앞에서부터)이 호출어의 받아쓰기 변형이면 호출어로 쓴 글자 수(호출어 글자 수, 또는 끝 글자가 둘로 갈렸으면 +1).
/// - 마지막 글자는 꼭 비슷해야 하고, 3글자 이상이면 앞 글자 하나까지 달라도 된다("음악볶·음악보·음악법·으막봇")
/// - 끝 글자 받침이 갈라진 꼴("음악보웃" = 보+웃, 2026-12-16 운영)
/// - 앞 글자가 다 맞으면 끝 글자 초성 ㅂ↔ㄱ 묶음은 받는다("음악꽃", 사이드카 왕복)
///
/// "음악을"·"음악 좀"·"요박볶"은 아니다
fn loose_len(heard: &[char], word: &[char]) -> Option<usize> {
    let n = word.len();
    if n < 2 || heard.len() < n {
        return None;
    }
    let miss = heard[..n - 1]
        .iter()
        .zip(&word[..n - 1])
        .filter(|(a, b)| !same_sound(**a, **b))
        .count();
    let front_ok = miss <= usize::from(n >= 3);
    let (last, wl) = (heard[n - 1], word[n - 1]);
    // 받침이 갈라진 꼴: 끝 글자에 받침이 없고 다음 글자가 ㅇ으로 시작해 호출어 끝 받침으로 끝난다
    if front_ok
        && same_sound(last, wl)
        && let (Some(h), Some(w), Some(x)) =
            (jamo(last), jamo(wl), heard.get(n).and_then(|c| jamo(*c)))
        && h.2 == 0
        && w.2 != 0
        && x.0 == 11
        && x.2 == w.2
    {
        return Some(n + 1);
    }
    if front_ok && same_sound(last, wl) {
        return Some(n);
    }
    let velar = |c: char| jamo(c).filter(|j| j.0 == 0 || j.0 == 7);
    if miss == 0
        && let (Some(h), Some(w)) = (velar(last), velar(wl))
        && h.1 == w.1
    {
        return Some(n);
    }
    None
}

/// 호출어 뒤에 붙은 말로 보지 않는 조사 — "헤이 음악봇들", "헤이 음악봇이랑"
const PARTICLES: [&str; 27] = [
    "이랑", "이나", "이가", "이를", "이는", "이도", "한테", "에게", "에서", "으로", "처럼", "보다",
    "까지", "부터", "가", "을", "를", "은", "는", "들", "도", "랑", "의", "와", "과", "로", "에",
];

/// 호출어 뒤 말 — (뒤 말(앞 문장부호 뗌), 약함). 낱말 끝이거나 부르는 말 '아/야'면 보통,
/// '이'가 붙었거나("음악볶이 ○○ 틀어줘") 곡명이 띄어 쓰지 않고 붙었으면("음악꽃배드 애플") 약함 — 약하면 곡 담기만 받는다.
/// 조사가 붙었으면("음악봇들", "음악봇이랑") 호출이 아니다
fn after_name(after: &str) -> Option<(String, bool)> {
    let ends = |r: &str| r.chars().next().is_none_or(|ch| !ch.is_alphanumeric());
    let tidy = |r: &str| {
        r.trim_start_matches(|ch: char| {
            matches!(
                ch,
                ',' | '!' | '?' | '~' | '.' | ':' | ';' | '"' | '\'' | '“' | '”' | '…'
            ) || ch.is_whitespace()
        })
        .trim()
        .to_string()
    };
    if ends(after) {
        return Some((tidy(after), false));
    }
    if let Some(r) = ["아", "야"]
        .iter()
        .find_map(|v| after.strip_prefix(v).filter(|r| ends(r)))
    {
        return Some((tidy(r), false));
    }
    if let Some(r) = after.strip_prefix("이").filter(|r| ends(r)) {
        return Some((tidy(r), true));
    }
    if PARTICLES.iter().any(|p| after.starts_with(p)) || after.starts_with('이') {
        return None;
    }
    Some((tidy(after), true))
}

/// 헤이 꼴을 찾는 정규식(앞이 낱말 경계)
fn hey_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(r"(?:^|[^\p{{L}}\p{{N}}])(?:{HEY})")).expect("헤이 정규식")
    })
}

/// 헤이 뒤 정확한 호출어 — (뒤 말, 약함)
fn find_wake_ex(text: &str, words: &[String]) -> Option<(String, bool)> {
    let re = wake_regex(words)?;
    re.captures_iter(text)
        .filter_map(|c| c.get(2))
        .find_map(|name| after_name(&text[name.end()..]))
}

/// 헤이 뒤 비슷한 호출어 — (들린 호출어, 뒤 말, 약함). 정확한 호출어는 [`find_wake_ex`]가 먼저 본다
fn find_wake_loose(text: &str, words: &[String]) -> Option<(String, String, bool)> {
    let ws: Vec<Vec<char>> = words
        .iter()
        .map(|w| w.chars().filter(|c| !c.is_whitespace()).collect())
        .collect();
    for m in hey_regex().find_iter(text) {
        let tail = &text[m.end()..];
        // 헤이 뒤 문장부호·공백만 건넌다("헤이음악볶" 붙여 씀도 받는다)
        let start = tail.len()
            - tail
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .len();
        // 글자와 그 글자가 끝나는 자리(사이 공백 허용, 문장부호에서 멈춤)
        let mut got: Vec<(char, usize)> = vec![];
        for (i, c) in tail[start..].char_indices() {
            if c.is_whitespace() {
                continue;
            }
            if !c.is_alphanumeric() || got.len() > MAX_WAKE_CHARS {
                break;
            }
            got.push((c, start + i + c.len_utf8()));
        }
        let chars: Vec<char> = got.iter().map(|g| g.0).collect();
        for w in &ws {
            if let Some(k) = loose_len(&chars, w)
                && let Some((rest, weak)) = after_name(&tail[got[k - 1].1..])
            {
                return Some((chars[..k].iter().collect(), rest, weak));
            }
        }
    }
    None
}

/// 헤이 바로 뒤 낱말이 **끝 글자의 모음까지만** 호출어와 같은 꼴("음악도·음악고·음악돌" ↔ "음악봇") — (들린 낱말, 뒤 말).
/// 짧은 "봇"은 첫소리가 자주 바뀌어 적힌다(2026-12-25 운영 "음악도"). 조사일 수도 있어 [`decide`]가 끝에 명령 동사와
/// 곡명이 다 있을 때만 곡 담기로 받는다. 앞 글자는 모두 같은 소리, 글자 수도 같고, 한 낱말로 붙어 있어야 한다.
/// (원본 music.rs 에는 없다 — v5.01)
fn find_wake_vowel(text: &str, words: &[String]) -> Option<(String, String)> {
    for m in hey_regex().find_iter(text) {
        // "에이 음악도 별로네" — 투덜대는 말과 가릴 수 없다
        if m.as_str().ends_with("에이") {
            continue;
        }
        let tail = text[m.end()..].trim_start_matches(|c: char| !c.is_alphanumeric());
        let word: String = tail.chars().take_while(|c| c.is_alphanumeric()).collect();
        let heard: Vec<char> = word.chars().collect();
        let near = words.iter().any(|w| {
            let w: Vec<char> = w.chars().filter(|c| !c.is_whitespace()).collect();
            w.len() >= 3
                && heard.len() == w.len()
                && heard[..w.len() - 1].iter().zip(&w).all(|(a, b)| same_sound(*a, *b))
                && matches!((jamo(heard[w.len() - 1]), jamo(w[w.len() - 1])), (Some(a), Some(b)) if a.1 == b.1)
        });
        if near && !word.ends_with('좀') {
            return Some((word.clone(), tail[word.len()..].trim().to_string()));
        }
    }
    None
}

/// 말 맨 앞의 깨진 「헤이」([`SOFT_HEY`]) 뒤 말. 뒤에 띄어쓰기나 문장부호가 있어야 한다("해외 …"·"Apple …"은 아님)
fn after_soft_hey(text: &str) -> Option<&str> {
    let text = text.trim_start_matches(|c: char| !c.is_alphanumeric());
    SOFT_HEY
        .iter()
        .find_map(|hey| text.strip_prefix(hey).filter(|rest| rest.starts_with(|c: char| !c.is_alphanumeric())))
        .map(|rest| rest.trim_start_matches(|c: char| !c.is_alphanumeric()))
}

/// 말 맨 앞 낱말이 호출어의 "봇"만 깨진 꼴인가 — 앞 글자는 모두 같은 소리, 글자 수가 같고, 끝 글자가 ㅂ 소리 + ㅜ("음악부").
/// 봇 이름은 ㅗ·ㅓ 도 받는다("마참보"). (들린 낱말, 뒤 말, 봇 이름인가)
fn soft_name(text: &str, words: &[String]) -> Option<(String, String, bool)> {
    let word: String = text.chars().take_while(|c| c.is_alphanumeric()).collect();
    let heard: Vec<char> = word.chars().collect();
    let matches = |name: &str, vowels: &[u32]| {
        let name: Vec<char> = name.chars().filter(|c| !c.is_whitespace()).collect();
        let last = name.len().saturating_sub(1);
        name.len() >= 3
            && heard.len() == name.len()
            && heard[..last].iter().zip(&name).all(|(a, b)| same_sound(*a, *b))
            && jamo(name[last]).is_some_and(|j| j.0 == 7)
            && jamo(heard[last]).is_some_and(|j| j.0 == 7 && vowels.contains(&j.1))
    };
    // 중성 번호: ㅗ(ㅓ도 같은 묶음) = 4, ㅜ = 13
    let nick = words.iter().any(|w| key(w) == DEFAULT_WAKE) && matches(NICKNAME, &[4, 13]);
    (nick || words.iter().any(|w| matches(w, &[13])))
        .then(|| (word.clone(), text[word.len()..].trim().to_string(), nick))
}

/// 「헤이」(깨진 꼴 포함) 뒤의 "음악부"·"마참보" — (들린 낱말, 뒤 말). "에이 음악부 …"는 투덜대는 말일 수 있어 여기서 받지 않는다
/// (판단 모델에 묻는다).
fn find_wake_soft(text: &str, words: &[String]) -> Option<(String, String)> {
    let clear = hey_regex().find_iter(text).find_map(|m| {
        let grumble = m.as_str().ends_with("에이");
        soft_name(text[m.end()..].trim_start_matches(|c: char| !c.is_alphanumeric()), words)
            .filter(|(_, _, nick)| *nick || !grumble)
    });
    clear
        .or_else(|| after_soft_hey(text).and_then(|rest| soft_name(rest, words)))
        .map(|(word, rest, _)| (word, rest))
}

/// 곡 이름까지 갖춘 곡 담기인가(꾸미는 말뿐이면 아니다).
fn asks_for_song(rest: &str) -> bool {
    match parse_play_why(rest).0 {
        Intent::Play(q) | Intent::PlayNow(q) => !only_manner(&q),
        Intent::Pick(pick) => picks_songs(&pick),
        _ => false,
    }
}

/// 무엇을 고를지까지 말한 여러 곡 부탁인가.
fn picks_songs(pick: &Pick) -> bool {
    pick.words != picking::ANYTHING && !only_manner(&pick.words)
}

/// 「음악도 ○○ 틀어줘」의 ○○ 가 곡명이 아니라 꾸미는 말뿐인가 — 이때 "음악도"는 조사가 붙은 말이다.
fn only_manner(q: &str) -> bool {
    const MANNER: [&str; 33] = [
        "같이", "함께", "하나", "하나만", "한번", "한", "번", "크게", "작게", "조용히", "빨리", "얼른", "계속", "그냥", "제발", "좀",
        "다", "더", "또", "다시", "이제", "지금", "먼저", "나중에", "이따가", "잔잔하게", "신나게", "알아서", "나한테", "우리", "너도",
        "여기", "거기",
    ];
    let words: Vec<String> = q.split_whitespace().map(key).filter(|w| !w.is_empty()).collect();
    let thing = words.last().is_some_and(|w| {
        ["거", "걸", "것", "걸로", "거로", "소리로"].contains(&w.as_str())
            || (w.chars().count() > 2 && ["거", "것", "걸로", "으로", "기로", "하게", "나게"].iter().any(|t| w.ends_with(t)))
    });
    thing || words.iter().all(|w| MANNER.contains(&w.as_str()) || GENERIC.contains(&w.as_str()))
}

/// 헤이 없이 말 맨 앞에서 부른 호출어("음악봇 밤편지 틀어줘", 받아쓰기 변형 "음악법 …"도) — 받아쓰기가 짧은 "헤이"를 자주 빠뜨린다.
/// 곡 담기(동사+곡명)일 때만, 약한 꼴(조사·붙여 씀)은 안 받는다([`decide`]). (들린 호출어 — 정확하면 None, 뒤 말)
fn find_wake_start(text: &str, words: &[String]) -> Option<(Option<String>, String)> {
    // 앞에 헤이를 붙여 같은 규칙(띄어쓰기·끝 경계)으로 본다. 말 중간의 호출어는 헤이 뒤가 아니라 안 걸린다
    // (말 중간의 "헤이 음악봇"은 앞 단계에서 이미 걸렸다)
    let t = format!(
        "헤이 {}",
        text.trim_start_matches(|c: char| !c.is_alphanumeric())
    );
    find_wake_ex(&t, words)
        .filter(|(_, weak)| !weak)
        .map(|(r, _)| (None, r))
        .or_else(|| {
            find_wake_loose(&t, words)
                .filter(|(_, _, weak)| !weak)
                .map(|(w, r, _)| (Some(w), r))
        })
}

/// 판단 모델에 물을 음악봇 후보 — 헤이 뒤 말이 호출어와 조금만 비슷하고(규칙에는 안 걸림) 뒤가 곡 담기 꼴
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeAsk {
    /// 호출어로 들린 낱말
    pub word: String,
    /// 판단 모델에 보여 줄 말 — 부른 것 같은 자리부터 끝까지(그 앞 대화는 넣지 않는다)
    pub heard: String,
    pub query: String,
    /// 여러 곡 부탁이면 그 내용
    pub pick: Option<Pick>,
}

/// 음악봇 판정 결과 — 의도(None이면 원래 흐름으로)와 진단 표시(음악봇 근처 말일 때만)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub intent: Option<Intent>,
    pub note: Option<String>,
    /// 곡 담기면 곡명 앞·뒤 글자 수(문장부호·공백 뺌) — 사이드카 곡명 다시 받아쓰기(/stt-title)에 쓴다
    pub span: Option<(usize, usize)>,
    /// 규칙에는 안 걸렸지만 판단 모델에 물어볼 후보
    pub ask: Option<JudgeAsk>,
    /// 호출어 **뒤** 말(곡 요청 부분). AI 곡 추론에는 이것만 보낸다 — 호출어 앞 대화는 밖으로 안 나간다
    pub rest: Option<String>,
}

/// 받아쓴 말에서 호출어 뒤 요청 부분만. 호출어를 못 찾으면 `None`
pub fn request_part(text: &str, words: &[String]) -> Option<String> {
    decide(text, words).rest.filter(|r| !r.trim().is_empty())
}

fn alnum_count(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphanumeric()).count()
}

/// 곡명이 원문 어디에 있는지 — (앞 글자 수, 뒤 글자 수)
pub(super) fn title_span(text: &str, q: &str) -> Option<(usize, usize)> {
    let pos = text.rfind(q)?;
    Some((
        alnum_count(&text[..pos]),
        alnum_count(&text[pos + q.len()..]),
    ))
}

/// 헤이 뒤 낱말이 호출어와 조금 비슷한가(앞 두 글자 중 하나가 같은 소리) — 판단 모델 후보.
/// (들린 낱말, 그 뒤 말, 헤이부터 끝까지)
fn near_wake(text: &str, words: &[String]) -> Option<(String, String, String)> {
    for m in hey_regex().find_iter(text) {
        let tail = text[m.end()..].trim_start_matches(|c: char| !c.is_alphanumeric());
        let word: String = tail.chars().take_while(|c| c.is_alphanumeric()).collect();
        if word.is_empty() {
            continue;
        }
        let wc: Vec<char> = word.chars().collect();
        let close = words.iter().any(|w| {
            let w: Vec<char> = w.chars().filter(|c| !c.is_whitespace()).collect();
            wc.len() + 2 >= w.len()
                && wc.len() <= w.len() + 3
                && w.iter().zip(&wc).take(2).any(|(a, b)| same_sound(*a, *b))
        });
        if close {
            let heard = text[m.start()..].trim_start_matches(|c: char| !c.is_alphanumeric());
            return Some((word.clone(), tail[word.len()..].trim().to_string(), heard.trim().to_string()));
        }
    }
    // 깨진 「헤이」 뒤의 비슷한 말("해 음악도 …"), 「헤이」까지 빠진 "음악부 …"
    let opening = text.trim_start_matches(|c: char| !c.is_alphanumeric());
    if let Some(rest) = after_soft_hey(text)
        && let Some((word, after, _)) = near_wake(&format!("헤이 {rest}"), words)
    {
        return Some((word, after, opening.trim().to_string()));
    }
    soft_name(opening, words).map(|(word, after, _)| (word, after, opening.trim().to_string()))
}

/// 받아쓴 말 → 음악봇 판정. ① 헤이 + 호출어 ② 헤이 + 비슷한 호출어(볶·보·법·꽃·보웃) ③ 말 맨 앞 호출어(헤이 빠짐, 곡 담기만)
/// ④ 안 걸렸어도 헤이 뒤가 조금 비슷하고 곡 담기 꼴이면 판단 모델 후보(ask).
/// 약한 꼴(호출어 뒤 '이'·붙여 씀)은 곡 담기만 받는다. 판정 근거(note)는 음악봇·헤이 근처 말이면 걸렸든 안 걸렸든 남긴다
pub fn decide(text: &str, words: &[String]) -> Decision {
    let found = find_wake_ex(text, words)
        .map(|(r, weak)| ("헤이+호출어".to_string(), r, weak))
        .or_else(|| {
            find_wake_loose(text, words)
                .map(|(w, r, weak)| (format!("헤이+비슷한 호출어 '{w}'"), r, weak))
        })
        .or_else(|| {
            find_wake_start(text, words).map(|(w, r)| match w {
                None => ("헤이 없이 맨 앞 호출어".to_string(), r, true),
                Some(w) => (format!("헤이 없이 맨 앞 비슷한 호출어 '{w}'"), r, true),
            })
        })
        .or_else(|| {
            // 「A 음악볶 …」·「베이 음악본 …」 — 깨진 헤이를 떼면 맨 앞 호출어다
            after_soft_hey(text)
                .and_then(|rest| find_wake_start(rest, words))
                .map(|(w, r)| {
                    let name = w.unwrap_or_else(|| "호출어".into());
                    (format!("깨진 헤이+'{name}'"), r, true)
                })
        })
        .or_else(|| {
            find_wake_soft(text, words)
                .filter(|(_, r)| asks_for_song(r))
                .map(|(w, r)| (format!("헤이+깨진 호출어 '{w}'"), r, true))
        })
        .or_else(|| {
            find_wake_vowel(text, words)
                .filter(|(_, r)| asks_for_song(r))
                .map(|(w, r)| (format!("헤이+끝소리만 다른 호출어 '{w}'"), r, true))
        });
    if let Some((via, rest, play_only)) = found {
        let (intent, why) = parse_play_why(&rest);
        // 약한 꼴은 지금 곡을 끊지 않는다 — 「바로」도 대기열 끝에 담는다
        let intent = match intent {
            Intent::PlayNow(q) if play_only => Intent::Play(q),
            other => other,
        };
        let take = match &intent {
            Intent::NotCommand => false,
            Intent::Play(_) => true,
            // 「음악봇 추천해줘」는 봇 이야기일 수 있다 — 헤이가 없으면 무엇을 고를지까지 말해야 받는다.
            Intent::Pick(pick) => !play_only || !pick.ask || pick.words != picking::ANYTHING,
            _ => !play_only,
        };
        let what = match &intent {
            Intent::Play(q) => format!("곡 담기 '{}'", q.chars().take(30).collect::<String>()),
            Intent::PlayNow(q) => {
                format!("곡 담기(바로 틀기) '{}'", q.chars().take(30).collect::<String>())
            }
            // 고를 말은 적지 않는다(이 줄은 받아쓴 글 없이 남는 기록에도 들어간다).
            Intent::Pick(pick) if pick.ask => "여러 곡 추천".into(),
            Intent::Pick(_) => "여러 곡 담기".into(),
            Intent::AskTitle => "곡명 없음(되묻기)".into(),
            Intent::Stop => "일시정지".into(),
            Intent::Resume => "이어 틀기".into(),
            Intent::NowPlaying => "지금 곡 묻기".into(),
            Intent::NextUp => "다음 곡 묻기".into(),
            Intent::Volume(_) => "볼륨".into(),
            Intent::Skip => "넘기기".into(),
            Intent::NotCommand => format!("명령 아님({why})"),
        };
        let note = if !take && play_only {
            format!("{via} → {what} — 헤이 없거나 붙여 쓴 꼴은 곡 담기만 받음")
        } else {
            format!("{via} → {what}")
        };
        let span = match (&intent, take) {
            (Intent::Play(q) | Intent::PlayNow(q), true) => title_span(text, q),
            _ => None,
        };
        return Decision {
            intent: take.then_some(intent),
            note: Some(note),
            span,
            ask: None,
            rest: Some(rest),
        };
    }
    // 규칙에는 안 걸렸지만 헤이 뒤가 조금 비슷하고 곡 담기 꼴이면 판단 모델에 묻는다
    if let Some((word, rest, heard)) = near_wake(text, words)
        && let Some((q, pick)) = match parse_play_why(&rest).0 {
            Intent::Play(q) | Intent::PlayNow(q) if !only_manner(&q) => Some((q, None)),
            Intent::Pick(pick) if picks_songs(&pick) => Some((pick.words.clone(), Some(pick))),
            _ => None,
        }
    {
        let note = format!(
            "헤이+'{word}' — 호출어와 조금 비슷, 곡 담기 꼴 '{}' → 판단 모델에 물음",
            q.chars().take(30).collect::<String>()
        );
        let span = title_span(text, pick.as_ref().and_then(|pick| pick.whole.as_deref()).unwrap_or(&q));
        return Decision {
            intent: None,
            note: Some(note),
            span,
            ask: Some(JudgeAsk { word, heard, query: q, pick }),
            rest: Some(rest),
        };
    }
    // 안 걸렸어도 음악봇 근처 말이면 이유를 남긴다
    let k = key(text);
    let hey = hey_regex().is_match(text);
    let has_wake = words
        .iter()
        .any(|w| !key(w).is_empty() && k.contains(&key(w)));
    let near = has_wake
        || ["음악", "뮤직", "봇", "볶", "music"]
            .iter()
            .any(|w| k.contains(w));
    let why = if has_wake {
        "호출어는 있는데 헤이 뒤·말 맨 앞이 아니거나 뒤에 조사가 붙음"
    } else if near && hey {
        "헤이 뒤가 음악봇 호출어와 다름"
    } else if near {
        "헤이도 호출어도 없음(음악·봇 낱말만)"
    } else {
        return Decision {
            intent: None,
            note: None,
            span: None,
            ask: None,
            rest: None,
        };
    };
    Decision {
        intent: None,
        note: Some(format!("안 걸림: {why}")),
        span: None,
        ask: None,
        rest: None,
    }
}

// ───────────────────────── 의도 ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeAsk {
    /// 이 값으로("볼륨 50"). 범위 검사는 처리하는 쪽이 서버 설정으로 한다
    Set(i32),
    /// 지금에서 이만큼("소리 줄여줘" = -[`VOLUME_STEP`], "볼륨 5 올려줘" = +5)
    By(i32),
}

/// 숫자 없이 "키워 줘·줄여 줘" 했을 때 움직이는 폭(%)
pub const VOLUME_STEP: i32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// 곡 담기 — 검색어
    Play(String),
    /// "밤편지 바로 틀어줘" — 찾은 곡을 지금 곡 자리에 넣고 넘어간다(대기열은 그대로). 검색어
    PlayNow(String),
    /// 여러 곡 — 「신나는 노래 추천해줘」(목록을 보여 주고 확인), 「미쿠 노래 3곡 담아줘」(바로 담기)
    Pick(Pick),
    /// 부르기만 했거나 명령 동사는 있는데 곡명이 없다("헤이 음악봇", "헤이 음악봇 노래 틀어줘") — 짧게 되묻는다
    AskTitle,
    /// "그만 틀어"·"꺼 줘"·"일시정지" — 전부 **일시정지**(대기열과 위치를 지킨다). 정지·비우기는 음성으로 하지 않는다
    Stop,
    /// "다시 틀어줘"·"이어서 틀어줘" — 일시정지를 푼다
    Resume,
    /// "지금 노래 뭐야" — 지금 곡을 채팅으로 알려 준다
    NowPlaying,
    /// "다음 노래 뭐야" — 다음 곡을 채팅으로 알려 준다(넘기지 않는다)
    NextUp,
    /// "볼륨 50"·"소리 줄여줘"
    Volume(VolumeAsk),
    /// "넘겨 줘"·"스킵"·"다음 곡" — 지금 곡을 건너뛴다(음악봇 직접 듣기만 처리, 디스코드 `/스킵`과 같은 길)
    Skip,
    /// 명령이 아닌 말("헤이 음악봇 좋더라") — 무시하고 원래 흐름(캐릭터 호출어)으로
    NotCommand,
}

/// 끝에 오는 명령 동사(명령형만) — 틀어(줘·주세요·봐)·재생(해 줘)·들려줘·넣어줘·담아줘·추가해줘. 뒤 문장부호는 무시.
/// "줄래·볼래" 같은 의문 어미는 받지 않는다. "들려"는 혼자면 "내 목소리 들려"(들리니?)라 줘·주세요가 붙어야.
/// "들어 줘"는 받아쓰기가 "틀어줘"를 적는 꼴이라(2026-12-16 운영: "헤이 음악볶, 복구노코토 들어줘.") 줘·주세요가 붙으면 받는다
/// — "내 말 좀 들어줘"는 곡명이 GENERIC이라 되묻기로 끝난다
fn verb_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?s)(?P<q>.*?)\s*(?:(?:틀어|트러|치러|넣어|담아|추가\s*해|재생\s*해|재생\s*시켜|플레이\s*해)\s*(?:줘|줘요|주세요|주라|봐|봐요|줘\s*봐|져)?|재생|(?:들려|들어)\s*(?:줘|줘요|주세요|주라))[\s.!~…]*$",
        )
        .expect("동사 정규식")
    })
}

/// 곡명으로 보지 않는 말(공백 뺀 꼴) — 이것만 남으면 곡명이 빈 것(되묻기)
const GENERIC: [&str; 40] = [
    "노래",
    "음악",
    "곡",
    "아무거나",
    "아무노래",
    "아무곡",
    "아무음악",
    "뭐",
    "뭐든",
    "뭐좀",
    "좀",
    "아무",
    "노래좀",
    "이거",
    "그거",
    "저거",
    "이것",
    "그것",
    "저것",
    "이노래",
    "그노래",
    "저노래",
    "이곡",
    "그곡",
    "저곡",
    "내목소리",
    "목소리",
    "소리",
    "내노래",
    "다른노래",
    "다른거",
    "다음곡",
    "다음노래",
    // "들어 줘"를 받으니 들어 달라는 말은 곡명이 아니다
    "말",
    "내말",
    "내말좀",
    "얘기",
    "내얘기",
    "이야기",
    "내이야기",
];
/// 이 낱말이 **그대로** 섞인 곡 요청은 담지 않는다("이거 끄고 밤편지 틀어줘") — 멈추라는 건지 담으라는 건지 모른다.
/// 낱말의 일부("꺼내 먹어요", "멈춰버린 시간", "그만큼")는 곡 이름이라 막지 않는다
const STOP_MIXED: [&str; 9] = [
    "끄고", "멈추고", "그만하고", "그만두고", "정지하고", "중지하고", "꺼줘", "멈춰줘", "그만해",
];

// ── 재생 조작 말 ── 띄어쓰기·문장부호를 뺀 **요청 전체**가 이 꼴일 때만 걸린다. 앞뒤에 다른 말이 붙으면
// (잡담·곡 이름) 걸리지 않는다. 곡 이름에 「멈춰·바로·다음·지금」이 들어도 곡 담기로 남는 까닭이다.

/// 군말
const FILL: &str = "(?:아|야|음|어|저기|근데|자|이제|지금|잠깐만?|잠시만?|좀|조금만?|일단|그냥|빨리|얼른|당장|바로)";
/// 지금 나오는 것을 가리키는 말
const THING: &str = "(?:나오는|나오고있는|틀고있는|재생중인|이거|이것|이|노래|노레|음악|뮤직|곡|거|재생|소리)(?:를|을|은|는|도)?";
/// 부탁 어미(받아쓰기가 "줘"를 "져·조·죠"로 적는 꼴까지). "줄래"는 물음이라 없다
const PLEASE: &str = "(?:줘봐|줘요|줘라|줘|주세요|주라|주십시오|져|조|죠|봐|요|라)?";
/// "뭐야"와 받아쓰기 변형(모야·머야·무야·뭐냐…)
const WHAT: &str = "(?:(?:뭐|모|머|뭔|무)(?:야|양|냐|니|지|죠|임|예요|에요|여|에여|인가요|인지|더라|였지|였더라|데)(?:알려|말해|가르쳐)?|뭐|뭔지(?:알려|말해|가르쳐)?|무엇(?:이야|인가요|입니까|인지)?)";

struct Controls {
    pause: Regex,
    resume: Regex,
    now: Regex,
    next: Regex,
    vol_set: Regex,
    vol_by: Regex,
}

fn controls() -> &'static Controls {
    static RE: std::sync::OnceLock<Controls> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        let re = |pattern: String| Regex::new(&pattern).expect("재생 조작 정규식");
        let ask = format!(
            "(?:(?:이|가|은|는|을|를|좀|도)?{WHAT}{PLEASE}|(?:을|를|좀)?(?:알려|말해|가르쳐){PLEASE})"
        );
        // "무슨 노래야"·"무슨 노래 나와"
        let which = "(?:무슨|어떤|뭔)(?:노래|노레|곡|음악)(?:이야|야|이냐|냐|니|이지|지|죠|예요|이에요|에요|인가요|인지알려줘|나와|나오냐|나오는거야|나오고있어|틀고있어|트는거야|틀어|이었지|였지)?";
        let song = "(?:노래|노레|곡|음악)";
        let name = "(?:제목|이름|가수)";
        let playing = "(?:나오는|나오고있는|나온|틀고있는|틀어진|틀어져있는|재생중인|재생되는|흘러나오는|듣고있는|듣는|들리는)";
        let volume = "(?:볼륨|볼룸|볼름|볼늄|불륨|벌륨|음량|소리|사운드)(?:을|를|은|이|좀)*";
        let number = "(?P<n>[0-9]{1,3}|[영공일이삼사오육칠팔구십백]{1,6})(?:프로|퍼센트|퍼)?";
        let up = "(?:키워|키와|키우|올려|올리|높여|높이|크게|업)";
        let down = "(?:줄여|주려|줄려|줄이|낮춰|낮추|내려|내리|작게|다운)";
        let more = "(?:좀|조금만?|살짝|약간|더|많이|확)*";
        let end = format!("(?:자|기)?(?:해)?{PLEASE}");
        Controls {
            pause: re(format!(
                "^(?:{FILL}|{THING})*(?:(?:그만(?:해|하자|틀어|틀자|들을래|듣자|재생해?)?|멈춰|멈추(?:자|어|기)?|일시정지|일시중지|일씨정지|[1일]시정지|정지|중지|스톱|스탑|stop|퍼즈|pause|꺼|끄(?:자|기))(?:좀)?(?:해|하자|시켜)?{PLEASE}(?:틀어{PLEASE})?|끄고조용히해?{PLEASE})(?:야|좀|이제|지금|빨리|노래|음악)*$"
            )),
            resume: re(format!(
                "^(?:{FILL}|{THING}|멈춘|멈췄던|아까)*(?:(?:다시|도로|계속|계속해서|이어|이어서|마저)(?:{FILL}|{THING})*(?:틀어|트러|틀자|재생해?|재생시켜|플레이해?|켜|시작해?|들려){PLEASE}|재개해?{PLEASE}|(?:일시)?(?:정지|중지)(?:를|좀)?(?:풀어|해제해?){PLEASE})$"
            )),
            now: re(format!(
                "^(?:저기|근데|혹시|아|어|음)*(?:(?:지금|현재|이거|이건|이게|이|요){{0,2}}(?:(?:{playing}(?:거|게|건|것)?)?(?:이)?{song}?(?:의)?{name}?{ask}|{playing}?(?:이)?{song}(?:의)?(?:은|는|이|가)?누구(?:노래|곡|거|꺼)?(?:야|지|예요|에요|냐)?|{which})|(?:지금|현재)(?:뭐|모|머)(?:나와|나오냐|나오는거야|나오고있어|틀고있어|트는거야|틀어놨어|재생중이야|듣고있어))$"
            )),
            next: re(format!(
                "^(?:저기|근데|혹시|아|어|음|그|바로)*(?:다음|다으|담)(?:에|은|번|번엔|번에|에는)?(?:(?:나올|나오는|틀|재생할|재생될){{0,1}}{song}?(?:거|꺼|게|건|것)?(?:의)?{name}?{ask}|{song}?(?:은|는|이|가)?{which}|{song}?(?:은|는|이|가)?(?:뭐|모|머)(?:나와|나오냐|나오는거야|나올거야|틀거야|틀어|틀건데|나올차례야)|{song}?(?:은|는|이|가)?누구(?:노래|곡|거|꺼)?(?:야|지|예요|에요|냐)?)$"
            )),
            vol_set: re(format!(
                "^(?:{FILL}|노래|음악)*{volume}{number}(?:(?:으로|로)?(?:(?:설정|조절|변경)?해?|맞춰|바꿔){PLEASE}|(?:으로|로)(?:{up}|{down}){end})$"
            )),
            vol_by: re(format!(
                "^(?:{FILL}|노래|음악)*{volume}{more}(?:{number}(?:만|만큼|정도|만큼만)?{more})?(?:(?P<up>{up})|(?P<down>{down})){end}$"
            )),
        }
    })
}

/// 받아쓴 숫자 — "50"·"오십"·"백이십"
fn spoken_number(text: &str) -> Option<i32> {
    if let Ok(n) = text.parse::<i32>() {
        return Some(n);
    }
    let digit = |c: char| "영일이삼사오육칠팔구".chars().position(|d| d == c).map(|d| d as i32);
    if matches!(text, "영" | "공") {
        return Some(0);
    }
    // 큰 자리부터 한 번씩만 — "십백"·"오오" 같은 것은 숫자가 아니다
    let (mut total, mut held, mut below) = (0, None, 1000);
    for c in text.chars() {
        let unit = match c {
            '백' => 100,
            '십' => 10,
            c => {
                if held.is_some() || below == 1 {
                    return None;
                }
                held = Some(digit(c).filter(|d| *d > 0)?);
                continue;
            }
        };
        if unit >= below {
            return None;
        }
        total += held.take().unwrap_or(1) * unit;
        below = unit;
    }
    Some(total + held.unwrap_or(0))
}

/// 곡을 묻는 말인가 — 물음표가 붙어도 빠져도 같다. 답만 하고 재생은 건드리지 않는다
fn parse_question(joined: &str) -> Option<(Intent, &'static str)> {
    let re = controls();
    if re.next.is_match(joined) {
        return Some((Intent::NextUp, "다음 곡 묻기"));
    }
    // "뭐야"·"알려줘"만으로는 무엇을 묻는지 모른다 — 곡·제목이나 나오는 중이라는 말이 있어야 한다
    let about_song = ["노래", "노레", "곡", "음악", "제목", "나오", "나와", "틀고", "틀어", "재생", "듣고", "듣는"]
        .iter()
        .any(|w| joined.contains(w));
    if about_song && re.now.is_match(joined) {
        return Some((Intent::NowPlaying, "지금 곡 묻기"));
    }
    None
}

/// 재생 조작 말인가(물음이면 부르지 않는다)
fn parse_control(joined: &str) -> Option<(Intent, &'static str)> {
    let re = controls();
    if re.pause.is_match(joined) {
        return Some((Intent::Stop, "멈춤 말"));
    }
    if re.resume.is_match(joined) {
        return Some((Intent::Resume, "이어 틀기 말"));
    }
    let number = |c: &regex::Captures| c.name("n").map(|n| spoken_number(n.as_str()));
    if let Some(c) = re.vol_set.captures(joined)
        && let Some(Some(n)) = number(&c)
    {
        return Some((Intent::Volume(VolumeAsk::Set(n)), "볼륨 말"));
    }
    if let Some(c) = re.vol_by.captures(joined) {
        let step = match number(&c) {
            None => VOLUME_STEP,
            Some(Some(n)) => n,
            Some(None) => return None,
        };
        let step = if c.name("up").is_some() { step } else { -step };
        return Some((Intent::Volume(VolumeAsk::By(step)), "볼륨 말"));
    }
    None
}

/// 곡명 자리에서 「바로」를 뗀다 — "밤편지 (지금) 바로"·"(지금) 바로 밤편지". 없으면 `None`.
/// 곡 이름의 일부로 보이는 「바로」("바로 너", "바로 이 순간", "… 바로 지금")는 떼지 않는다
pub(super) fn strip_now(q: &str) -> Option<String> {
    static RE: std::sync::OnceLock<(Regex, Regex, Regex)> = std::sync::OnceLock::new();
    let (only, head, tail) = RE.get_or_init(|| {
        let mark = r"(?:(?:지금|당장)[\s,.]*)?(?:바로|바루|빠로)(?:[\s,.]*좀)?";
        let re = |p: String| Regex::new(&p).expect("바로 정규식");
        (
            re(format!(r"^(?:{mark}|(?:바로|바루)\s*(?:지금|당장)|지금\s*당장|당장)$")),
            re(format!(r"^{mark}[\s,.]+(?P<q>.+)$")),
            re(format!(r"^(?P<q>.+?)[\s,.]+{mark}$")),
        )
    });
    if only.is_match(q) {
        return Some(String::new());
    }
    if let Some(c) = tail.captures(q) {
        return Some(c["q"].trim().to_string());
    }
    let c = head.captures(q)?;
    let title = c["q"].trim();
    let key: String = title.chars().filter(|c| c.is_alphanumeric()).collect();
    let first = title.split_whitespace().next().unwrap_or("");
    const PART_OF_TITLE: [&str; 13] = [
        "너", "나", "그", "이", "그대", "당신", "여기", "지금", "오늘", "그날", "우리", "내", "네",
    ];
    if PART_OF_TITLE.contains(&first) && !GENERIC.contains(&key.as_str()) {
        return None;
    }
    Some(title.to_string())
}
/// 넘기기로 보는 말 — 낱말이 이것으로 시작하면("넘겨 줘", "넘기자", "넘어가") 지금 곡을 건너뛴다
const SKIP_WORDS: [&str; 3] = ["넘겨", "넘기", "넘어가"];
/// 띄어쓰기를 뺀 말 어디에 있어도 넘기기("건너 뛰어줘", "스킵해 줘", "skip")
const SKIP_ANYWHERE: [&str; 4] = ["건너뛰", "건너띄", "스킵", "skip"];
/// "다음 곡"처럼 이것만(+ 틀어줘) 말하면 넘기기. "다음 곡 밤편지 틀어줘"는 곡 담기
const SKIP_NEXT: [&str; 12] = [
    "다음",
    "다음곡",
    "다음노래",
    "다음음악",
    "다음거",
    "다음꺼",
    "다음으로",
    "다음곡으로",
    "다음노래로",
    "다음곡으로가",
    "다음곡으로가줘",
    "다음으로가줘",
];

/// 넘기기 말인가 — 정지·부정·물음을 거른 뒤에 본다(`words` 는 문장부호를 뺀 낱말).
fn is_skip(rest: &str, words: &[String]) -> bool {
    let joined = words.concat().to_lowercase();
    if words
        .iter()
        .any(|w| SKIP_WORDS.iter().any(|s| w.starts_with(s)))
        || SKIP_ANYWHERE.iter().any(|s| joined.contains(s))
        || SKIP_NEXT.contains(&joined.as_str())
    {
        return true;
    }
    // "다음 곡 틀어줘" — 동사 앞이 "다음 곡"뿐일 때만
    verb_regex().captures(rest).is_some_and(|c| {
        let q: String = c
            .name("q")
            .map(|m| m.as_str())
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        SKIP_NEXT.contains(&q.as_str())
    })
}

/// 부정 — 낱말 그대로("안", "말고", "마", "못")면 곡 요청이 아니다("밤편지 말고 …", "안 틀어도 돼")
const NEGATIONS: [&str; 6] = ["안", "말고", "마", "말아", "못", "하지마"];

/// 하지 말라는 말인가. 끝이 「틀어줘」 같은 부탁이면 앞말은 곡 이름이라 그 안의 "안 돼"·"가지 마"는 부정으로 보지 않는다 —
/// 부탁하는 동사에 붙은 부정("안 틀어줘", "틀지 마 … 틀어줘", "하지 마 틀어줘")과 "말고"만 막는다. 부탁이 아니면 예전처럼 낱말만으로 막는다.
fn negated(rest: &str, words: &[String]) -> bool {
    let has = words
        .iter()
        .any(|w| NEGATIONS.contains(&w.as_str()) || w.ends_with("지마") || w.ends_with("지말아"));
    // 붙여 쓴 「안틀어줘」·「못틀어줘」 — 낱말로는 안 보이지만 동사를 떼면 「안」·「못」이 남는다.
    let glued = verb_regex()
        .captures(rest)
        .is_some_and(|asked| matches!(asked["q"].split_whitespace().last(), Some("안" | "못")));
    if glued {
        return true;
    }
    if !has || is_skip(rest, words) {
        return has;
    }
    let Some(asked) = verb_regex().captures(rest) else {
        return true;
    };
    let title: Vec<String> = asked["q"].split_whitespace().map(key).filter(|w| !w.is_empty()).collect();
    static STOP: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let stop = STOP.get_or_init(|| {
        Regex::new(r"(?:^|\s)(?:틀|듣|넣|담|끄|멈추|넘기|(?:재생|추가|플레이)\s?하)지\s?(?:마|말)").expect("부정 정규식")
    });
    title.iter().any(|w| w == "말고")
        || matches!(title.last().map(String::as_str), Some("안" | "못"))
        || title.concat() == "하지마"
        || stop.is_match(&title.join(" "))
}

/// 음악봇 호출어 뒤 말 → 의도. 순수 함수(LLM을 거치지 않는다).
/// 정지·부정 표현이 있으면 곡 요청이 아니고, 물음(물음표·의문 어미)은 명령이 아니다. 운영 흐름은 [`decide`]를 쓴다
#[cfg(test)]
pub fn parse_play(rest: &str) -> Intent {
    parse_play_why(rest).0
}

/// 어느 규칙에도 안 걸린 말 — 명령 동사가 없다.
const NO_VERB: &str = "끝에 명령 동사 없음";

/// 규칙이 아무 뜻도 찾지 못한 말인가(부정·물음·섞인 명령은 뜻을 안 것이다). 곡 이름만 말했을 수 있다.
pub(super) fn without_verb(rest: &str) -> bool {
    parse_play_why(rest) == (Intent::NotCommand, NO_VERB)
}

/// 목소리 대답을 켜고 끄거나 묻는 말인가.
pub(super) fn is_voice_switch(text: &str) -> bool {
    parse_voice_reply(text).is_some()
}

/// 발화 **맨 앞**에서 「헤이 + 정확한 호출어」로 또렷하게 불렀으면 그 뒤 말. 비슷하게 들린 호출어, 헤이가 빠진 것,
/// 호출어에 붙여 쓴 것, 말 중간에 나온 호출어는 아니다 — 동사 없이 곡 이름만 말한 것은 이때만 받는다. 「헤이」도 투덜대는 말이나
/// 다른 낱말일 수 있는 꼴(에이·해외·하이)이면 아니다.
pub(super) fn clear_call(text: &str, words: &[String]) -> Option<String> {
    let found = wake_regex(words)?.captures(text)?;
    if !matches!(found[1].to_lowercase().as_str(), "헤이" | "해이" | "헤의" | "해의" | "헤일" | "hey") {
        return None;
    }
    // 앞에 한 글자라도 있으면 하던 말에 이어진 것일 수 있다.
    if alnum_count(&text[..found.get(1)?.start()]) > 0 {
        return None;
    }
    after_name(&text[found.get(2)?.end()..]).filter(|(rest, weak)| !weak && !rest.is_empty()).map(|(rest, _)| rest)
}

/// [`parse_play`] + 판정 이유(진단 표시용)
fn parse_play_why(rest: &str) -> (Intent, &'static str) {
    let rest = rest.trim();
    if rest.is_empty() {
        return (Intent::AskTitle, "부르기만 함");
    }
    let moved = picking::reorder(rest);
    let rest = moved.as_deref().unwrap_or(rest);
    let words: Vec<String> = rest
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let words = picking::without_unheard(words);
    // 「발라드 말고 신나는 노래 추천해 줄래?」 — 부정·물음 규칙보다 먼저 본다(하지 말라는 말은 거기서 거른다).
    if let Some(pick) = picking::recommend(rest, &words) {
        return (Intent::Pick(pick), "추천 부탁");
    }
    let joined = words.concat().to_lowercase();
    let question = rest
        .trim_end_matches(['.', '!', '~', '…', ' '])
        .ends_with(['?', '？']);
    if let Some(found) = parse_question(&joined) {
        return found;
    }
    if !question && let Some(found) = parse_control(&joined) {
        return found;
    }
    if negated(rest, &words) {
        return (Intent::NotCommand, "부정 말");
    }
    // 물음은 명령이 아니다("내 목소리 들려?", "밤편지 틀어 줄래?")
    if question {
        return (Intent::NotCommand, "물음");
    }
    if is_skip(rest, &words) {
        // "그만 넘겨" — 넘기지 말라는 말인지, 그만하고 넘기라는 말인지 모른다
        if words
            .iter()
            .any(|w| ["그만", "멈", "정지", "중지", "꺼", "끄"].iter().any(|s| w.starts_with(s)))
        {
            return (Intent::NotCommand, "멈춤 말과 넘기기 말이 섞임");
        }
        return (Intent::Skip, "넘기기 말");
    }
    let Some(c) = verb_regex().captures(rest) else {
        return (Intent::NotCommand, NO_VERB);
    };
    let mut q = c
        .name("q")
        .map(|m| m.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    // 끝의 "좀"·"대기열에"는 뗀다("밤편지 좀 틀어줘", "밤편지 대기열에 넣어줘")
    for tail in ["대기열에", "큐에", "목록에", "좀"] {
        if let Some(t) = q
            .strip_suffix(tail)
            .filter(|t| t.ends_with(' ') || t.is_empty())
        {
            q = t.trim().to_string();
        }
    }
    // 곡명 앞뒤 문장부호("헤이 음악봇, 밤편지, 틀어줘.")
    let q = q
        .trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, ')' | '(' | '\'' | '"' | '&'))
        .trim()
        .to_string();
    let squeeze = |q: &str| q.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    // "밤편지 그만 틀어줘" — 그 곡을 멈추라는 말
    if q.split_whitespace().last() == Some("그만") {
        return (Intent::Stop, "멈춤 말");
    }
    if words.iter().any(|w| STOP_MIXED.contains(&w.as_str())) {
        return (Intent::AskTitle, "정지 말이 섞임");
    }
    let (q, now) = match strip_now(&q) {
        Some(title) => {
            let title = title.strip_suffix(" 좀").map(str::to_string).unwrap_or(title);
            (title.trim_matches([',', '.', ' ']).to_string(), true)
        }
        None => (q, false),
    };
    let qk = squeeze(&q);
    if now {
        // "다음 곡 바로 틀어줘"는 넘기기, "바로 다시 틀어줘"는 이어 틀기
        if SKIP_NEXT.contains(&qk.as_str()) {
            return (Intent::Skip, "넘기기 말");
        }
    }
    if qk.is_empty() || GENERIC.contains(&qk.as_str()) {
        return (Intent::AskTitle, "곡명 없음");
    }
    let q: String = q.chars().take(MAX_QUERY_CHARS).collect();
    if let Some(pick) = picking::several(&q, queues_only(rest))
        // 「별 다섯 개 바로 틀어줘」 — 곡 이름일 수 있는 말을 지금 틀라고 했으면 그 한 곡이다.
        && !(now && !queues_only(rest) && pick.whole.is_some())
    {
        return (Intent::Pick(pick), "여러 곡 담기");
    }
    // "바로 넣어줘·담아줘"는 대기열에 담으라는 말이다 — 지금 곡을 끊지 않는다
    if now && !queues_only(rest) {
        return (Intent::PlayNow(q), "바로 틀기");
    }
    (Intent::Play(q), "곡 담기")
}

/// 글(멘션)로 쓴 요청의 뜻.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    Command(Intent),
    /// 목소리 대답 켜기·끄기
    VoiceReply(bool),
    VoiceReplyStatus,
    /// 담을 수 없는 주소(유튜브·사운드클라우드가 아님)
    BadLink,
}

/// 멘션 뒤 글 → 뜻. 음성과 **같은 판정**([`parse_play_why`])을 쓰고, 글에만 있는 것(링크·목소리 대답 켜고 끄기)만 더 본다.
pub fn decide_typed(text: &str) -> Typed {
    if let Some(found) = parse_voice_reply(text) {
        return found;
    }
    let mut link = None;
    let mut rest: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        match as_link(word) {
            Some(url) if link.is_none() => link = Some(url),
            Some(_) => {}
            None => rest.push(word),
        }
    }
    let Some(url) = link else {
        return Typed::Command(parse_play_why(text).0);
    };
    if !crate::media::resolver::can_resolve(&url) {
        return Typed::BadLink;
    }
    // 주소는 곡 이름 자리에 놓고 나머지 말을 읽는다 — 「틀어줘 <주소>」도 「<주소> 바로 틀어줘」도 같다.
    let only_link = rest.iter().all(|word| {
        let word: String = word.chars().filter(|c| c.is_alphanumeric()).collect();
        word.is_empty() || GENERIC.contains(&word.as_str()) || ["이것도", "이거도", "부탁해", "부탁"].contains(&word.as_str())
    });
    if only_link {
        return Typed::Command(Intent::Play(url));
    }
    Typed::Command(match parse_play_why(&format!("링크곡 {}", rest.join(" "))).0 {
        Intent::PlayNow(_) => Intent::PlayNow(url),
        Intent::Play(_) => Intent::Play(url),
        // 주소 하나는 한 곡이다. 「이거랑 비슷한 노래 추천해줘 <주소>」는 무슨 곡인지 몰라 고를 수 없다.
        Intent::Pick(pick) => if pick.ask { Intent::NotCommand } else { Intent::Play(url) },
        other => other,
    })
}

/// 주소처럼 생긴 낱말이면 그 주소(`<…>`·끝 문장부호를 뗀다). 스킴 없는 `youtu.be/…` 도.
fn as_link(word: &str) -> Option<String> {
    let word = word
        .trim_matches(|c: char| matches!(c, '<' | '>' | '(' | ')' | '"' | '\'' | ',' | '!'))
        .trim_end_matches('.');
    let lower = word.to_lowercase();
    let schemed = lower.starts_with("http://") || lower.starts_with("https://");
    (word.is_ascii() && (schemed || (word.contains('/') && crate::media::resolver::can_resolve(word))))
        .then(|| word.to_string())
}

/// 「목소리 꺼줘」·「목소리로 대답 켜줘」·「목소리 대답 켜져 있어?」. 앞에 다른 말이 붙으면(「너의 목소리 …」) 곡 이름으로 남긴다.
fn parse_voice_reply(text: &str) -> Option<Typed> {
    static RE: std::sync::OnceLock<(Regex, Regex, Regex)> = std::sync::OnceLock::new();
    let (on, off, status) = RE.get_or_init(|| {
        let voice = "^(?:이제|다시|그냥|좀|음성|봇)*목소리(?:로)?(?:대답|답장|답변|답|응답|말)?(?:하는거|하는것|하기|기능)?(?:을|를|은|는|이|가|도|좀|이제|다시)*";
        let end = "(?:줘|줘요|주세요|주라|봐|라|요)?$";
        let re = |p: String| Regex::new(&p).expect("목소리 대답 정규식");
        (
            re(format!("{voice}(?:켜|켜기|켜자|키|켜놔|(?:대답|답|말)?해){end}")),
            re(format!("{voice}(?:꺼|끄기|끄|끄자|꺼놔|그만(?:해)?|(?:대답|답|말)?하지(?:마|말아|말고)){end}")),
            re(format!("{voice}(?:켜져있|꺼져있|켜있|꺼있|켜졌|꺼졌|켰|껐|상태|설정)[가-힣]{{0,6}}$")),
        )
    });
    let joined: String = text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    // 「목소리로 켜줘」처럼 대답이라는 말 없이 「해줘」만 붙으면 무엇을 하라는지 모른다.
    if status.is_match(&joined) {
        return Some(Typed::VoiceReplyStatus);
    }
    let question = text.trim_end().ends_with(['?', '？']);
    if question || matches!(joined.as_str(), "목소리해줘" | "목소리해") {
        return None;
    }
    if off.is_match(&joined) {
        return Some(Typed::VoiceReply(false));
    }
    on.is_match(&joined).then_some(Typed::VoiceReply(true))
}

/// 동사가 대기열에 담으라는 말인가("넣어 줘"·"담아 줘"·"추가해 줘")
fn queues_only(rest: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:넣어|담아|추가\s*해)\s*[가-힣\s]{0,6}[\s.!~…]*$").expect("담기 동사 정규식")
    })
    .is_match(rest)
}

/// 말이 없을 때 받아쓰기가 지어내는 상투 문구.
const JUNK: [&str; 8] = [
    "ご視聴ありがとうございました",
    "ありがとうございました",
    "チャンネル登録",
    "字幕",
    "thank you",
    "thanks for watching",
    "subscribe",
    "다음 영상에서",
];

/// 곡명 다시 받아쓰기 결과를 쓸지 — 음성 비서(`music::pick_title`)와 같은 규칙. 언어 자동 감지가 일본어·영어로
/// 확신하고(확률 0.8 이상, 평균 로그확률 -0.8 초과, 말소리 있음) 상투 환각 문구가 아닐 때만.
/// 한국어로 읽은 외국 곡명(「보쿠노코토」→「복구노코토」)은 자동 감지가 한국어거나 확신이 낮아 처음 것을 그대로 쓴다
/// (그건 AI 곡 추론이 소리로 맞춘다).
pub fn pick_title(
    text: &str,
    language: Option<&str>,
    prob: f64,
    logprob: f64,
    no_speech: f64,
) -> Option<String> {
    let t = text
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != ')' && c != '!')
        .trim();
    let n = t.chars().filter(|c| c.is_alphanumeric()).count();
    let lang_ok = matches!(language, Some("ja" | "en"));
    let lower = t.to_lowercase();
    (lang_ok
        && prob >= 0.8
        && logprob > -0.8
        && no_speech < 0.5
        && (2..=MAX_QUERY_CHARS).contains(&n)
        && !JUNK.iter().any(|j| lower.contains(j)))
    .then(|| t.to_string())
}

/// [`pick_title`] 이 버린 다시 받아쓰기도 소리 단서로는 쓸 만한가 — 말소리가 있고 상투 환각 문구가 아니면.
/// 언어·확률은 보지 않는다: 외국 곡명은 한국어로, 낮은 확률로 읽히는 일이 많다. 이 글은 검색어로 쓰지 않는다.
pub fn weak_title(text: &str, no_speech: f64) -> Option<String> {
    let t = text.trim();
    let n = t.chars().filter(|c| c.is_alphanumeric()).count();
    let lower = t.to_lowercase();
    (no_speech < 0.5 && (3..=MAX_QUERY_CHARS).contains(&n) && !JUNK.iter().any(|j| lower.contains(j)))
        .then(|| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 동사 없는 곡 이름은 또렷한 호출어 뒤에서만.
    #[test]
    fn only_a_clear_call_takes_a_bare_title() {
        let words = effective_wake(&[]);
        for (text, rest) in [
            ("헤이 음악봇, 보쿠노코토", "보쿠노코토"),
            ("헤이 음악 봇 리제 멜트.", "리제 멜트."),
            ("헤이 음악봇아 밤편지", "밤편지"),
        ] {
            assert_eq!(clear_call(text, &words).as_deref(), Some(rest), "{text}");
            assert_eq!(decide(text, &words).intent, None, "{text}");
        }
        for text in [
            "헤이 음악볶 보쿠노코토", "헤이 음악도 보쿠노코토", "음악봇 보쿠노코토", "헤이 음악봇이 보쿠노코토", "헤이 음악봇밤편지", "헤이 음악봇이랑 놀자",
            "내가 어제 헤이 음악봇 밤편지", "야, 헤이 음악봇 밤편지", "헤이 음악봇", "보쿠노코토", "에이 음악봇 별로야", "해외 음악봇 밤편지", "하이 음악봇 반가워", "페이 음악봇 밤편지",
        ] {
            assert_eq!(clear_call(text, &words), None, "{text}");
        }
    }

    /// 비슷하게 들린 호출어(v5.05 에서 넓어진 것까지)는 「틀어줘」 같은 동사가 있어야 한다. 동사가 없으면 곡 이름으로도,
    /// 판단 모델 후보로도 가지 않는다.
    #[test]
    fn a_misheard_wake_word_needs_a_verb() {
        let words = effective_wake(&[]);
        for call in [
            "헤이 음악볶", "헤이 음악본", "헤이 음악부", "헤이 음악도", "헤이 음마구", "헤이 마참봇", "헤이 마참보", "에이 마참보", "에이 음악봇", "에이 음악부", "해 음악봇",
            "해 음악부", "A 음악볶", "A 음악부", "베이 음악본", "배이 음악봇", "음악본", "음악봇", "음악부", "마참보", "페이 음악봇", "하이 음악봇",
        ] {
            for said in ["밤편지", "리제 멜트", "미쿠 노래", "미쿠 노래 3곡", "신나는 노래", "오늘 뭐 먹지", "진짜 재밌다", "신입 뽑는대"] {
                let text = format!("{call} {said}");
                let got = decide(&text, &words);
                assert_eq!((got.intent, got.ask), (None, None), "{text}");
                assert_eq!(clear_call(&text, &words), None, "{text}");
            }
            // 동사가 있으면 예전처럼 담거나 판단 모델에 묻는다.
            let text = format!("{call} 밤편지 틀어줘");
            let got = decide(&text, &words);
            assert!(got.intent == Some(Intent::Play("밤편지".into())) || got.ask.is_some(), "{text}: {got:?}");
            let text = format!("{call} 미쿠 노래 3곡 담아줘");
            let got = decide(&text, &words);
            assert!(matches!(got.intent, Some(Intent::Pick(_))) || got.ask.is_some_and(|ask| ask.pick.is_some()), "{text}");
        }
    }

    /// 멘션 글 — 음성과 같은 명령, 그리고 링크.
    #[test]
    fn typed_commands() {
        let play = |q: &str| Typed::Command(Intent::Play(q.into()));
        for (text, want) in [
            ("리제 멜트 틀어줘", play("리제 멜트")),
            ("리제 멜트 바로 틀어줘", Typed::Command(Intent::PlayNow("리제 멜트".into()))),
            ("지금 노래 뭐야", Typed::Command(Intent::NowPlaying)),
            ("지금 노래 뭐야?", Typed::Command(Intent::NowPlaying)),
            ("다음 곡 뭐야", Typed::Command(Intent::NextUp)),
            ("멈춰", Typed::Command(Intent::Stop)),
            ("다시 틀어줘", Typed::Command(Intent::Resume)),
            ("볼륨 40", Typed::Command(Intent::Volume(VolumeAsk::Set(40)))),
            ("넘겨줘", Typed::Command(Intent::Skip)),
            ("", Typed::Command(Intent::AskTitle)),
            ("오늘 날씨 좋다", Typed::Command(Intent::NotCommand)),
            ("https://youtu.be/dQw4w9WgXcQ", play("https://youtu.be/dQw4w9WgXcQ")),
            ("<https://www.youtube.com/watch?v=dQw4w9WgXcQ> 틀어줘", play("https://www.youtube.com/watch?v=dQw4w9WgXcQ")),
            ("틀어줘 https://youtu.be/dQw4w9WgXcQ", play("https://youtu.be/dQw4w9WgXcQ")),
            ("이 노래 틀어줘 youtu.be/dQw4w9WgXcQ", play("youtu.be/dQw4w9WgXcQ")),
            ("https://youtu.be/dQw4w9WgXcQ 바로 틀어줘", Typed::Command(Intent::PlayNow("https://youtu.be/dQw4w9WgXcQ".into()))),
            ("https://youtu.be/dQw4w9WgXcQ 틀지마", Typed::Command(Intent::NotCommand)),
            ("https://youtu.be/dQw4w9WgXcQ 이거 진짜 웃기다", Typed::Command(Intent::NotCommand)),
            ("https://example.com/a.mp3 틀어줘", Typed::BadLink),
            ("AC/DC Thunderstruck 틀어줘", play("AC/DC Thunderstruck")),
        ] {
            assert_eq!(decide_typed(text), want, "{text}");
        }
    }

    /// 목소리 대답 켜고 끄기는 곡 이름·음악 끄기·볼륨과 섞이지 않는다.
    #[test]
    fn typed_voice_reply_switch() {
        for text in ["목소리 꺼줘", "목소리로 대답하지 마", "목소리 대답 꺼 줘", "목소리로 대답 그만해", "목소리 좀 꺼주세요"] {
            assert_eq!(decide_typed(text), Typed::VoiceReply(false), "{text}");
        }
        for text in ["목소리로 대답 켜줘", "목소리 켜줘", "목소리로 대답해줘", "목소리 다시 켜줘", "목소리로 말해줘"] {
            assert_eq!(decide_typed(text), Typed::VoiceReply(true), "{text}");
        }
        for text in ["목소리 대답 켜져 있어?", "목소리 켜져있어", "목소리 꺼져 있나?", "목소리 대답 상태"] {
            assert_eq!(decide_typed(text), Typed::VoiceReplyStatus, "{text}");
        }
        for text in ["너의 목소리 틀어줘", "너의 목소리가 들려 틀어줘", "목소리 꺼줘 틀어줘"] {
            assert!(matches!(decide_typed(text), Typed::Command(Intent::Play(_) | Intent::AskTitle)), "{text}");
        }
        for text in ["너의 목소리 꺼줘", "목소리 틀어줘", "내 목소리 들려?", "목소리 좋다", "목소리 켜줄래?"] {
            assert!(!matches!(decide_typed(text), Typed::VoiceReply(_) | Typed::VoiceReplyStatus), "{text}");
        }
        for (text, want) in [
            ("꺼줘", Intent::Stop),
            ("노래 꺼줘", Intent::Stop),
            ("소리 꺼줘", Intent::Stop),
            ("소리 줄여줘", Intent::Volume(VolumeAsk::By(-VOLUME_STEP))),
        ] {
            assert_eq!(decide_typed(text), Typed::Command(want), "{text}");
        }
    }

    fn d() -> Vec<String> {
        vec![DEFAULT_WAKE.into()]
    }

    fn picked(text: &str) -> Option<Pick> {
        match decide(text, &d()).intent {
            Some(Intent::Pick(pick)) => Some(pick),
            _ => None,
        }
    }

    /// 「추천해줘」는 목록, 개수나 범위를 말한 「담아줘」는 여러 곡, 「○○ 노래 틀어줘」는 예전처럼 한 곡.
    #[test]
    fn several_songs() {
        let pick = picked("헤이 음악봇, 비 오는 날 듣기 좋은 노래 추천해 줄래?").unwrap();
        assert_eq!((pick.words.as_str(), pick.count, pick.ask), ("비 오는 날 듣기 좋은 노래", None, true));
        let pick = picked("헤이 음악봇 요네즈 켄시 노래 3개 틀어줘").unwrap();
        assert_eq!((pick.words.as_str(), pick.count, pick.ask), ("요네즈 켄시 노래", Some(3), false));
        // 여러 곡은 지금 곡을 끊지 않는다.
        assert!(picked("헤이 음악봇 신나는 노래 5곡 바로 틀어줘").is_some_and(|pick| !pick.ask));
        assert_eq!(parse_play_why("별 다섯 개 바로 틀어줘").0, Intent::PlayNow("별 다섯 개".into()));
        assert!(matches!(parse_play_why("별 다섯 개 틀어줘").0, Intent::Pick(_)));
        for (text, title) in [
            ("헤이 음악봇 신나는 노래 틀어줘", "신나는 노래"),
            ("헤이 음악봇 아이유 노래 틀어줘", "아이유 노래"),
            ("헤이 음악봇 신나는 노래 한 곡 담아줘", "신나는 노래 한 곡"),
            ("헤이 음악봇 신나는 노래 추천해서 틀어줘", "신나는 노래 추천해서"),
            ("헤이 음악봇 리제 멜트 담아줘", "리제 멜트"),
        ] {
            assert_eq!(decide(text, &d()).intent, Some(Intent::Play(title.into())), "{text}");
        }
        // 「안」이 들어도 하지 말라는 말이 아니다.
        assert_eq!(picked("헤이 음악봇 안 유명한 노래 추천해줘").unwrap().words, "안 유명한 노래");
        assert_eq!(picked("헤이 음악봇 안 유명한 노래 세 곡 담아줘").unwrap().count, Some(3));
        assert_eq!(picked("헤이 음악봇 노래 추천 안 해줘도 돼"), None);
        // 헤이가 빠져도 무엇을 고를지 말하면 받는다. 봇을 추천하는 말은 받지 않는다.
        assert!(picked("음악봇 신나는 노래 추천해줘").is_some());
        for text in ["음악봇 추천해줘", "헤이 음악도 추천해줘", "헤이 음악봇 노래 추천하지 마", "헤이 음악봇 자동추천 해줘", "노래 추천해줘"] {
            assert_eq!(picked(text), None, "{text}");
        }
        // 기록에 남는 판정 근거에 고를 말이 들지 않는다.
        assert!(!decide("헤이 음악봇 새벽 감성 노래 추천해줘", &d()).note.unwrap().contains("새벽"));
        assert!(matches!(
            decide_typed("미쿠 인기곡 랜덤으로 몇개 담아줘(최신꺼 위주)"),
            Typed::Command(Intent::Pick(Pick { count: None, ask: false, .. }))
        ));
        assert_eq!(
            decide_typed("https://youtu.be/dQw4w9WgXcQ 노래 5곡 담아줘"),
            Typed::Command(Intent::Play("https://youtu.be/dQw4w9WgXcQ".into()))
        );
    }

    #[test]
    fn wake_variants() {
        for (t, rest) in [
            ("헤이 음악봇 아이유 밤편지 틀어줘", "아이유 밤편지 틀어줘"),
            ("헤이 음악 봇 밤편지 틀어줘", "밤편지 틀어줘"),
            ("헤이음악봇 밤편지 틀어줘", "밤편지 틀어줘"),
            ("헤이, 음악봇. 밤편지 틀어줘", "밤편지 틀어줘"),
            ("해이 음악봇 밤편지 재생해", "밤편지 재생해"),
            ("Hey 음악봇 밤편지 틀어", "밤편지 틀어"),
            ("에이 음악 봇 밤편지 들려줘", "밤편지 들려줘"),
            ("헤이 음악봇아 밤편지 틀어줘", "밤편지 틀어줘"),
            ("아 헤이 음악봇 밤편지 틀어줘", "밤편지 틀어줘"),
            ("헤이 음악봇", ""),
        ] {
            assert_eq!(find_wake(t, &d()).as_deref(), Some(rest), "{t}");
        }
        // 서버별 호출어("뮤직봇", "노래 봇")
        let w = vec!["뮤직봇".to_string(), "노래 봇".to_string()];
        assert_eq!(
            find_wake("헤이 뮤직봇 밤편지 틀어줘", &w).as_deref(),
            Some("밤편지 틀어줘")
        );
        assert_eq!(
            find_wake("헤이 노래봇 밤편지 틀어줘", &w).as_deref(),
            Some("밤편지 틀어줘")
        );
        assert!(
            find_wake("헤이 음악봇 밤편지 틀어줘", &w).is_none(),
            "바꾼 서버에선 기본 호출어가 안 걸린다"
        );
    }

    #[test]
    fn wake_cohere_spellings() {
        for (t, rest) in [("페이 음악봇 스킵.", "스킵."), ("테이 음악봇 레이디언트 윙스 틀어줘.", "레이디언트 윙스 틀어줘.")] {
            assert_eq!(find_wake(t, &d()).as_deref(), Some(rest), "{t}");
        }
        for t in ["카카오페이 음악봇 스킵", "페이 음악 스킵", "스테이 음악봇 틀어줘"] {
            assert!(find_wake(t, &d()).is_none(), "{t}");
        }
        // 비슷한 호출어 앞에서는 받지 않는다
        for t in ["페이 음악 꽃 틀어줘", "테이 음악 복고풍 틀어줘", "테이 음악볶 밤편지 틀어줘", "테이 음악 보내줘"] {
            assert!(decide(t, &d()).intent.is_none(), "{t}");
        }
    }

    #[test]
    fn wake_false_positives() {
        for t in [
            "음악 봇 좋더라",
            "음악봇 밤편지 틀어줘",
            "음악봇이 노래 잘 고르네",
            "어제 음악 봇 틀어 놓고 잤어",
            "헤이 음악봇들 다 별로야",
            "헤이 음악봇이랑 놀자",
            "플랜에이음악봇 틀어줘",
            "헤이 클짱 음악 틀어줘",
            "헤이 음악 들으러 가자",
        ] {
            assert!(find_wake(t, &d()).is_none(), "{t}");
        }
        assert!(find_wake("헤이 음악봇", &[]).is_none());
    }

    #[test]
    fn intent_verbs_and_titles() {
        for (rest, q) in [
            ("아이유 밤편지 틀어줘", "아이유 밤편지"),
            ("아이유 밤편지 틀어 줘", "아이유 밤편지"),
            ("밤편지 틀어", "밤편지"),
            ("밤편지 틀어줘요.", "밤편지"),
            ("밤편지 틀어 주세요!", "밤편지"),
            ("밤편지 좀 틀어줘", "밤편지"),
            ("밤편지 재생해", "밤편지"),
            ("밤편지 재생해 줘", "밤편지"),
            ("밤편지 재생", "밤편지"),
            ("뉴진스 하입보이 들려줘", "뉴진스 하입보이"),
            ("뉴진스 하입보이 들려 주세요", "뉴진스 하입보이"),
            ("밤편지 틀어봐", "밤편지"),
            ("밤편지 대기열에 넣어줘", "밤편지"),
            ("밤편지 좀 대기열에 넣어 줘", "밤편지"),
            ("밤편지좀 틀어줘", "밤편지좀"),
            ("Ditto 틀어줘", "Ditto"),
            ("아이유 노래 틀어줘", "아이유 노래"),
        ] {
            assert_eq!(parse_play(rest), Intent::Play(q.into()), "{rest}");
        }
        for rest in [
            "",
            "틀어줘",
            "노래 틀어줘",
            "아무 노래 틀어 줘",
            "음악 재생",
            "뭐 좀 틀어 줘",
            "이거 틀어줘",
            "그 노래 틀어 줘",
            "아무거나 틀어",
            "내 목소리 들려줘",
        ] {
            assert_eq!(parse_play(rest), Intent::AskTitle, "{rest}");
        }
        // 정지 표현이 있으면 곡 요청이 아니다 — "노래 그만"을 검색하지 않는다(2026-12 리뷰)
        for rest in [
            "그만",
            "그만 틀어",
            "노래 꺼 줘",
            "꺼",
            "정지",
            "노래 그만 틀어줘",
            "음악 끄고 조용히 해 줘",
            "멈춰 줘",
            "그만해요 틀어줘",
        ] {
            assert_eq!(parse_play(rest), Intent::Stop, "{rest}");
        }
        // 명령 동사가 없거나 끝이 아니면 명령이 아니다
        // 물음·부정은 명령이 아니다 — "내 목소리 들려?"를 "내 목소리"로 검색하지 않는다(2026-12 리뷰)
        for rest in [
            "좋더라",
            "어제 틀어줬던 거 좋더라",
            "밤편지 틀었어",
            "틀어줘라고 했잖아",
            "이거 재생 시간이 길다",
            "내 목소리 들려?",
            "내 목소리 들려",
            "내 말 들려요?",
            "밤편지 틀어 줄래?",
            "밤편지 틀어줘?",
            "밤편지 틀어 줄래",
            "밤편지 틀어 볼래",
            "밤편지 말고 좋은날 틀어줘",
            "밤편지 안 틀어도 돼",
            "그거 틀지 마",
        ] {
            assert_eq!(parse_play(rest), Intent::NotCommand, "{rest}");
        }
        // 200자 한도
        let long = format!("{} 틀어줘", "가".repeat(300));
        assert!(matches!(parse_play(&long), Intent::Play(q) if q.chars().count() == 200));
    }

    /// 음성 비서와 같은 곡명 다시 받아쓰기 판정 + 2026-12-17 보조 PC 실측(합성 음성 「보쿠노코토」).
    #[test]
    fn title_pick() {
        assert_eq!(
            pick_title("アイドル", Some("ja"), 0.915, -0.029, 0.0).as_deref(),
            Some("アイドル")
        );
        assert_eq!(
            pick_title("Bad Apple", Some("en"), 0.884, -0.745, 0.0).as_deref(),
            Some("Bad Apple")
        );
        assert_eq!(pick_title("보크노코토트", Some("ko"), 0.518, -1.118, 0.0), None);
        assert_eq!(
            pick_title("ご視聴ありがとうございました", Some("ja"), 0.522, -0.267, 0.0),
            None
        );
        assert_eq!(pick_title("보디오로니카페루트", Some("ko"), 0.353, -0.613, 0.0), None);
        assert_eq!(pick_title("アイドル", Some("ja"), 0.6, -0.1, 0.0), None);
        assert_eq!(pick_title("ア", Some("ja"), 0.95, -0.1, 0.0), None);
    }

    /// 「헤이 음악봇 노래 넘겨줘」 — 넘기기. 정지·부정·물음이 먼저, "다음 곡 ○○ 틀어줘"는 곡 담기(2026-12-17 오너 요청)
    #[test]
    fn skip_phrases() {
        for rest in [
            "노래 넘겨줘",
            "넘겨",
            "넘겨 줘",
            "이 곡 넘겨주세요",
            "넘기자",
            "다음 곡으로 넘어가",
            "스킵",
            "스킵해 줘",
            "Skip",
            "건너 뛰어줘",
            "다음 곡",
            "다음 곡 틀어줘",
            "다음 노래 틀어 줘.",
            "다음으로",
            "다음 곡으로 가줘",
        ] {
            assert_eq!(parse_play(rest), Intent::Skip, "{rest}");
        }
        for (rest, want) in [
            ("넘기지 마", Intent::NotCommand),
            ("넘기지마", Intent::NotCommand),
            ("이거 넘길까?", Intent::NotCommand),
            ("다음 곡 뭐야?", Intent::NextUp),
            // 「이제 넘기지 말라」인지 「그만하고 넘겨」인지 모른다 — 넘기지도 멈추지도 않는다
            ("그만 넘겨", Intent::NotCommand),
            (
                "다음 곡 밤편지 틀어줘",
                Intent::Play("다음 곡 밤편지".into()),
            ),
            ("밤편지 틀어줘", Intent::Play("밤편지".into())),
        ] {
            assert_eq!(parse_play(rest), want, "{rest}");
        }
        assert_eq!(
            decide("헤이 음악봇 노래 넘겨줘", &d()).intent,
            Some(Intent::Skip)
        );
        assert_eq!(
            decide("헤이 음악봇, 스킵.", &d()).intent,
            Some(Intent::Skip)
        );
        // 헤이 빠진 약한 꼴은 곡 담기만 — 넘기기도 받지 않는다(옆 사람 말로 곡이 넘어가지 않게)
        assert_eq!(decide("음악봇 넘겨", &d()).intent, None);
    }

    /// 재생 조작 말(2026-12-25 오너 요청) — 물음표·띄어쓰기·받아쓰기 변형이 달라도 같은 뜻이면 같은 의도
    #[test]
    fn control_phrases() {
        use VolumeAsk::{By, Set};
        let table: Vec<(Intent, Vec<&str>)> = vec![
            (Intent::NowPlaying, vec![
                "지금 노래 뭐야", "지금 노래 뭐야?", "지금노래뭐야", "이 노래 뭐야?", "이거 무슨 노래야",
                "이거 무슨 노래야?", "지금 나오는 노래 제목 뭐야", "지금 나오는 노래 뭐야?", "지금 곡 뭐야.",
                "이 노래 제목이 뭐야?", "이 노래 제목 알려줘", "지금 무슨 노래 나와?", "무슨 노래야?", "이거 노래 뭐야",
                "지금 뭐 나와?", "지금 나오는 거 뭐야?", "이 노래 누구 노래야?", "지금 노래 모야", "지금 노래 머야?",
                "이 곡 뭐예요?", "노래 제목 뭐야", "이거 제목 뭐야", "지금 재생 중인 곡 뭐야?", "지금 노레 뭐야",
                "지금 노래 뭔지 알려줘", "지금 듣고 있는 노래 뭐야?",
            ]),
            (Intent::NextUp, vec![
                "다음 노래 뭐야", "다음 노래 뭐야?", "다음노래뭐야", "다음 곡 뭐야", "다음 곡 뭐야?", "다음 곡은 뭐야?",
                "다음에 뭐 나와?", "다음에 나올 노래 뭐야", "다음 무슨 노래야?", "다음 곡 제목 뭐야", "다음 노래 알려줘",
                "다음 노래 모야", "다음 노래 뭐예요?", "담 노래 뭐야", "다음 뭐야?", "다음 곡 뭐 나와?", "다음 노래 뭐지?",
            ]),
            (Intent::Stop, vec![
                "멈춰", "멈춰.", "멈춰 줘", "그만", "꺼줘", "꺼 줘", "노래 꺼줘", "일시정지", "일시 정지", "일시정지 해줘",
                "일시중지", "정지", "노래 멈춰줘", "음악 좀 꺼줘", "잠깐 멈춰", "잠깐만 멈춰줘", "이제 그만", "노래 그만",
                "스톱", "노래 정지해 줘", "1시 정지", "그만 틀어줘", "지금 나오는 노래 꺼줘", "음악 멈춰 주세요",
                "멈춰져", "그만해",
            ]),
            (Intent::Resume, vec![
                "다시 틀어줘", "계속 틀어줘", "이어서 틀어줘", "다시 재생", "다시 재생해줘", "계속 재생해 줘", "이어 틀어줘",
                "노래 다시 틀어줘", "음악 계속 틀어줘", "마저 틀어줘", "다시 켜줘", "재개해줘", "일시정지 풀어줘",
                "일시정지 해제", "다시 틀어져", "다시 바로 틀어줘", "바로 다시 틀어줘", "멈춘 노래 다시 틀어줘",
            ]),
            (Intent::Volume(Set(50)), vec![
                "볼륨 50", "볼륨 50.", "볼륨 50으로 해줘", "볼륨 오십", "볼륨 오십으로 맞춰줘", "소리 50으로 줄여줘",
                "볼륨 50%", "볼륨 50프로로 해줘", "볼룸 50", "볼륨 좀 50으로 해줘", "볼륨을 50으로 바꿔줘",
            ]),
            (Intent::Volume(Set(120)), vec!["볼륨 백이십", "볼륨 120"]),
            (Intent::Volume(Set(0)), vec!["볼륨 0", "볼륨 영"]),
            (Intent::Volume(By(10)), vec![
                "소리 키워줘", "소리 좀 키워줘", "볼륨 올려줘", "볼륨 높여 줘", "소리 더 크게", "소리 크게 해줘", "볼륨 업",
                "노래 소리 좀 키워줘", "볼륨 십 올려줘",
            ]),
            (Intent::Volume(By(-10)), vec![
                "소리 줄여줘", "소리 좀 줄여 줘", "볼륨 낮춰줘", "볼륨 내려줘", "소리 작게 해줘", "소리 주려줘", "볼늄 줄여줘",
                "볼륨 조금만 줄여줘", "음악 소리 좀 줄여줘",
            ]),
            (Intent::Volume(By(5)), vec!["볼륨 5 올려줘", "볼륨 5만 올려줘"]),
        ];
        for (want, phrases) in &table {
            for rest in phrases {
                assert_eq!(&parse_play(rest), want, "{rest}");
            }
        }
    }

    #[test]
    fn play_now_phrases() {
        for (rest, q) in [
            ("밤편지 바로 틀어줘", "밤편지"),
            ("아이유 밤편지 바로 틀어 줘.", "아이유 밤편지"),
            ("지금 바로 밤편지 틀어줘", "밤편지"),
            ("바로 밤편지 틀어줘", "밤편지"),
            ("밤편지 지금 바로 틀어줘", "밤편지"),
            ("밤편지 좀 바로 틀어줘", "밤편지"),
            ("밤편지, 바로, 틀어줘.", "밤편지"),
            ("밤편지 바로 재생해줘", "밤편지"),
            ("밤편지 바로 재생", "밤편지"),
            ("밤편지 빠로 틀어줘", "밤편지"),
            ("바로 너의 의미 틀어줘", "너의 의미"),
        ] {
            assert_eq!(parse_play(rest), Intent::PlayNow(q.into()), "{rest}");
        }
        for rest in ["바로 틀어줘", "지금 바로 틀어줘", "노래 바로 틀어줘", "바로 노래 틀어줘", "바로 이 노래 틀어줘"] {
            assert_eq!(parse_play(rest), Intent::AskTitle, "{rest}");
        }
        for rest in ["다음 곡 바로 틀어줘", "바로 다음 곡 틀어줘", "바로 넘겨줘"] {
            assert_eq!(parse_play(rest), Intent::Skip, "{rest}");
        }
        // 물음·부정은 그대로 명령이 아니다
        for rest in ["밤편지 바로 틀어 줄래?", "밤편지 바로 틀어줘?", "밤편지 말고 바로 좋은날 틀어줘", "바로 틀지 마"] {
            assert_eq!(parse_play(rest), Intent::NotCommand, "{rest}");
        }
        // 곡명 다시 받아쓰기 자리 — 「바로」는 곡명 밖
        assert_eq!(decide("헤이 음악봇 밤편지 바로 틀어줘", &d()).span, Some((5, 5)));
        // 헤이가 빠졌거나 붙여 쓴 꼴은 지금 곡을 끊지 않고 대기열에 담는다
        for t in ["음악봇 밤편지 바로 틀어줘", "헤이 음악꽃밤편지 바로 틀어줘"] {
            assert_eq!(decide(t, &d()).intent, Some(Intent::Play("밤편지".into())), "{t}");
        }
    }

    /// 곡 이름에 조작 말이 들어도 곡 담기
    #[test]
    fn titles_with_control_words() {
        for (rest, q) in [
            ("멈춰버린 시간 틀어줘", "멈춰버린 시간"),
            ("시간아 멈춰라 틀어줘", "시간아 멈춰라"),
            ("비투비 멈춰 틀어줘", "비투비 멈춰"),
            ("자이언티 꺼내 먹어요 틀어줘", "자이언티 꺼내 먹어요"),
            ("그만큼 틀어줘", "그만큼"),
            ("바로 너 틀어줘", "바로 너"),
            ("바로 이 순간 틀어줘", "바로 이 순간"),
            ("바로크 음악 틀어줘", "바로크 음악"),
            ("스탠딩에그 바로 지금 틀어줘", "스탠딩에그 바로 지금"),
            ("똑바로 틀어줘", "똑바로"),
            ("다음 생에 틀어줘", "다음 생에"),
            ("다음 곡 밤편지 틀어줘", "다음 곡 밤편지"),
            ("지금 만나러 갑니다 틀어줘", "지금 만나러 갑니다"),
            ("다시 만난 세계 틀어줘", "다시 만난 세계"),
            ("이 노래 다시 부르기 틀어줘", "이 노래 다시 부르기"),
            ("정지영 틀어줘", "정지영"),
            ("이 노래 뭐야 틀어줘", "이 노래 뭐야"),
            ("소리 질러 틀어줘", "소리 질러"),
            ("볼륨을 높여요 틀어줘", "볼륨을 높여요"),
        ] {
            assert_eq!(parse_play(rest), Intent::Play(q.into()), "{rest}");
        }
        for rest in ["밤편지 바로 담아줘", "밤편지 바로 대기열에 넣어줘"] {
            assert_eq!(parse_play(rest), Intent::Play("밤편지".into()), "{rest}");
        }
        assert_eq!(parse_play("이거 끄고 밤편지 틀어줘"), Intent::AskTitle);
    }

    /// 조작 말과 비슷하지만 조작이 아닌 말 — 호출어가 잡혔어도 재생을 건드리지 않는다
    #[test]
    fn control_near_misses() {
        for rest in [
            "멈추지 마", "끄지 마", "그만하지 마", "안 멈춰", "안 꺼져", "이거 언제 멈춰?", "왜 멈췄어", "왜 꺼졌어?",
            "멈춰 줄래?", "꺼 줄래?", "그만 들을까?", "불 꺼줘", "티비 꺼줘", "마이크 꺼 줘", "게임 그만하자", "정지 화면이야",
            "다시 해봐", "다시 말해줘", "계속 말해봐", "이어서 하자", "다시 틀어 줄래?", "계속 그러네",
            "뭐야", "뭐야?", "이거 뭐야", "지금 뭐야?", "지금 뭐 해?", "지금 몇 시야", "그 노래 뭐야", "아까 노래 뭐야",
            "방금 노래 뭐였지", "제일 좋은 노래 뭐야?", "노래 추천하지 마", "이 노래 어때?", "이 노래 좋다", "이 노래 뭐가 좋아",
            "다음 주에 뭐 해?", "다음 판 뭐야", "다음에 하자", "다음 사람 누구야?", "다음 맵 뭐야?", "다음 노래 좋다",
            "소리 들려?", "소리 안 들려", "소리 왜 이렇게 커?", "소리가 작아", "볼륨 좀", "볼륨 몇이야?", "볼륨 50이야?",
            "내 소리 좀 줄여줘", "게임 소리 줄여줘", "마이크 소리 키워줘", "볼륨 오오", "볼륨 십백", "소리 이상해", "소리 지르지 마",
            "알려줘", "제발 그만 좀 싸워", "멈춰 있네", "일시정지 된 거야?",
        ] {
            let got = parse_play(rest);
            assert_eq!(got, Intent::NotCommand, "{rest}");
        }
    }

    /// 기존 오호출 시험에 쓰던 잡담·잡음(호출어 없음)과, 그 말이 호출어 바로 뒤에 붙었을 때(제일 나쁜 경우).
    /// 재생을 바꾸는 새 명령이 하나도 나오면 안 된다.
    #[test]
    fn chatter_never_touches_playback() {
        let chatter = [
            "음악 볼륨 좀 줄여 줘 봐 하더라", "오늘 음악방송 봤어?", "봇 또 고장났네", "오늘 날씨 어때", "다들 반가워",
            "음악보다 영화 틀어줘", "음악 법 공부하는 중이야", "그 음악봇 밤편지 틀어줬잖아", "법칙 알려줘",
            "노래방 가자", "내 말 좀 들어줘", "좋더라", "이거 재생 시간이 길다", "다 별로야", "랑 놀자", "노래 잘 고르네",
            "어제 틀어 놓고 잤어", "야 너 어디야", "아 진짜 짜증나", "밥 먹었어?", "잠깐만 화장실", "나 이제 잔다", "그만 자자",
            "지금 몇 시야", "지금 뭐 해", "지금 어디야?", "이거 뭐야", "이거 누구야?", "이게 무슨 소리야", "무슨 말이야",
            "무슨 게임 해?", "다음에 봐", "다음 판 가자", "다음 주에 만나", "다시 해 보자", "계속 해", "계속 죽네", "이어서 가자",
            "소리 질러", "소리 안 나", "내 소리 들려?", "마이크 꺼졌어", "마이크 좀 줄여봐", "불 꺼", "컴퓨터 꺼졌어", "멈췄어",
            "렉 걸려서 멈췄네", "정지 당했어", "바로 갈게", "바로 옆이야", "당장 와", "50번 했어", "오십 명이래", "백 원만",
            "크게 말해", "작게 말해", "올려 줘 파티", "내려줘 차에서", "시끄러워", "조용히 해", "아 배고파", "ㅋㅋㅋㅋ", "음", "아니",
            "감사합니다", "시청해 주셔서 감사합니다", "다음 영상에서 만나요", "구독과 좋아요 부탁드립니다",
            "MBC 뉴스 이덕영입니다", "Thank you.", "ご視聴ありがとうございました",
        ];
        let changes = |intent: &Option<Intent>| {
            matches!(intent, Some(Intent::Stop | Intent::Resume | Intent::Volume(_) | Intent::PlayNow(_)))
        };
        let answers = |intent: &Option<Intent>| matches!(intent, Some(Intent::NowPlaying | Intent::NextUp));
        let mut near_plays = 0;
        for text in chatter {
            let bare = decide(text, &d()).intent;
            assert_eq!(bare, None, "{text}");
            // 끝소리만 다른 꼴 뒤에서는 곡 담기 말고 아무것도 하지 않는다.
            let near = decide(&format!("헤이 음악도 {text}"), &d()).intent;
            assert!(matches!(near, None | Some(Intent::Play(_))), "{text}: {near:?}");
            near_plays += usize::from(near.is_some());
            let called = decide(&format!("헤이 음악봇 {text}"), &d()).intent;
            assert!(!changes(&called) && !answers(&called), "{text}: {called:?}");
        }
        println!("잡담·잡음 {}개: 호출어 없이 0, 호출어 뒤 0, 「헤이 음악도」 뒤 곡 담기 {near_plays}", chatter.len());
    }

    /// 헤이가 빠졌거나 호출어에 붙은 꼴은 조작도 묻기도 받지 않는다
    #[test]
    fn controls_need_the_full_wake_word() {
        for t in [
            "음악봇 멈춰", "음악봇 다음 노래 뭐야", "음악봇 지금 노래 뭐야?", "음악봇 볼륨 50", "음악봇 소리 줄여줘",
            "음악봇 다시 틀어줘", "음악 멈춰", "헤이 음악 볼륨 좀 줄여줘", "지금 노래 뭐야", "다음 노래 뭐야", "소리 줄여줘",
            "볼륨 50", "멈춰", "그만", "바로 틀어줘", "헤이 클짱 볼륨 50", "헤이 클짱 지금 노래 뭐야", "헤이 클짱 멈춰",
        ] {
            assert_eq!(decide(t, &d()).intent, None, "{t}");
        }
        for (t, want) in [
            ("헤이 음악볶, 지금 노래 뭐야?", Intent::NowPlaying),
            ("페이 음악봇 다음 노래 뭐야", Intent::NextUp),
            ("헤이 음악보 멈춰.", Intent::Stop),
            ("K. 음악봇 볼륨 30", Intent::Volume(VolumeAsk::Set(30))),
        ] {
            assert_eq!(decide(t, &d()).intent, Some(want), "{t}");
        }
    }

    /// 음악봇 호출이 캐릭터 쪽 "그만"(is_stop) 판정보다 먼저 — "헤이 음악봇 그만"은 음악봇 의도(멈춤 안내)로 끝나고,
    /// 같은 말이 캐릭터 대답 멈춤으로 새지 않는다(voice.rs handle_text가 이 결과로 먼저 돌아간다)
    #[test]
    fn music_before_stop() {
        let rest = find_wake("헤이 음악봇 그만", &d()).unwrap();
        assert_eq!(rest, "그만");
        assert_eq!(parse_play(&rest), Intent::Stop);
        let rest = find_wake("헤이 음악봇 그만 틀어", &d()).unwrap();
        assert_eq!(parse_play(&rest), Intent::Stop);
        // 리뷰 회귀: 정지 말이 곡명으로 새지 않는다
        let rest = find_wake("헤이 음악봇 노래 그만 틀어줘", &d()).unwrap();
        assert_eq!(parse_play(&rest), Intent::Stop);
        let rest = find_wake("헤이 음악봇 내 목소리 들려?", &d()).unwrap();
        assert_eq!(parse_play(&rest), Intent::NotCommand);
    }

    /// 2026-12-16 운영에서 안 걸린 실제 받아쓰기와 large-v3-turbo가 흔히 적는 변형
    #[test]
    fn rest_drops_talk_before_the_wake_word() {
        let d = decide("어제 팀장이 야근하래서 짜증나 헤이 음악봇 밤편지 틀어줘", &d());
        assert!(matches!(d.intent, Some(Intent::Play(_))));
        let rest = d.rest.unwrap();
        assert!(rest.contains("밤편지") && !rest.contains("팀장"), "{rest}");
        assert_eq!(request_part("오늘 저녁 뭐 먹지", &[DEFAULT_WAKE.into()]), None);
    }

    #[test]
    fn decide_real_transcripts() {
        let play = |t: &str| match decide(t, &d()).intent {
            Some(Intent::Play(q)) => Some(q),
            _ => None,
        };
        for (t, q) in [
            ("헤이 음악볶, 복구노코토 들어줘.", "복구노코토"),
            ("헤이 음악봇 밤편지 들어 줘", "밤편지"),
            ("헤이 음악 복 밤편지 틀어줘", "밤편지"),
            ("헤이 음악보 밤편지 틀어 줘.", "밤편지"),
            ("Hey, 음악봇. 밤편지 틀어줘요.", "밤편지"),
            ("헤이 으막봇 밤편지 틀어줘", "밤편지"),
            ("하이 음악봇 밤편지 틀어줘", "밤편지"),
            ("해의 음악봇, 밤편지 틀어 주세요.", "밤편지"),
            ("헤이 음악봇, 밤편지, 틀어줘.", "밤편지"),
            ("헤이 음악봇 밤편지 재생시켜줘", "밤편지"),
            ("음악봇 밤편지 틀어줘", "밤편지"),
            ("음악 봇, 아이유 밤편지 틀어 줘.", "아이유 밤편지"),
            // 사이드카 TTS→받아쓰기 왕복에서 나온 꼴
            ("헤이 음악법 반편지 재생해줘.", "반편지"),
            ("헤이 음악보 다이유 반편지 틀어져.", "다이유 반편지"),
            ("헤이 음악봇 복구놓고 또 틀어줘.", "복구놓고 또"),
            ("음악법 반편지 틀어줘.", "반편지"),
        ] {
            assert_eq!(play(t).as_deref(), Some(q), "{t}");
        }
        // 헤이 없이 맨 앞이면 곡 담기만 — 되묻기·명령 아님은 원래 흐름으로
        for t in [
            "음악봇 노래 틀어줘",
            "음악봇 좋더라",
            "음악봇",
            "음악봇 그만",
        ] {
            assert_eq!(decide(t, &d()).intent, None, "{t}");
            assert!(decide(t, &d()).note.is_some(), "{t}");
        }
        // 비슷한 말이어도 아니다
        for t in [
            "헤이 음악을 틀어줘",
            "헤이 음악 좀 틀어줘",
            "헤이 음악 볼래",
            "헤이, 요박볶",
            "헤이 음악 추천해줘",
            "어제 음악봇 밤편지 틀어줘 하더라",
            "음악봇이 밤편지 틀어줘",
            "헤이 클짱 음악 틀어줘",
            "헤이 음악 들으러 가자",
            "내 말 좀 들어줘",
            "하이 클짱",
            "오늘 노래방 가자",
            // 단톡·음성 잡담 꼴
            "음악 볼륨 좀 줄여 줘",
            "오늘 음악방송 봤어?",
            "봇 또 고장났네",
            "헤이 클짱 오늘 날씨 어때",
            "하이 다들 반가워",
            "음악보다 영화 틀어줘",
            "음악 법 공부하는 중이야",
            "그 음악봇 밤편지 틀어줬잖아",
            "헤이 음악 법칙 알려줘",
            "에이 음악 별로다 다른 거 틀어줘",
            "야 음악봇 밤편지 틀어줘",
        ] {
            assert_eq!(decide(t, &d()).intent, None, "{t}");
        }
        // "들어 줘"로 들어 달라는 말은 곡명이 아니다
        assert_eq!(
            decide("헤이 음악봇 내 말 좀 들어줘", &d()).intent,
            Some(Intent::AskTitle)
        );
        // 근거 표시 — 음악봇 근처 말만
        assert!(decide("오늘 노래방 가자", &d()).note.is_none());
        assert!(
            decide("헤이, 요박볶", &d())
                .note
                .unwrap()
                .contains("헤이 뒤가")
        );
        assert!(
            decide("헤이 음악볶, 복구노코토 들어줘.", &d())
                .note
                .unwrap()
                .contains("비슷한 호출어 '음악볶'")
        );
        assert!(
            decide("헤이 음악봇 밤편지 틀었어", &d())
                .note
                .unwrap()
                .contains("동사 없음")
        );
        // 서버별 호출어도 비슷한 말을 받는다(마지막 글자 봇 → 볶)
        let w = vec!["뮤직봇".to_string()];
        assert_eq!(
            decide("헤이 뮤직볶 밤편지 틀어줘", &w).intent,
            Some(Intent::Play("밤편지".into()))
        );
        assert_eq!(decide("헤이 음악봇 밤편지 틀어줘", &w).intent, None);
    }

    /// 보조 PC 사이드카(large-v3-turbo) TTS→받아쓰기 왕복 21건(edge-tts 목소리 3개 × 문장 7개, 2026-12-16) — 전부 곡 담기여야 한다.
    /// 예전 규칙(헤이+정확한 "음악봇"+틀어줘)으로는 절반 넘게 놓쳤다(음악보·음악볶·음악법·음악본·틀어져)
    #[test]
    fn decide_sidecar_roundtrip() {
        for t in [
            "헤이 음악봇 복구놓고도 틀어줘.",
            "헤이 음악보 다이유 반편지 틀어줘.",
            "헤이 음악봇 뮤진스 하이포이 틀어져",
            "헤이 음악볶 반편지 재생해줘.",
            "음악봇 단편지 틀어줘.",
            "헤이 음악봇 반편지 틀어줘요.",
            "헤이 음악보 아이유 좋은 날 틀어줘",
            "헤이 음악봇 복구놓고 또 틀어줘.",
            "헤이 음악봇 아이오 반편지 틀어줘.",
            "헤이 음악봇 뉴진스 하이뽀이 틀어져.",
            "헤이 음악봇 단편지 재생해줘.",
            "음악볶 단편지 틀어줘.",
            "헤이 음악봇 단편지 틀어줘요.",
            "헤이, 음악보, 아이유 좋은 날 틀어줘.",
            "헤이 음악봇 복구놓고도 틀어줘.",
            "헤이 음악보 다이유 반편지 틀어져.",
            "헤이 음악본 뉴진스 하이 뽀이 틀어져.",
            "헤이 음악봇 반편지 재생해줘.",
            "음악법 반편지 틀어져.",
            "헤이 음악봇 반편지 틀어줘요.",
            "헤이, 음악봇, 아이유 좋은 날 틀어져.",
        ] {
            assert!(
                matches!(decide(t, &d()).intent, Some(Intent::Play(_))),
                "{t}: {:?}",
                decide(t, &d())
            );
        }
    }

    /// 2026-12-16 20:31~20:32 오너 재시도에서 안 걸린 실제 받아쓰기 + 사이드카 왕복("음악꽃", 붙여 씀)
    #[test]
    fn decide_retry_transcripts() {
        let play = |t: &str| match decide(t, &d()).intent {
            Some(Intent::Play(q)) => Some(q),
            _ => None,
        };
        for (t, q) in [
            ("헤이 음악보웃 야라라라 틀어줘", "야라라라"),
            ("해외 음악볶이 야가라라 틀어줘", "야가라라"),
            ("헤이 음악꽃 복후노코토 틀어줘", "복후노코토"),
            ("헤이 음악꽃배드 애플 틀어줘.", "배드 애플"),
            ("헤일 음악봇 반편지 재생해줘.", "반편지"),
            ("K. 음악보 아이유 좋은 날 틀어져", "아이유 좋은 날"),
            ("헤이 음악보 아이유 좋은 날 치러줘", "아이유 좋은 날"),
            ("헤이 음악봇이 밤편지 틀어줘", "밤편지"),
        ] {
            assert_eq!(play(t).as_deref(), Some(q), "{t}: {:?}", decide(t, &d()));
        }
        // 사이드카 곡명 왕복(2026-12-16 배포 뒤) — 곡 담기까지 간다(아이돌·bad apple은 곡명 다시 받아쓰기가 アイドル·Bad Apple로 바꾼다)
        for (t, q) in [
            ("헤이 음악봇 복구노코토 틀어줘.", "복구노코토"),
            ("헤이 음악봇 아이돌을 틀어줘.", "아이돌을"),
            ("헤이 음악본 요르니 카케로 틀어져.", "요르니 카케로"),
            ("헤이 음악법 베드애플 틀어줘", "베드애플"),
            ("헤이 음악번 아이돌 틀어줘", "아이돌"),
            ("해이 음악번 bad apple 틀어줘", "bad apple"),
        ] {
            assert_eq!(play(t).as_deref(), Some(q), "{t}");
        }
        // 일본어로 읽은 곡명을 한국어 받아쓰기가 통째로 빠뜨리면 되묻기(곡명 없음)
        assert_eq!(decide("헤이 음악본.", &d()).intent, Some(Intent::AskTitle));
        // 비명령·조사는 아니다
        for t in [
            "헤이 음악 보시래요.",
            "헤이 음악봇이랑 놀자",
            "헤이 음악봇들 다 별로야",
            "음악봇이 밤편지 틀어줘",
            "헤이 음악봇이 좋더라",
            "헤이 음악 보여줘",
        ] {
            assert!(
                !matches!(decide(t, &d()).intent, Some(Intent::Play(_))),
                "{t}: {:?}",
                decide(t, &d())
            );
        }
        // 캐릭터를 부른 말은 판단 후보도 아니다("헤이클장 야라라라 들어줘" — 클장은 클짱의 비슷한 말)
        assert_eq!(decide("헤이클장 야라라라 들어줘", &d()).ask, None);
        // 조금 비슷하고 곡 담기 꼴이면 판단 모델 후보
        let a = decide("헤이 음마구 밤편지 틀어줘", &d());
        assert_eq!(a.intent, None);
        assert_eq!(
            a.ask,
            Some(JudgeAsk {
                word: "음마구".into(),
                heard: "헤이 음마구 밤편지 틀어줘".into(),
                query: "밤편지".into(),
                pick: None,
            })
        );
        // 곡명 자리(앞·뒤 글자 수) — 사이드카 곡명 다시 받아쓰기에 쓴다
        assert_eq!(
            decide("헤이 음악볶, 복구노코토 들어줘.", &d()).span,
            Some((5, 3))
        );
        assert_eq!(decide("헤이 음악봇 밤편지 틀어줘", &d()).span, Some((5, 3)));
    }

    /// 끝소리만 다르게 적힌 호출어("음악도", 2026-12-25 운영) — 헤이·곡명·끝 명령 동사가 모두 있을 때만 곡 담기.
    #[test]
    fn last_sound_variants_need_hey_title_and_verb() {
        let play = |t: &str| match decide(t, &d()).intent {
            Some(Intent::Play(q)) => Some(q),
            _ => None,
        };
        let mut added = 0;
        for last in ["도", "돌", "독", "또", "고", "곡", "꼭", "못", "목", "옷", "홉", "톱", "놋", "덧", "것"] {
            let t = format!("헤이 음악{last} 이제 멜트 틀어줘");
            assert_eq!(play(&t).as_deref(), Some("이제 멜트"), "{t}: {:?}", decide(&t, &d()));
            added += usize::from(decide(&t, &d()).note.unwrap().contains("끝소리만"));
        }
        for (t, q) in [
            ("헤이, 음악도, 아이유 좋은 날 틀어줘.", "아이유 좋은 날"),
            ("해이 음악도 밤편지 재생해줘", "밤편지"),
            ("헤이 음악도 밤편지 바로 틀어줘", "밤편지"),
            ("헤이 음악도 오마이걸 틀어줘", "오마이걸"),
            ("헤이 음악도 너에게 틀어줘", "너에게"),
            ("헤이 음악도 권진아 위로 틀어줘", "권진아 위로"),
        ] {
            assert_eq!(play(t).as_deref(), Some(q), "{t}: {:?}", decide(t, &d()));
        }
        let w = vec!["뮤직봇".to_string()];
        assert_eq!(decide("헤이 뮤직도 밤편지 틀어줘", &w).intent, Some(Intent::Play("밤편지".into())));
        assert_eq!(decide("헤이 음악도 밤편지 틀어줘", &w).intent, None);

        // 조사로 쓴 "음악도"와, 비슷하지만 부른 말이 아닌 것
        let plain = [
            "음악도 틀어줘", "헤이 음악도 틀어줘", "헤이 음악도 좀 틀어줘", "헤이 음악도 좋더라", "헤이 음악도 같이 틀어줘",
            "헤이 음악도 하나 틀어줘", "헤이 음악도 크게 틀어줘", "헤이 음악도 신나는 거 틀어줘", "헤이 음악도 다른 걸로 틀어줘",
            "헤이 음악도 잔잔한 걸로 틀어줘", "헤이 음악도 계속 틀어줘", "헤이 음악도 적당한 크기로 틀어줘", "헤이 음악도 작은 소리로 틀어줘", "헤이 음악도 낮은 볼륨으로 틀어줘",
            "헤이 음악도 아주 조용하게 틀어줘", "헤이 음악도 좀 신나게 틀어줘", "헤이 음악도 다시 틀어줘", "헤이 음악도 들으면서 하자",
            "헤이 음악도 노래도 다 별로야", "헤이 음악도 밤편지 틀었어", "헤이 음악도 밤편지 틀어 줄래?", "헤이 음악도 밤편지 틀지 마",
            "헤이 음악도 꺼줘", "헤이 음악도 멈춰", "헤이 음악도 볼륨 50", "헤이 음악도 넘겨줘", "헤이 음악도 지금 노래 뭐야",
            "헤이 음악도", "음악도 밤편지 틀어줘", "그 음악도 밤편지 틀어줘", "헤이 클짱 음악도 밤편지 틀어줘", "헤이 이 음악도 밤편지 틀어줘",
            "에이 음악도 별로다 다른 노래 틀어줘", "에이 음악도 밤편지 틀어줘", "헤이 음악은 밤편지 틀어줘", "헤이 음악을 밤편지 틀어줘",
            "헤이 음악이 밤편지 틀어줘", "헤이 음악만 밤편지 틀어줘", "헤이 음악에 밤편지 넣어줘", "헤이 음악좀 밤편지 틀어줘",
            "헤이 음악 도 밤편지 틀어줘", "헤이 음악소리 밤편지 틀어줘", "헤이 음악도시 밤편지 틀어줘",
            "헤이 노래도 밤편지 틀어줘", "테이 음악도 밤편지 틀어줘",
        ];
        // 붙여 쓴 "음악보+다"로 예전 규칙이 받는 말 — 새 규칙이 늘린 것이 아님을 남겨 둔다.
        assert!(decide("헤이 음악보다 영화 틀어줘", &d()).note.unwrap().contains("비슷한 호출어 '음악보'"));
        let wrong: Vec<_> = plain.iter().filter(|t| decide(t, &d()).intent.is_some()).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        println!("깨진 호출어 15가지: 예전 {}, 지금 15 / 평범한 말 {}개 중 잘못 받음 {}", 15 - added, plain.len(), wrong.len());
    }

    /// 2026-12-28 운영에서 놓친 말 — 「헤이」와 호출어가 함께 깨지고 곡 이름에 「안 돼」가 들었다.
    #[test]
    fn broken_wake_words_with_a_request_are_taken() {
        for (t, q) in [
            ("에이 마참보 신창섭 이해가 안 돼 들어줘", "신창섭 이해가 안 돼"),
            ("음악본 신청섭외 이해가 안 돼. 틀어줘.", "신청섭외 이해가 안 돼"),
            ("A 음악부 신청 수업에 이해가 안 돼. 들어줘.", "신청 수업에 이해가 안 돼"),
            ("베이 음악본 신창섭에 이해가 안 돼 틀어줘", "신창섭에 이해가 안 돼"),
            ("해 음악부 신창섭에 이해가 안돼 바로 들어줘", "신창섭에 이해가 안돼"),
            ("A 음악볶 밤편지 담아줘", "밤편지"),
            ("해, 음악봇 밤편지 틀어줘", "밤편지"),
            ("헤이 음악부 밤편지 틀어줘", "밤편지"),
            ("헤이 마참봇 밤편지 틀어줘", "밤편지"),
            ("에이 음악본 밤편지 틀어줘", "밤편지"),
        ] {
            let got = decide(t, &d());
            assert_eq!(got.intent, Some(Intent::Play(q.into())), "{t}: {got:?}");
            assert!(got.span.is_some(), "{t}");
        }
        // 호출어를 바꾼 서버에서는 기본 호출어도 봇 이름도 안 걸린다
        let w = vec!["뮤직봇".to_string()];
        assert_eq!(decide("에이 마참보 밤편지 틀어줘", &w).intent, None);
        assert_eq!(decide("해 뮤직부 밤편지 틀어줘", &w).intent, Some(Intent::Play("밤편지".into())));
    }

    /// 친구들끼리 하는 말에는 끼어들지 않는다 — 담지도, 판단 모델에 보내지도 않는다.
    #[test]
    fn friends_talking_are_left_alone() {
        for t in [
            "음악도 고치고 있었어요", "배드애플은 음악계의 기본값 같은 거지", "에이 그건 아니지", "에이 음악부는 재미없어",
            "해 음악부 활동 재밌었어", "음악부 신입 뽑는대", "A 음악부 누구야", "공부해 음악부 밤편지 틀어줘", "마참내 음악 틀어줘",
            "해 지기 전에 음악 틀어줘", "베이 음악 좋더라", "해 음악 좀 틀어줘", "해 음악부 멈춰", "A 음악봇 넘겨줘", "베이 음악봇 볼륨 50",
            "해 음악부 노래 틀어줘", "마참보 뭐야", "에이 마참보 좋더라", "헤이 마참보 멈춰", "이해가 안 돼 틀어줘", "에이 안 돼 틀어줘",
            "Apple 음악 틀어줘", "내가 어제 음악부 노래 틀어줬잖아", "헤이 마참보 틀지 마",
        ] {
            let got = decide(t, &d());
            assert_eq!((got.intent.clone(), got.ask.clone()), (None, None), "{t}: {got:?}");
        }
        // 애매한 말 — 스스로 담지 않고 판단 모델에 묻는다. 부른 자리 앞의 대화는 넘기지 않는다.
        for (t, heard) in [
            ("에이 음악부 밤편지 틀어줘", "에이 음악부 밤편지 틀어줘"),
            ("에이 음악도 밤편지 틀어줘", "에이 음악도 밤편지 틀어줘"),
            ("해 음악도 밤편지 틀어줘", "해 음악도 밤편지 틀어줘"),
            ("음악부 밤편지 틀어줘", "음악부 밤편지 틀어줘"),
            ("마참보 밤편지 틀어줘", "마참보 밤편지 틀어줘"),
            ("팀장이 짜증나 에이, 음악부 밤편지 틀어줘", "에이, 음악부 밤편지 틀어줘"),
        ] {
            let got = decide(t, &d());
            assert_eq!(got.intent, None, "{t}: {got:?}");
            assert_eq!(got.ask.map(|a| (a.heard, a.query)), Some((heard.into(), "밤편지".into())), "{t}");
        }
    }

    /// 곡 이름 속 부정 말은 곡 이름이다. 하지 말라는 말은 그대로 막는다. 멘션도 같은 판정이다.
    #[test]
    fn negation_inside_a_title_is_a_title() {
        for (rest, q) in [
            ("이해가 안 돼 틀어줘", "이해가 안 돼"),
            ("신창섭 이해가 안 돼. 들어줘.", "신창섭 이해가 안 돼"),
            ("울지 마 틀어줘", "울지 마"),
            ("떠나지마 틀어줘", "떠나지마"),
            ("GOT7 하지하지마 틀어줘", "GOT7 하지하지마"),
            ("안 아픈 척 담아줘", "안 아픈 척"),
            ("가지 말아 틀어줘", "가지 말아"),
            ("만지지 마 틀어줘", "만지지 마"),
        ] {
            assert_eq!(parse_play(rest), Intent::Play(q.into()), "{rest}");
            assert_eq!(decide_typed(rest), Typed::Command(Intent::Play(q.into())), "{rest}");
        }
        for rest in [
            "틀지 마", "밤편지 틀지 마", "밤편지 틀지마 줘", "밤편지 안 틀어줘", "밤편지 못 틀어줘", "안 틀어줘", "하지 마 틀어줘", "하지마",
            "밤편지 틀지 마 좋은날 틀어줘", "밤편지 말고 좋은날 틀어줘", "그거 재생하지 마 이거 틀어줘", "밤편지 틀지 말아 줘", "안 넘겨도 돼",
            "밤편지 안틀어줘", "밤편지 못틀어줘", "안틀어줘", "이해가 안 돼", "넘기지 마", "끄지 마 틀어줘", "밤편지 틀면 안 돼",
        ] {
            assert_eq!(parse_play(rest), Intent::NotCommand, "{rest}");
            assert_eq!(decide_typed(rest), Typed::Command(Intent::NotCommand), "{rest}");
        }
    }

    #[test]
    fn wake_check() {
        assert_eq!(
            check_wake(&["음악 봇".into(), "음악봇".into(), " 뮤직  봇 ".into()]).unwrap(),
            vec!["음악 봇", "뮤직 봇"]
        );
        assert!(check_wake(&["봇".into()]).is_err());
        assert!(check_wake(&["헤이 음악봇".into()]).is_err());
        assert!(check_wake(&["음악봇!".into()]).is_err());
        assert!(check_wake(&["가나다라마바사아자차카".into()]).is_err());
        assert!(check_wake(&(0..6).map(|i| format!("음악봇{i}")).collect::<Vec<_>>()).is_err());
        assert!(check_wake(&[]).unwrap().is_empty());
    }

    // ── 음악봇 쪽에서 더한 시험 ──

    #[test]
    fn effective_wake_falls_back_to_default() {
        assert_eq!(effective_wake(&[]), vec![DEFAULT_WAKE.to_string()]);
        assert_eq!(
            effective_wake(&["뮤직봇".into()]),
            vec!["뮤직봇".to_string()]
        );
    }
}
