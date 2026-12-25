//! 소리 비교 — 받아쓴 말(대개 한글)과 곡 제목(한글·가나·한자·로마자)이 **비슷하게 들리는가**.
//!
//! 받아쓰기는 모르는 외국어 곡명을 비슷한 소리의 한국어 낱말로 적는다. 「보쿠노코토」(僕のこと)는
//! 「복구 놓고 또」·「벽쿠노코 또」가 된다. 글자로는 하나도 안 맞지만 소리로는 거의 같다. 그래서 양쪽을
//! 같은 소리 기호로 바꾸고, 헷갈리기 쉬운 소리일수록 싸게 매긴 편집 거리로 견준다.
//!
//! - 예사소리·된소리·거센소리·유성음은 한 기호로 본다(ㄱ=ㄲ=ㅋ=g=k).
//! - 한자는 읽기가 여럿이라([`READINGS`]) 가장 잘 맞는 읽기로 견준다.
//! - 곡 이름을 따로 외우지 않는다. 어느 곡이든 같은 규칙이다.

use crate::models::TrackRef;
use std::collections::HashMap;
use std::sync::LazyLock;

/// 이 안이면 「같은 곡을 말했다」고 본다(한 소리당 평균 비용).
pub const SAME: f64 = 0.15;
/// 이 안이면 「그 곡일 수 있다」 — 모델에게 주는 힌트와, 다른 근거가 있을 때의 확인에만 쓴다.
pub const NEAR: f64 = 0.27;
/// 짧은 말은 우연히 맞기 쉬워 더 엄하게 본다(이 소리 수보다 짧으면).
const SHORT: usize = 8;
const SHORT_SAME: f64 = 0.08;
/// 이보다 짧은 말은 견주지 않는다.
const MIN_SOUNDS: usize = 5;
/// 다른 곡이 이만큼 안에 붙어 있으면 어느 쪽인지 모르는 것으로 본다.
const MARGIN: f64 = 0.04;
/// 두 제목 표기가 이 안이면 같은 제목으로 본다.
const SAME_TITLE: f64 = 0.1;
/// 기록을 나눠 견줄 실 수.
const THREADS: usize = 4;
/// 견줄 소리 수 상한(긴 문장이 계산을 늘리지 않게).
const MAX_SOUNDS: usize = 60;

static READINGS: LazyLock<HashMap<char, Vec<&'static str>>> = LazyLock::new(|| {
    include_str!("kanji_readings.txt")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let (kanji, readings) = line.split_once('\t')?;
            Some((kanji.chars().next()?, readings.split(' ').collect()))
        })
        .collect()
});

/// 제목 한 토막 — 읽는 법이 여럿일 수 있는 칸의 줄.
type Lattice = Vec<Vec<Vec<char>>>;

fn is_vowel(sound: char) -> bool {
    matches!(sound, 'a' | 'v' | 'o' | 'u' | '_' | 'i' | 'e')
}

/// 두 소리를 바꿔 들을 비용. 0 = 같은 소리.
fn swap(left: char, right: char) -> f64 {
    if left == right {
        return 0.0;
    }
    let pair = |a: char, b: char| (left == a && right == b) || (left == b && right == a);
    match (is_vowel(left), is_vowel(right)) {
        (true, true) => {
            if pair('o', 'u') || pair('u', '_') || pair('v', 'o') || pair('v', '_') {
                0.3
            } else if pair('a', 'v') || pair('e', 'i') || pair('a', 'e') || pair('_', 'i') || pair('v', 'e') {
                0.45
            } else if pair('o', '_') {
                0.45
            } else {
                0.8
            }
        }
        (false, false) => {
            if pair('m', 'n') || pair('n', 'g') || pair('m', 'g') {
                0.35
            } else if pair('s', 'j') || pair('t', 'j') || pair('t', 's') || pair('t', 'r') || pair('n', 'r') || pair('n', 't') {
                0.5
            } else if pair('k', 'h') || pair('p', 'h') || pair('p', 'm') || pair('k', 'g') || pair('k', 't') || pair('k', 'p') || pair('p', 't') {
                0.6
            } else {
                1.0
            }
        }
        _ => {
            if pair('y', 'i') || pair('w', 'u') || pair('w', 'o') {
                0.3
            } else {
                1.4
            }
        }
    }
}

/// 소리 하나가 빠지거나 끼어들 비용.
fn gap(sound: char) -> f64 {
    match sound {
        '_' | 'y' | 'w' => 0.25,
        'h' => 0.35,
        'g' | 'n' | 'r' | 'i' | 'u' => 0.5,
        c if is_vowel(c) => 0.75,
        _ => 0.6,
    }
}

// ───────────────────────── 글자 → 소리 ─────────────────────────

