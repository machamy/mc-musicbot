//! 호출어·의도 판정 — 「헤이 음악봇 ○○ 틀어줘」.
//!
//! **원본: discord-voice-assistant `bot/src/music.rs`** (커밋 [`UPSTREAM_COMMIT`]). 두 봇이 같은 말을 같게
//! 알아들어야 하므로 판정 함수와 시험은 **원본 그대로** 옮겼다(바뀐 곳: `convo::name_key` 를 이 파일로,
//! 시험 전용이던 `parse_play` 를 공개). 판정을 바꿀 때는 원본을 먼저 고치고 이 파일을 통째로 다시 옮긴다.
//! 음성 비서에만 있는 부분(1차 권한·서명·대답 문구, 판단 모델 프롬프트 `judge_prompt`, 곡명 다시 받아쓰기
//! `pick_title`)은 옮기지 않았다 — 음악봇에는 판단 모델이 없어 [`Decision::ask`] 후보는 기록만 하고 담지 않는다.
//!
//! 순수 함수만 있다(디스코드·HTTP·두뇌 없음).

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
const MAX_QUERY_CHARS: usize = 200;

/// 받아쓰기가 "헤이"를 적는 모양 — convo.rs HEY에 large-v3-turbo가 적는 꼴(헤의·해의·해외·헤일·하이·케이·K)을 더했다
const HEY: &str = r"헤이|해이|에이|헤의|해의|해외|헤일|하이|케이|(?i:hey|hi|k)";
/// Cohere Transcribe가 짧은 말에서 적는 꼴(2026-12-24 합성 음성) — 카드 결제·가수 이름으로도 쓰는 말이라 **정확한 호출어** 앞에서만 받는다
/// ("테이 음악 복고풍 틀어줘"를 비슷한 호출어로 보지 않게)
const HEY_EXACT: &str = "페이|테이";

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
    pub query: String,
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
fn title_span(text: &str, q: &str) -> Option<(usize, usize)> {
    let pos = text.rfind(q)?;
    Some((
        alnum_count(&text[..pos]),
        alnum_count(&text[pos + q.len()..]),
    ))
}

/// 헤이 뒤 낱말이 호출어와 조금 비슷한가(앞 두 글자 중 하나가 같은 소리) — 판단 모델 후보.
/// (들린 낱말, 그 뒤 말)
fn near_wake(text: &str, words: &[String]) -> Option<(String, String)> {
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
            return Some((word.clone(), tail[word.len()..].trim().to_string()));
        }
    }
    None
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
        });
    if let Some((via, rest, play_only)) = found {
        let (intent, why) = parse_play_why(&rest);
        let take = match &intent {
            Intent::NotCommand => false,
            Intent::Play(_) => true,
            _ => !play_only,
        };
        let what = match &intent {
            Intent::Play(q) => format!("곡 담기 '{}'", q.chars().take(30).collect::<String>()),
            Intent::AskTitle => "곡명 없음(되묻기)".into(),
            Intent::Stop => "멈춤 말(안내)".into(),
            Intent::Skip => "넘기기".into(),
            Intent::NotCommand => format!("명령 아님({why})"),
        };
        let note = if !take && play_only {
            format!("{via} → {what} — 헤이 없거나 붙여 쓴 꼴은 곡 담기만 받음")
        } else {
            format!("{via} → {what}")
        };
        let span = match (&intent, take) {
            (Intent::Play(q), true) => title_span(text, q),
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
    if let Some((word, rest)) = near_wake(text, words)
        && let (Intent::Play(q), _) = parse_play_why(&rest)
    {
        let note = format!(
            "헤이+'{word}' — 호출어와 조금 비슷, 곡 담기 꼴 '{}' → 판단 모델에 물음",
            q.chars().take(30).collect::<String>()
        );
        let span = title_span(text, &q);
        return Decision {
            intent: None,
            note: Some(note),
            span,
            ask: Some(JudgeAsk { word, query: q }),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// 곡 담기 — 검색어
    Play(String),
    /// 부르기만 했거나 명령 동사는 있는데 곡명이 없다("헤이 음악봇", "헤이 음악봇 노래 틀어줘") — 짧게 되묻는다
    AskTitle,
    /// "그만 틀어"·"꺼 줘" — 멈추기는 여기서 못 한다(음악봇 명령으로)
    Stop,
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
/// 멈추기로 보는 말 — 낱말이 이것으로 시작하면("그만", "꺼 줘", "끄고", "멈춰") 곡 요청이 아니다
const STOP_WORDS: [&str; 10] = [
    "그만", "멈춰", "멈추", "정지", "중지", "스톱", "꺼", "끄고", "끄기", "끄자",
];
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

/// 음악봇 호출어 뒤 말 → 의도. 순수 함수(LLM을 거치지 않는다).
/// 정지·부정 표현이 있으면 곡 요청이 아니고, 물음(물음표·의문 어미)은 명령이 아니다. 운영 흐름은 [`decide`]를 쓴다
#[cfg(test)]
pub fn parse_play(rest: &str) -> Intent {
    parse_play_why(rest).0
}

/// [`parse_play`] + 판정 이유(진단 표시용)
fn parse_play_why(rest: &str) -> (Intent, &'static str) {
    let rest = rest.trim();
    if rest.is_empty() {
        return (Intent::AskTitle, "부르기만 함");
    }
    let words: Vec<String> = rest
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words
        .iter()
        .any(|w| STOP_WORDS.iter().any(|s| w.starts_with(s)))
    {
        return (Intent::Stop, "정지 말");
    }
    if words
        .iter()
        .any(|w| NEGATIONS.contains(&w.as_str()) || w.ends_with("지마") || w.ends_with("지말아"))
    {
        return (Intent::NotCommand, "부정 말");
    }
    // 물음은 명령이 아니다("내 목소리 들려?", "밤편지 틀어 줄래?")
    if rest
        .trim_end_matches(['.', '!', '~', '…', ' '])
        .ends_with(['?', '？'])
    {
        return (Intent::NotCommand, "물음");
    }
    if is_skip(rest, &words) {
        return (Intent::Skip, "넘기기 말");
    }
    let Some(c) = verb_regex().captures(rest) else {
        return (Intent::NotCommand, "끝에 명령 동사 없음");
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
    let qk: String = q.chars().filter(|c| c.is_alphanumeric()).collect();
    if qk.is_empty() || GENERIC.contains(&qk.as_str()) {
        return (Intent::AskTitle, "곡명 없음");
    }
    let q: String = q.chars().take(MAX_QUERY_CHARS).collect();
    (Intent::Play(q), "곡 담기")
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

    fn d() -> Vec<String> {
        vec![DEFAULT_WAKE.into()]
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
            ("다음 곡 뭐야?", Intent::NotCommand),
            ("그만 넘겨", Intent::Stop),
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
                query: "밤편지".into()
            })
        );
        // 곡명 자리(앞·뒤 글자 수) — 사이드카 곡명 다시 받아쓰기에 쓴다
        assert_eq!(
            decide("헤이 음악볶, 복구노코토 들어줘.", &d()).span,
            Some((5, 3))
        );
        assert_eq!(decide("헤이 음악봇 밤편지 틀어줘", &d()).span, Some((5, 3)));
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