const ONSET: [&str; 19] = [
    "k", "k", "n", "t", "t", "r", "m", "p", "p", "s", "s", "", "j", "j", "j", "k", "t", "p", "h",
];
const NUCLEUS: [&str; 21] = [
    "a", "e", "ya", "ye", "v", "e", "yv", "ye", "o", "wa", "we", "we", "yo", "u", "wv", "we", "wi", "yu", "_", "_i", "i",
];
/// 받침(뒤에 모음이 와서 넘어갈 때).
const CODA_LINKED: [&str; 28] = [
    "", "k", "k", "ks", "n", "nj", "n", "t", "r", "rk", "rm", "rp", "rs", "rt", "rp", "r", "m", "p", "ps", "s", "s",
    "g", "j", "j", "k", "t", "p", "",
];
/// 받침(자음 앞·말끝).
const CODA_CLOSED: [&str; 28] = [
    "", "k", "k", "k", "n", "n", "n", "t", "r", "k", "m", "r", "r", "r", "p", "r", "m", "p", "p", "t", "t", "g", "t",
    "t", "k", "t", "p", "",
];

fn hangul(syllables: &[char]) -> Vec<char> {
    let mut out = String::new();
    for (index, syllable) in syllables.iter().enumerate() {
        let code = *syllable as usize - 0xAC00;
        let (onset, nucleus, coda) = (code / 588, code % 588 / 28, code % 28);
        out.push_str(ONSET[onset]);
        out.push_str(NUCLEUS[nucleus]);
        let linked = syllables
            .get(index + 1)
            .is_some_and(|next| (*next as usize - 0xAC00) / 588 == 11);
        out.push_str(if linked { CODA_LINKED[coda] } else { CODA_CLOSED[coda] });
    }
    out.chars().collect()
}

fn to_hiragana(c: char) -> char {
    match c {
        'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

fn is_kana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヶ' | 'ー')
}

fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ')
}

fn kana_sound(c: char) -> &'static str {
    match c {
        'あ' | 'ぁ' => "a",
        'い' | 'ぃ' => "i",
        'う' | 'ぅ' => "u",
        'え' | 'ぇ' => "e",
        'お' | 'ぉ' | 'を' => "o",
        'か' | 'が' => "ka",
        'き' | 'ぎ' => "ki",
        'く' | 'ぐ' => "ku",
        'け' | 'げ' => "ke",
        'こ' | 'ご' => "ko",
        'さ' | 'ざ' => "sa",
        'し' => "si",
        'じ' | 'ち' | 'ぢ' => "ji",
        'す' => "s_",
        'ず' | 'つ' | 'づ' => "j_",
        'せ' | 'ぜ' => "se",
        'そ' | 'ぞ' => "so",
        'た' | 'だ' => "ta",
        'て' | 'で' => "te",
        'と' | 'ど' => "to",
        'な' => "na",
        'に' => "ni",
        'ぬ' => "nu",
        'ね' => "ne",
        'の' => "no",
        'は' => "ha",
        'ば' | 'ぱ' => "pa",
        'ひ' => "hi",
        'び' | 'ぴ' => "pi",
        'ふ' => "hu",
        'ぶ' | 'ぷ' | 'ゔ' => "pu",
        'へ' => "he",
        'べ' | 'ぺ' => "pe",
        'ほ' => "ho",
        'ぼ' | 'ぽ' => "po",
        'ま' => "ma",
        'み' => "mi",
        'む' => "mu",
        'め' => "me",
        'も' => "mo",
        'や' | 'ゃ' => "ya",
        'ゆ' | 'ゅ' => "yu",
        'よ' | 'ょ' => "yo",
        'ら' => "ra",
        'り' => "ri",
        'る' => "ru",
        'れ' => "re",
        'ろ' => "ro",
        'わ' | 'ゎ' => "wa",
        'ん' => "n",
        // っ·ー 는 앞뒤 소리에 붙는다(길이는 견주지 않는다).
        _ => "",
    }
}

fn kana(text: &[char]) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    for (index, raw) in text.iter().enumerate() {
        let c = to_hiragana(*raw);
        let last = out.last().copied();
        // 긴소리: おう·こう 의 う, えい 의 い, 같은 모음 겹침.
        if index > 0 && ((c == 'う' && matches!(last, Some('o' | 'u'))) || (c == 'い' && last == Some('e'))) {
            continue;
        }
        // 작은 글자(きゃ·ファ)는 앞 모음을 밀어낸다.
        if matches!(c, 'ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ') && last.is_some_and(is_vowel) {
            out.pop();
        }
        out.extend(kana_sound(c).chars());
    }
    out
}

/// 로마자 낱말 — 영어·로마자 표기를 함께 받는 거친 규칙. 끝의 소리 없는 e 는 두 가지로 읽는다.
fn latin(word: &[char]) -> Vec<Vec<char>> {
    let w: Vec<char> = word.iter().map(|c| c.to_ascii_lowercase()).collect();
    let at = |index: usize| w.get(index).copied().unwrap_or(' ');
    let mut out = String::new();
    let mut i = 0;
    while i < w.len() {
        let (c, next) = (w[i], at(i + 1));
        let (sound, used) = match (c, next) {
            ('s', 'h') | ('t', 'h') => ("s", 2),
            ('c', 'h') | ('t', 's') => ("j", 2),
            ('p', 'h') => ("p", 2),
            ('c', 'k') => ("k", 2),
            ('w', 'h') => ("w", 2),
            ('g', 'h') if i > 0 => ("", 2),
            ('q', 'u') => ("kw", 2),
            ('n', 'g') if !matches!(at(i + 2), 'a' | 'e' | 'i' | 'o' | 'u') => ("g", 2),
            ('o', 'o') => ("u", 2),
            ('e', 'e') | ('e', 'a') => ("i", 2),
            ('o', 'u') => ("o", 2),
            ('c', 'e' | 'i' | 'y') => ("s", 1),
            ('a', _) => ("a", 1),
            ('e', _) => ("e", 1),
            ('i', _) => ("i", 1),
            ('o', _) => ("o", 1),
            ('u', _) => ("u", 1),
            ('y', 'a' | 'e' | 'i' | 'o' | 'u') => ("y", 1),
            ('y', _) => ("i", 1),
            ('b' | 'p' | 'v' | 'f', _) => ("p", 1),
            ('c' | 'k' | 'g' | 'q', _) => ("k", 1),
            ('d' | 't', _) => ("t", 1),
            ('h', _) => ("h", 1),
            ('j' | 'z', _) => ("j", 1),
            ('l' | 'r', _) => ("r", 1),
            ('m', _) => ("m", 1),
            ('n', _) => ("n", 1),
            ('s', _) => ("s", 1),
            ('w', _) => ("w", 1),
            ('x', _) => ("ks", 1),
            _ => ("", 1),
        };
        out.push_str(sound);
        i += used;
    }
    let full: Vec<char> = out.chars().collect();
    if w.len() > 3 && w.last() == Some(&'e') && full.last() == Some(&'e') {
        let silent = full[..full.len() - 1].to_vec();
        return vec![full, silent];
    }
    vec![full]
}

/// 한자 하나의 읽기들. 뒤에 히라가나(오쿠리가나)가 오면 훈독의 활용 꼬리를 뗀 꼴도 넣는다.
fn kanji(c: char, followed_by_hiragana: bool) -> Option<Vec<Vec<char>>> {
    let mut out: Vec<Vec<char>> = Vec::new();
    for reading in READINGS.get(&c)? {
        let letters: Vec<char> = reading.chars().collect();
        let native = letters.first().copied().is_some_and(is_hiragana);
        let cuts = if native && followed_by_hiragana { letters.len().min(3) } else { 1 };
        for cut in 0..cuts {
            let sounds = kana(&letters[..letters.len() - cut]);
            if !sounds.is_empty() && !out.contains(&sounds) {
                out.push(sounds);
            }
        }
    }
    Some(out)
}

/// 글 → 읽기 칸. 읽는 법을 모르는 글자(사전에 없는 한자 등)가 있으면 `None` — 어림으로 맞추지 않는다.
fn lattice(text: &str) -> Option<Lattice> {
    let chars: Vec<char> = text.chars().filter(|c| c.is_alphanumeric() || *c == 'ー' || c.is_whitespace()).collect();
    let mut out: Lattice = Vec::new();
    let mut i = 0;
    let run = |from: usize, same: &dyn Fn(char) -> bool| {
        let mut to = from;
        while to < chars.len() && same(chars[to]) {
            to += 1;
        }
        to
    };
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() || c.is_numeric() {
            i += 1;
        } else if matches!(c, '가'..='힣') {
            // 띄어쓰기는 받아쓰기가 마음대로 넣는다 — 한글끼리는 붙여 읽는다.
            let to = run(i, &|c| matches!(c, '가'..='힣') || c.is_whitespace());
            let syllables: Vec<char> = chars[i..to].iter().copied().filter(|c| !c.is_whitespace()).collect();
            out.push(vec![hangul(&syllables)]);
            i = to;
        } else if is_kana(c) {
            let to = run(i, &is_kana);
            // 조사 は·へ 는 わ·え 로 읽는다.
            if to - i == 1 && c == 'は' {
                out.push(vec![vec!['h', 'a'], vec!['w', 'a']]);
            } else {
                out.push(vec![kana(&chars[i..to])]);
            }
            i = to;
        } else if c.is_ascii_alphabetic() {
            let to = run(i, &|c| c.is_ascii_alphabetic());
            out.push(latin(&chars[i..to]));
            i = to;
        } else {
            let after = chars.get(i + 1).copied().is_some_and(is_hiragana);
            out.push(kanji(c, after)?);
            i += 1;
        }
    }
    Some(out)
}

/// 들은 말의 소리. 한자가 섞였거나 너무 짧으면 `None`.
fn heard_sounds(text: &str) -> Option<Vec<char>> {
    sounds_of(text).filter(|sounds| sounds.len() >= MIN_SOUNDS)
}

fn sounds_of(text: &str) -> Option<Vec<char>> {
    if text.chars().any(|c| READINGS.contains_key(&c)) {
        return None;
    }
    let mut out: Vec<char> = Vec::new();
    for cell in lattice(text)? {
        out.extend(&cell[0]);
    }
    // 「놓고또」의 겹친 ㄷㄸ, 「복쿠」의 ㄱㅋ 처럼 같은 소리가 이어지면 하나로 듣는다.
    out.dedup();
    out.truncate(MAX_SOUNDS);
    Some(out)
}

/// 들은 소리와 제목의 거리 — 한 소리당 평균 비용(0 = 똑같이 들림). 긴 쪽 길이로 나눈다.
fn lattice_distance(heard: &[char], title: &Lattice) -> f64 {
    let (cost, sounds) = lattice_cost(heard, title);
    if sounds < MIN_SOUNDS {
        return f64::MAX;
    }
    cost / heard.len().max(sounds) as f64
}

/// (전체 비용, 그 길로 읽은 제목 소리 수).
fn lattice_cost(heard: &[char], title: &Lattice) -> (f64, usize) {
    // 각 칸은 (비용, 그 길로 온 제목 소리 수). 읽기마다 이어 보고 싼 쪽을 남긴다.
    let mut row: Vec<(f64, usize)> = Vec::with_capacity(heard.len() + 1);
    row.push((0.0, 0));
    for sound in heard {
        let (cost, _) = *row.last().unwrap();
        row.push((cost + gap(*sound), 0));
    }
    let cheaper = |a: (f64, usize), b: (f64, usize)| if b.0 < a.0 { b } else { a };
    for cell in title {
        let mut best: Option<Vec<(f64, usize)>> = None;
        for reading in cell {
            let mut current = row.clone();
            for sound in reading {
                let mut next = Vec::with_capacity(current.len());
                next.push((current[0].0 + gap(*sound), current[0].1 + 1));
                for (i, h) in heard.iter().enumerate() {
                    let swapped = (current[i].0 + swap(*h, *sound), current[i].1 + 1);
                    let missed = (current[i + 1].0 + gap(*sound), current[i + 1].1 + 1);
                    let extra = (next[i].0 + gap(*h), next[i].1);
                    next.push(cheaper(cheaper(swapped, missed), extra));
                }
                current = next;
            }
            best = Some(match best {
                None => current,
                Some(best) => best.into_iter().zip(current).map(|(a, b)| cheaper(a, b)).collect(),
            });
        }
        if let Some(best) = best {
            row = best;
        }
    }
    *row.last().unwrap()
}

/// 두 글이 얼마나 비슷하게 들리나. 견줄 수 없으면 `None`.
pub fn distance(heard: &str, title: &str) -> Option<f64> {
    let sounds = heard_sounds(heard)?;
    let distance = lattice_distance(&sounds, &lattice(title)?);
    distance.is_finite().then_some(distance).filter(|d| *d < f64::MAX)
}

// ───────────────────────── 곡 제목 ─────────────────────────

fn key(text: &str) -> String {
    super::normalize(text)
}

/// 제목에서 곡 이름이 아닌 토막.
fn is_noise(part: &str) -> bool {
    const WORDS: &[&str] = &[
        "official", "musicvideo", "lyric", "가사", "발음", "해석", "번역", "자막", "뮤직비디오", "公式", "歌詞",
        "audio", "performancevideo", "visualizer", "teaser",
    ];
    let part = key(part);
    part.is_empty() || matches!(part.as_str(), "mv" | "pv" | "hd" | "4k" | "topic" | "cover" | "커버") || WORDS.iter().any(|word| part.contains(word))
}

/// 제목을 토막낸다 — 「가수 - 곡명 (다른 표기) [가사]」.
pub fn title_parts(title: &str) -> Vec<String> {
    // 해시태그(「#일본노래」)는 곡 이름이 아니다.
    let mut text = title
        .split_whitespace()
        .map(|word| word.split('#').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ");
    for dash in [
        " - ", " – ", " — ", " ー ", " _ ", "feat.", "Feat.", "ft.", "FEAT.", "covered by", "Covered by", "COVERED BY",
        "cover by", "Cover by", "歌ってみた", "불러보았다", "불러봤다",
    ] {
        text = text.replace(dash, "|");
    }
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| {
        matches!(
            c,
            '|' | '｜' | 'ㅣ' | '│' | '/' | '／' | '(' | ')' | '（' | '）' | '[' | ']' | '【' | '】' | '「' | '」' | '『' | '』'
                | '《' | '》' | '<' | '>' | '"' | '“' | '”' | '\'' | '‘' | '’' | ':' | '：' | '~' | '～' | ','
        )
    }) {
        let part = part.trim();
        if !is_noise(part) && !out.iter().any(|seen| key(seen) == key(part)) {
            out.push(part.to_string());
        }
    }
    out.truncate(6);
    out
}

/// 한 곡에서 견줄 가수 이름 꼴 수.
const MAX_NAMES: usize = 12;
/// 가수 이름으로 볼 가장 짧은 소리 수.
const MIN_NAME_SOUNDS: usize = 3;

/// 채널 이름에서 가수 이름이 아닌 꼬리를 뗀다.
fn channel_name(channel: &str) -> String {
    channel.trim_end_matches(" - Topic").trim().to_string()
}

/// 이름을 부르는 꼴 — 통째, 그리고 낱말이 2~4개면 낱말 하나씩.
pub fn name_forms(name: &str) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "official", "channel", "ch", "topic", "music", "records", "entertainment", "labels", "tv", "cover", "covered",
        "by", "the", "feat", "ft", "공식", "채널", "커버", "뮤직", "公式", "チャンネル", "歌ってみた", "youtube",
    ];
    let whole = name.trim();
    let mut out: Vec<String> = Vec::new();
    if !whole.is_empty() {
        out.push(whole.to_string());
    }
    let words: Vec<&str> = whole
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty() && !GENERIC.contains(&word.to_lowercase().as_str()))
        .collect();
    if (1..=4).contains(&words.len()) {
        for word in words {
            if word != whole && word.chars().count() >= 2 {
                out.push(word.to_string());
            }
        }
    }
    out
}

/// 두 이름이 얼마나 비슷하게 들리나 — 이름은 짧아서 [`distance`] 의 길이 하한을 쓰지 않는다. 글자가 같으면 0.
fn name_distance(heard: &str, name: &str) -> Option<f64> {
    let heard_key = key(heard);
    if heard_key.chars().count() >= 2 && heard_key == key(name) {
        return Some(0.0);
    }
    let sounds = sounds_of(heard)?;
    let (cost, read) = lattice_cost(&sounds, &lattice(name)?);
    (sounds.len() >= MIN_NAME_SOUNDS && read >= MIN_NAME_SOUNDS)
        .then(|| cost / sounds.len().max(read) as f64)
}

/// 가수로 들렸을 수 있는 말 토막 — 맨 앞·맨 뒤 한두 낱말(「리제 멜트」·「멜트 리제」). 붙여 썼으면 앞 2~4글자.
fn singer_spots(heard: &str) -> Vec<String> {
    let words: Vec<&str> = heard.split_whitespace().collect();
    let mut out = Vec::new();
    if words.len() >= 2 {
        for take in 1..=2.min(words.len() - 1) {
            out.push(words[..take].join(" "));
            out.push(words[words.len() - take..].join(" "));
        }
    } else if let Some(word) = words.first() {
        let chars: Vec<char> = word.chars().collect();
        for take in 2..=4 {
            if chars.len() >= take + 2 {
                out.push(chars[..take].iter().collect());
            }
        }
    }
    out
}

/// 제목에서 가수 이름이 놓이는 자리 — 「가수 - 곡명」의 앞, 「곡명 / 가수」·「곡명ㅣ가수 【Cover】」의 뒤.
fn title_names(title: &str) -> Vec<String> {
    let mut sides: Vec<&str> = Vec::new();
    if let Some(at) = [" - ", " – ", " — ", " _ "].iter().filter_map(|dash| title.find(dash)).min() {
        sides.push(&title[..at]);
    }
    for bar in ['/', '／', '|', '｜', 'ㅣ', '│'] {
        if let Some((_, after)) = title.rsplit_once(bar) {
            sides.push(after);
        }
    }
    for by in ["covered by", "Covered by", "COVERED BY", "cover by", "Cover by"] {
        if let Some((_, after)) = title.split_once(by) {
            sides.push(after);
        }
    }
    sides
        .into_iter()
        .flat_map(title_parts)
        .flat_map(|part| part.split(" x ").map(|name| name.trim().to_string()).collect::<Vec<_>>())
        .collect()
}

/// 서버 기록의 채널·가수 이름 중 들은 말의 앞·뒤 토막과 비슷하게 들리는 것(가까운 순, 최대 `limit`개).
/// **힌트일 뿐이다** — 이름은 짧아 우연히 닮기 쉬우니 이것만으로 곡을 고르지 않는다.
pub fn singers(heard: &[&str], history: &[TrackRef], limit: usize) -> Vec<String> {
    let spots: Vec<String> = heard.iter().flat_map(|text| singer_spots(text)).collect();
    if spots.is_empty() {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut names: Vec<String> = Vec::new();
    for track in history {
        for name in std::iter::once(channel_name(track.artist.as_deref().unwrap_or(""))).chain(title_names(track.display_title())) {
            // 긴 토막은 이름이 아니라 곡 설명이다.
            if name.split_whitespace().count() <= 4 && seen.insert(key(&name)) {
                names.push(name);
            }
        }
    }
    let mut out: Vec<(f64, String)> = names
        .into_iter()
        .filter_map(|name| {
            let forms = name_forms(&name);
            let best = spots
                .iter()
                .flat_map(|spot| forms.iter().filter_map(|form| name_distance(spot, form)))
                .min_by(f64::total_cmp)?;
            (best <= NEAR).then_some((best, name))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().take(limit).map(|(_, name)| name).collect()
}

/// 검색어에 적힌 말 중 `names`(비슷하게 들린 가수 이름) 하나와 같은 이름 — 검색어에 적힌 꼴 그대로, 긴 것부터.
/// 곡 제목(`title`)의 낱말은 이름으로 보지 않는다.
pub fn singer_in_query(query: &str, names: &[String], title: &str) -> Option<String> {
    let words: Vec<&str> = query.split_whitespace().collect();
    // 글자가 달라도 같은 소리면 제목이다(「メルト」 ↔ 「Melt」).
    let titles: Vec<&str> = title.split_whitespace().chain([title]).collect();
    let titled = |span: &str| {
        titles.iter().any(|word| key(span) == key(word) || name_distance(span, word).is_some_and(|d| d <= NEAR))
    };
    (1..=3.min(words.len())).rev().find_map(|take| {
        words.windows(take).map(|span| span.join(" ")).find(|span| {
            !titled(span)
                && names.iter().any(|name| {
                    // 이름 전체, 또는 그중 이어진 낱말(「아카네 리제 AKANE LIZE」의 「아카네 리제」).
                    let parts: Vec<&str> = name.split_whitespace().collect();
                    (1..=parts.len()).any(|size| {
                        parts.windows(size).any(|part| name_distance(span, &part.join(" ")).is_some_and(|d| d <= SAME_TITLE))
                    })
                })
        })
    })
}

/// 이 영상에 그 가수가 적혀 있나(제목·채널). 글자로 들어 있거나, 같은 소리의 다른 표기(「리제」·「Lize」).
pub fn credits(track: &TrackRef, singer: &str) -> bool {
    let wanted = key(singer);
    if wanted.chars().count() < 2 {
        return false;
    }
    let channel = track.artist.as_deref().map(channel_name).unwrap_or_default();
    if key(track.display_title()).contains(&wanted) || key(&channel).contains(&wanted) {
        return true;
    }
    let singer_forms = name_forms(singer);
    // 성과 이름이 따로 적혀도 된다 — 어느 토막이든 이름 전체와 같거나, 이름의 모든 낱말이 있으면.
    let forms: Vec<String> = title_parts(track.display_title())
        .iter()
        .chain([&channel])
        .flat_map(|part| {
            let mut forms = vec![part.clone()];
            forms.extend(part.split_whitespace().map(str::to_string));
            forms
        })
        .collect();
    let written = |name: &str| forms.iter().any(|form| name_distance(name, form).is_some_and(|d| d <= SAME_TITLE));
    written(singer) || (singer_forms.len() > 2 && singer_forms[1..].iter().all(|word| written(word)))
}

/// 띄어 말한 요청의 한쪽 토막이 이 곡의 제목 토막과 같게 들리고, **나머지 낱말은 모두 이 영상에 적힌 이름**과
/// 비슷하게 들리나(「요네즈 켄시 레몬」 ↔ 「米津玄師 Kenshi Yonezu - Lemon」). 설명할 수 없는 낱말이 남으면 아니다.
/// AI 가 끝까지 못 간 때 원래 검색 결과를 거르는 데만 쓴다.
pub fn title_and_names(heard: &str, track: &TrackRef) -> bool {
    let words: Vec<&str> = heard.split_whitespace().collect();
    let parts = title_parts(track.display_title());
    let channel = track.artist.as_deref().map(channel_name).unwrap_or_default();
    let names: Vec<String> = parts.iter().chain([&channel]).flat_map(|part| name_forms(part)).collect();
    let named = |rest: &[&str]| {
        rest.iter().all(|word| names.iter().any(|name| name_distance(word, name).is_some_and(|d| d <= NEAR)))
    };
    let titled = |piece: &[&str]| {
        let piece = piece.join(" ");
        let said = key(&piece);
        parts.iter().any(|part| {
            (said.chars().count() >= 2 && said == key(part))
                || distance(&piece, part).is_some_and(|d| is_same(&[&piece], d))
        })
    };
    (1..words.len()).any(|cut| {
        let (front, back) = words.split_at(cut);
        (titled(back) && named(front)) || (titled(front) && named(back))
    })
}

/// 들은 말과 견줄 곡.
struct Song<'a> {
    track: &'a TrackRef,
    /// 토막 하나와, 가수+곡명처럼 둘을 이은 꼴(두 토막 각각의 읽기를 함께 둔다).
    spoken: Vec<(String, Lattice, Option<[Lattice; 2]>)>,
}

/// 가장 짧게 읽었을 때와 가장 길게 읽었을 때의 소리 수.
fn lengths(cells: &Lattice) -> (usize, usize) {
    cells.iter().fold((0, 0), |(short, long), cell| {
        let sizes = cell.iter().map(Vec::len);
        (short + sizes.clone().min().unwrap_or(0), long + sizes.max().unwrap_or(0))
    })
}

/// 제목 토막마다 가수 자리인가. 채널 이름에 든 토막이 있으면 그것만, 없으면 「가수 - 곡명」 같은 자리로 본다.
/// 전부 가수 자리로 보이면 어느 쪽인지 모르는 것이라 아무것도 빼지 않는다.
fn singer_parts(title: &str, parts: &[String], channel: &str) -> Vec<bool> {
    let is_channel = |part: &String| {
        let part = key(part);
        part.chars().count() >= 2 && key(channel).contains(&part)
    };
    let marked: Vec<bool> = if parts.iter().any(is_channel) {
        parts.iter().map(is_channel).collect()
    } else {
        let names: Vec<String> = title_names(title).iter().map(|name| key(name)).collect();
        parts.iter().map(|part| names.contains(&key(part))).collect()
    };
    if marked.iter().all(|name| *name) { vec![false; parts.len()] } else { marked }
}

fn song(track: &TrackRef) -> Song<'_> {
    let parts = title_parts(track.display_title());
    let mut names = parts.clone();
    // 가수는 이름만 부르기도 한다(「아카네 리제」 → 「리제」) — 여러 낱말 이름은 낱말로도 견준다.
    let channel = track.artist.as_deref().map(channel_name).unwrap_or_default();
    for name in parts.iter().chain([&channel]).flat_map(|part| name_forms(part)) {
        if names.len() < MAX_NAMES && !names.iter().any(|seen| key(seen) == key(&name)) {
            names.push(name);
        }
    }
    let mut spoken: Vec<(String, Lattice, Option<[Lattice; 2]>)> = Vec::new();
    let mut add = |text: String, pair: Option<[&str; 2]>| {
        if let Some(cells) = lattice(&text) {
            let pair = pair.and_then(|[a, b]| Some([lattice(a)?, lattice(b)?]));
            spoken.push((text, cells, pair));
        }
    };
    // 가수 이름만으로는 그 곡이라고 보지 않는다 — 곡명 자리의 토막만 혼자 견준다.
    let singers = singer_parts(track.display_title(), &parts, &channel);
    for (index, part) in parts.iter().enumerate() {
        if !singers[index] {
            add(part.clone(), None);
        }
        for name in names.iter().filter(|name| !key(part).contains(&key(name))) {
            // 「가수 곡명」. 순서를 바꾼 꼴은 바깥 고리가 한 번씩 만든다(가수 이름만 채널에서 왔으면 따로).
            add(format!("{name} {part}"), Some([name, part]));
            if !parts.contains(name) {
                add(format!("{part} {name}"), Some([name, part]));
            }
        }
    }
    Song { track, spoken }
}

/// 소리로 찾은 곡.
#[derive(Debug, Clone)]
pub struct Match {
    pub track: TrackRef,
    /// 맞은 제목 토막(곡명, 또는 가수+곡명).
    pub part: String,
    pub distance: f64,
    /// 가수 이름까지 붙여 맞았다 — 가수를 말한 요청일 수 있다.
    pub named: bool,
}

/// 들은 말 하나와 곡의 거리와 맞은 토막.
fn best_part(heard: &str, sounds: Option<&[char]>, song: &Song<'_>) -> Option<(f64, String, bool)> {
    let heard_key = key(heard);
    let mut best: Option<(f64, String, bool)> = None;
    for (part, cells, named) in &song.spoken {
        // 글자가 똑같으면(다시 받아쓰기가 일본어로 맞힌 경우) 소리를 볼 것도 없다.
        let distance = if heard_key.chars().count() >= 2 && heard_key == key(part) {
            0.0
        } else if let Some(sounds) = sounds {
            // 길이가 두 배 넘게 다르면 맞을 수 없다 — 계산하지 않는다.
            let (short, long) = lengths(cells);
            if short > sounds.len() * 2 || long * 2 < sounds.len() {
                continue;
            }
            lattice_distance(sounds, cells)
        } else {
            continue;
        };
        if best.as_ref().is_none_or(|(seen, ..)| distance < *seen) {
            // 한쪽 토막만으로도 그만큼 맞으면 둘을 다 말한 것이 아니다(긴 가수 이름 + 짧은 곡명은 곡명이 없어도 가깝다).
            // 그 토막이 곡명이면 따로 견준 것이 이미 있다.
            if let (Some(pair), Some(sounds)) = (named, sounds) {
                let alone = |piece: &Lattice| {
                    let (cost, read) = lattice_cost(sounds, piece);
                    cost / sounds.len().max(read) as f64 <= distance
                };
                if pair.iter().any(alone) {
                    continue;
                }
            }
            best = Some((distance, part.clone(), named.is_some()));
        }
    }
    best.filter(|(distance, ..)| *distance < f64::MAX)
}

/// 들은 말이 이 곡(제목·가수)처럼 들리나 — 가장 가까운 거리.
pub fn track_distance(heard: &[&str], track: &TrackRef) -> Option<f64> {
    let song = song(track);
    heard
        .iter()
        .filter_map(|text| best_part(text, heard_sounds(text).as_deref(), &song))
        .map(|(distance, ..)| distance)
        .min_by(f64::total_cmp)
}

/// 서버 기록에서 비슷하게 들리는 곡을 가까운 순으로. 같은 곡(같은 토막)은 묶지 않고 다 준다.
pub fn closest(heard: &[&str], history: &[TrackRef]) -> Vec<Match> {
    let sounds: Vec<(&str, Option<Vec<char>>)> =
        heard.iter().map(|text| (*text, heard_sounds(text))).collect();
    let sounds = &sounds;
    let compare = move |tracks: &[TrackRef]| -> Vec<Match> {
        tracks
            .iter()
            .map(song)
        .filter_map(|song| {
            let (distance, part, named) = sounds
                .iter()
                .filter_map(|(text, sounds)| best_part(text, sounds.as_deref(), &song))
                .min_by(|a, b| a.0.total_cmp(&b.0))?;
            (distance <= NEAR).then(|| Match {
                track: song.track.clone(),
                part,
                distance,
                named,
            })
        })
        .collect()
    };
    // 곡마다 따로인 계산이라 나눠서 한꺼번에 돌린다(순서는 그대로).
    let mut out: Vec<Match> = std::thread::scope(|scope| {
        let workers: Vec<_> = history
            .chunks(history.len().div_ceil(THREADS).max(1))
            .map(|tracks| scope.spawn(move || compare(tracks)))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_default())
            .collect()
    });
    // 안정 정렬 — 거리가 같으면 기록 순서(최신이 앞).
    out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    out
}

/// 「같은 곡」으로 볼 상한 — 짧은 말은 더 엄하게.
fn same_limit(heard: &[&str]) -> f64 {
    let longest = heard
        .iter()
        .filter_map(|text| heard_sounds(text))
        .map(|sounds| sounds.len())
        .max()
        .unwrap_or(0);
    if longest < SHORT { SHORT_SAME } else { SAME }
}

/// 이 거리면 같은 곡으로 볼 만한가.
pub fn is_same(heard: &[&str], distance: f64) -> bool {
    distance <= same_limit(heard)
}

/// [`closest`] 결과에서 **믿고 담을 만한** 곡 묶음 — 가장 가까운 곡과 같은 곡(다른 영상)들.
/// 충분히 가깝지 않거나, 다른 곡이 바로 뒤에 붙어 있어 어느 쪽인지 모르면 빈 목록.
pub fn sure<'a>(heard: &[&str], matches: &'a [Match]) -> Vec<&'a Match> {
    let Some(first) = matches.first().filter(|m| is_same(heard, m.distance)) else {
        return Vec::new();
    };
    // 「아이돌」과 「アイドル」처럼 표기만 다른 제목도 같은 곡으로 본다.
    let same = |m: &Match| {
        key(&m.part) == key(&first.part)
            || distance(&m.part, &first.part)
                .or_else(|| distance(&first.part, &m.part))
                .is_some_and(|d| d <= SAME_TITLE)
    };
    let rival = matches
        .iter()
        .find(|m| !same(m))
        .is_some_and(|m| m.distance - first.distance < MARGIN);
    if rival && first.distance > 0.0 {
        return Vec::new();
    }
    matches.iter().filter(|m| same(m)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 깨진 표기 → 실제 곡명. 거리 표를 함께 찍는다(`--nocapture`).
    const GARBLED: &[(&str, &str)] = &[
        ("복구 놓고 또", "僕のこと"),
        ("벽쿠노코 또", "僕のこと"),
        ("복도코 또", "僕のこと"),
        ("복구는 것도", "僕のこと"),
        ("복구노코토", "僕のこと"),
        ("요르니카게로", "夜に駆ける"),
        ("여론이 가 깨루", "夜に駆ける"),
        ("아이 돌으", "アイドル"),
        ("오도리 꼬", "踊り子"),
        ("쇼죠 레이", "少女レイ"),
        ("가이쥬노 하나 우타", "怪獣の花唄"),
        ("괴주노 하나우따", "怪獣の花唄"),
        ("장 꼭 산카", "残響散歌"),
        ("사건에 지평성", "사건의 지평선"),
        ("밤 편질", "밤편지"),
        ("배드 애플", "Bad Apple!!"),
        ("베드 에풀", "Bad Apple!!"),
        ("레이디언트 윙수", "Radiant Wings"),
    ];

    #[test]
    fn garbled_titles_sound_near_the_real_ones() {
        for (heard, title) in GARBLED {
            let found = distance(heard, title).unwrap();
            println!("{heard} ~ {title}: {found:.3}");
            assert!(found <= NEAR + 0.02, "{heard} ~ {title}: {found}");
        }
    }

    #[test]
    fn different_songs_sound_far_apart() {
        for (heard, title) in [
            ("복구 놓고 또", "夜に駆ける"),
            ("복구 놓고 또", "Lemon"),
            ("오늘 저녁 뭐 먹지", "僕のこと"),
            ("신나는 노래", "踊り子"),
            ("밤편지", "벚꽃 엔딩"),
        ] {
            assert!(distance(heard, title).is_none_or(|d| d > NEAR), "{heard} ~ {title}: {:?}", distance(heard, title));
        }
        // 너무 짧은 말·읽을 수 없는 글은 견주지 않는다.
        assert_eq!(distance("또", "僕のこと"), None);
        assert_eq!(distance("복구노코토", "Привет мир"), None);
    }

    #[test]
    fn titles_split_into_song_and_artist() {
        assert_eq!(title_parts("Mrs. GREEN APPLE - 僕のこと"), ["Mrs. GREEN APPLE", "僕のこと"]);
        assert_eq!(title_parts("YOASOBI「アイドル」 Official Music Video"), ["YOASOBI", "アイドル"]);
        assert_eq!(title_parts("요아소비 - 아이돌(アイドル) [가사/발음/해석]"), ["요아소비", "아이돌", "アイドル"]);
        assert_eq!(title_parts("Melt (メルト)  ㅣ아카네 리제 【Cover】"), ["Melt", "メルト", "아카네 리제"]);
        assert_eq!(title_parts("back number - 花束 #jpop #일본노래"), ["back number", "花束"]);
    }
}
