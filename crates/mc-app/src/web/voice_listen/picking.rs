//! 여러 곡을 부탁하는 말 알아듣기 — 「신나는 노래 추천해줘」, 「미쿠 노래 3곡 담아줘」, 「1번 3번만」.
//!
//! 순수 함수만 있다. [`super::intent`] 는 음성 비서에서 옮겨 온 파일이라, 음악봇에만 있는 이 규칙은 따로 둔다.
//!
//! - 「추천해줘·골라줘」 → 목록을 보여 주고 확인받는다([`Pick::ask`]).
//! - 개수를 말한 「담아줘·틀어줘」 → 그만큼 바로 담는다. 개수가 없어도 「○○ 노래 담아줘」처럼 범위를 말하면 여러 곡이다.
//!   「○○ 노래 틀어줘」와 「한 곡」은 한 곡 찾기 그대로다.
//! - 곡 이름일 수도 있는 말이면 [`Pick::whole`] 에 원래 말을 남긴다. 곡 이름인지는 AI 가 가린다.

use regex::Regex;
use std::sync::LazyLock;

/// 여러 곡 부탁.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// 개수와 명령을 뺀 말. 아무 조건도 없으면 「아무 노래」.
    pub words: String,
    pub count: Option<usize>,
    /// 목록을 보여 주고 확인받는다.
    pub ask: bool,
    /// 곡 이름일 수도 있는 말이면 개수까지 든 말 전체.
    pub whole: Option<String>,
}

/// 아무 조건도 말하지 않았을 때의 [`Pick::words`].
pub const ANYTHING: &str = "아무 노래";

/// 숫자·우리말 수. 「이」·「일」은 가리키는 말과 헷갈려(「이 곡」) 뺀다.
const NUMBER: &str = r"\d{1,4}|열두|열한|열|한두|두세|두어|서너|너댓|대여섯|한|하나|두|둘|세|셋|네|넷|다섯|여섯|일곱|여덟|아홉|삼|사|오|육|칠|팔|구|십|몇|여러";

fn number(text: &str) -> Option<Option<usize>> {
    if let Ok(n) = text.parse() {
        return Some(Some(n));
    }
    Some(match text {
        "몇" | "여러" => None,
        "한" | "하나" => Some(1),
        "두" | "둘" | "한두" | "두어" => Some(2),
        "세" | "셋" | "삼" | "두세" => Some(3),
        "네" | "넷" | "사" | "서너" => Some(4),
        "다섯" | "오" | "너댓" => Some(5),
        "여섯" | "육" | "대여섯" => Some(6),
        "일곱" | "칠" => Some(7),
        "여덟" | "팔" => Some(8),
        "아홉" | "구" => Some(9),
        "열" | "십" => Some(10),
        "열한" => Some(11),
        "열두" => Some(12),
        _ => return None,
    })
}

/// 개수 뒤에 와도 되는, 고르는 방법을 말하는 낱말.
const MANNER: &str = r"랜덤(?:으로)?|무작위로?|아무거나|섞어서?|골라서?|뽑아서?|추천해서?|알아서|한꺼번에|한\s?번에|좀|(?:최신|신곡|인기|유명한|옛날)\s?(?:곡|거|꺼|것)?\s?(?:위주|중심|순)(?:로|으로)?|인기순으?로?";

struct Counted {
    /// 개수를 뺀 말.
    words: String,
    count: Option<usize>,
    /// 「곡」으로 셌다 — 「개」보다 분명하다.
    songs: bool,
}

/// 말 끝이나 맨 앞의 개수를 떼어 낸다. 「2026곡」은 연도다.
fn counted(text: &str) -> Option<Counted> {
    static TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^(?P<head>.*?)(?P<gap>^|[\s,(]|노래|곡|음악)\s*(?P<n>{NUMBER})\s*(?P<unit>곡|개)(?:\s?(?:만|정도|쯤|씩|을|를))*(?P<after>(?:[\s,]+(?:{MANNER}))*)[\s,)]*$"
        ))
        .expect("개수 정규식")
    });
    static DIGITS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^(?P<head>.*?[^\d\s])(?P<n>\d{{1,4}})\s*(?P<unit>곡|개)(?:\s?(?:만|정도|쯤|씩|을|를))*(?P<after>(?:[\s,]+(?:{MANNER}))*)[\s,)]*$"
        ))
        .expect("붙여 쓴 개수 정규식")
    });
    static FIRST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^(?P<n>{NUMBER})\s*(?P<unit>곡|개)(?:\s?(?:만|정도|쯤|씩|을|를))*[\s,]+(?P<after>.+)$"
        ))
        .expect("앞 개수 정규식")
    });
    let text = text.trim();
    let found = TAIL.captures(text).or_else(|| FIRST.captures(text)).or_else(|| DIGITS.captures(text))?;
    let part = |name: &str| found.name(name).map_or("", |m| m.as_str());
    let count = number(&found["n"])?;
    let mut words = format!("{}{} {}", part("head"), part("gap"), part("after"));
    let year = count.is_some_and(|n| (1900..2100).contains(&n));
    if year {
        words = format!("{}{} {} {}", part("head"), part("gap"), &found["n"], part("after"));
    }
    Some(Counted {
        words: tidy(&words),
        count: count.filter(|_| !year),
        songs: &found["unit"] == "곡",
    })
}

fn tidy(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '~' | '!' | '(' | ')')).to_string()
}

/// 고르는 말이 끝에 남은 것(「골라서」, 「추천해서」)을 뗀다. 「랜덤으로」는 조건이라 남긴다.
fn without_choosing(text: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|\s)(?:골라서?|뽑아서?|추천해서?|추천|알아서|한꺼번에|한\s?번에|좀|전부|다)$").expect("고르는 말 정규식")
    });
    let mut text = tidy(text);
    while let Some(found) = RE.find(&text) {
        let start = found.start();
        text.truncate(start);
        text = tidy(&text);
    }
    text
}

/// 노래의 묶음을 가리키는 말로 끝나나 — 「아이유 노래」, 「신나는 거」, 「일본 발라드로」.
fn is_group(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:노래|노레|음악|곡|(?:^|\s)(?:거|꺼|것|걸)|[신최잔나]\S*\s?(?:거|꺼|것|걸)|발라드|힙합|랩|팝송|팝|재즈|록|락|메탈|댄스|트로트|알앤비|인디|클래식|ost|bgm|브금|pop|제이팝|케이팝|보컬로이드|보카로|애니송|시티팝|띵곡)(?:들)?(?:으로|로|만)?$",
        )
        .expect("묶음 정규식")
    });
    RE.is_match(text.trim())
}

/// 시기·인기·랜덤을 말했나.
fn has_scope(text: &str) -> bool {
    let scope = crate::song_infer::pick::Scope::read(text, today());
    scope.period.is_some() || scope.recent || scope.popular || scope.random || scope.hidden
}

/// 곡 이름이 아니라 노래의 범위를 말했나 — 「미쿠 노래」, 「최신 인기곡」.
pub(super) fn is_range(text: &str) -> bool {
    is_group(text) || has_scope(text)
}

/// 「안 유명한 노래」의 「안」은 하지 말라는 말이 아니다 — 부정 말을 가리기 전에 뺀다.
pub fn without_unheard(words: Vec<String>) -> Vec<String> {
    let next: Vec<String> = words.iter().skip(1).cloned().chain([String::new()]).collect();
    words
        .into_iter()
        .zip(next)
        .filter(|(word, next)| word != "안" || !(next.starts_with("유명") || next.starts_with("알려진")))
        .map(|(word, _)| word)
        .collect()
}

/// 한국 시각의 오늘.
pub fn today() -> chrono::NaiveDate {
    (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive()
}

/// 지금 나오는 곡처럼 정해진 곡을 가리키는 말. 한 곡 찾기(또는 되묻기)가 맡는다.
pub(super) fn points_at_a_song(text: &str) -> bool {
    let words: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    ["이노래", "그노래", "저노래", "이곡", "그곡", "저곡", "나오는노래", "나오는곡", "나오던", "방금", "아까", "듣던", "지금노래", "다음노래", "다음곡"]
        .iter()
        .any(|word| words.contains(word))
}

fn or_anything(words: String) -> String {
    let bare: String = words.chars().filter(|c| c.is_alphanumeric()).collect();
    if matches!(bare.as_str(), "" | "노래" | "음악" | "곡" | "거" | "아무" | "아무거나" | "뭐" | "뭐든" | "노래로") {
        ANYTHING.into()
    } else {
        words
    }
}

/// 명령을 뒤에 덧붙인 조건을 앞으로 옮긴다 — 「미쿠 인기곡 랜덤으로 몇개 담아줘(최신꺼 위주)」.
pub fn reorder(rest: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        let more = r"(?:(?:최신|신곡|요즘|인기|유명한|옛날|(?:19|20)\d{2}년?|올해|작년)\s?(?:나온)?\s?(?:노래|곡|거|꺼|것|걸로)?\s?(?:위주|중심|순)?(?:로|으로|만)?|랜덤으?로?|무작위로?|[0-9]{1,2}\s?(?:곡|개)(?:만|정도)?|(?:두|세|네|다섯|여섯|일곱|여덟|아홉|열|몇|여러)\s?(?:곡|개)(?:만|정도)?)";
        Regex::new(&format!(
            r"^(?P<ask>.+?(?:줘요|줘|주세요|주라|줄래))[\s.,!~]*[(（]?\s*(?P<more>{more}(?:[\s,]+{more})*)\s*[)）]?[\s.!~]*$"
        ))
        .expect("덧붙인 조건 정규식")
    });
    let found = RE.captures(rest.trim())?;
    Some(format!("{} {}", &found["more"], &found["ask"]))
}

/// 「○○ 추천해줘·골라줘」. `words` 는 문장부호를 뺀 낱말.
pub fn recommend(rest: &str, words: &[String]) -> Option<Pick> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        let give = r"(?:줘요|줘봐|줘|주세요|주라|주십시오|봐요|봐|져|조|죠|라)";
        let may = r"(?:줄래요?|주실래요?|줄\s*수\s*있(?:어요?|나요?|니)|주면\s*안\s*(?:돼요?|될까요?|되나요?))";
        Regex::new(&format!(
            r"^(?P<q>.*?)\s*(?:추천\s*(?:곡|목록|리스트)?(?:을|를)?\s*(?:좀)?\s*(?:(?:해|부탁\s*해?|보여|알려|말해|들려|골라|뽑아)\s*(?:{give}|(?P<may1>{may}))?|{give}|부탁(?:해요|드려요|드립니다|이요)|(?P<bare>))|(?:골라|뽑아)\s*(?:{give}|(?P<may2>{may})))[\s.!~…]*(?P<mark>[?？]*)[\s.!~…]*$"
        ))
        .expect("추천 정규식")
    });
    // 「발라드 말고」는 조건이지만 「추천하지 마」·「추천 안 해도 돼」는 하지 말라는 말이다.
    if words.iter().any(|word| matches!(word.as_str(), "안" | "마" | "말아" | "못") || word.ends_with("지마") || word.ends_with("지말아"))
        && !rest.contains("안 돼")
        && !rest.contains("안 될까")
        && !rest.contains("안 되")
    {
        return None;
    }
    // 「노래 추천 5곡 해줘」 — 개수를 앞으로 옮긴다.
    static INSIDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"추천\s*(?P<n>(?:{NUMBER})\s*(?:곡|개))\s*(?:만|정도)?\s*(?P<tail>(?:해|부탁|골라|좀|[.!~?？]|$).*)$"))
            .expect("추천 개수 정규식")
    });
    let moved = INSIDE.replace(rest.trim(), "${n} 추천 ${tail}");
    let found = RE.captures(moved.trim())?;
    let asking = found.name("may1").is_some() || found.name("may2").is_some();
    // 「이거 추천해?」는 묻는 말이다. 「추천해 줄래?」, 「노래 추천?」은 부탁이다.
    if !found["mark"].is_empty() && !asking && found.name("bare").is_none() && !rest.contains("부탁") {
        return None;
    }
    let before = tidy(&found["q"]);
    // `/자동추천` 이야기다.
    if before.ends_with("자동") {
        return None;
    }
    let (words, count) = match counted(&before) {
        Some(found) => (found.words, found.count),
        None => (before, None),
    };
    Some(Pick { words: or_anything(without_choosing(&words)), count, ask: true, whole: None })
}

/// 명령 동사 앞의 말 `q` 가 여러 곡 부탁인가. `queue` 는 「담아줘·넣어줘·추가해줘」.
pub fn several(q: &str, queue: bool) -> Option<Pick> {
    if points_at_a_song(q) {
        return None;
    }
    let q = tidy(q);
    let bare = without_choosing(&q);
    if let Some(found) = counted(&bare) {
        // 한 곡은 여러 곡 고르기가 아니다.
        if matches!(found.count, Some(0 | 1)) {
            return None;
        }
        let words = without_choosing(&found.words);
        let clear = words.is_empty() || is_group(&words) || has_scope(&words) || found.songs;
        return Some(Pick {
            words: or_anything(words),
            count: found.count,
            ask: false,
            // 「별 다섯 개 틀어줘」 — 곡 이름일 수도 있다.
            whole: (!clear).then_some(q),
        });
    }
    static SINGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\s)하나(?:만)?$").expect("하나 정규식"));
    static PLURAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:노래|곡|음악)들(?:로|만)?$").expect("여럿 정규식"));
    if SINGLE.is_match(&bare) {
        return None;
    }
    let ranged = queue && (is_group(&bare) || has_scope(&bare));
    (ranged || PLURAL.is_match(&bare)).then(|| Pick { words: or_anything(bare), count: None, ask: false, whole: Some(q) })
}

// ───────────────────────── 목록에 대한 대답 ─────────────────────────

/// 보여 준 목록에 대한 대답. 번호는 1부터.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    All,
    Only(Vec<usize>),
    /// 이 번호만 빼고.
    Except(Vec<usize>),
    Other,
    Cancel,
}

/// 말 **전체**가 대답 꼴일 때만. 살아 있는 목록이 있는 사람의 말에만 쓴다 — 「1번 교향곡 틀어줘」는 대답이 아니다.
pub fn answer(rest: &str) -> Option<Answer> {
    struct Shapes {
        all: Regex,
        other: Regex,
        cancel: Regex,
        first: Regex,
        numbered: Regex,
        plain: Regex,
        range: Regex,
        glue: Regex,
        except: Regex,
        instead: Regex,
    }
    const YES: &str = "(?:응|웅|엉|어|그래|네|넵|넹|예|좋아요?|오케이|오키|ok|ㅇㅋ|ㅇㅇ|그럼|음|아)";
    const GIVE: &str = "(?:줘요|줘봐|줘라|줘|주세요|주라|주십시오|봐요|봐|져|조|죠|요|라)";
    static RE: LazyLock<Shapes> = LazyLock::new(|| {
        let re = |pattern: String| Regex::new(&pattern).expect("목록 대답 정규식");
        let put = format!("(?:(?:담기|(?:넣어|담아|추가해|틀어|트러|들려|재생해|골라|선택해|부탁해|해){GIVE}?|{GIVE}))");
        let whole = "(?:전부다?|모두다?|싹다|싹|전체다?|다|그대로|이대로|그렇게|그걸로|이걸로)";
        Shapes {
            all: re(format!("^(?:{YES}*(?:{whole})+{put}?|{YES}*(?:넣어|담아|추가해|틀어){GIVE}|(?:응|웅|엉|그래|네|넵|넹|예|좋아요?|오케이|오키|ok|ㅇㅋ|ㅇㅇ)+(?:해{GIVE}?|{GIVE})?)$")),
            other: re(format!("^(?:{YES}|아니|말고|이거말고|그거말고|좀)*(?:(?:다른|딴)(?:거|꺼|것|걸|곡|노래)(?:들)?(?:으로|로)?(?:좀|다시|새로)?(?:추천해?|골라|보여|뽑아|찾아|바꿔|해|틀어|넣어|담아)?|(?:다시|새로)(?:좀)?(?:추천해?|골라|뽑아|찾아)|(?:목록)?바꿔){GIVE}?$")),
            cancel: re(format!("^(?:{YES}|아니야?|그냥)*(?:취소|됐어요?|됐다|안할래|안해|하지마|그만둬|필요없어|관둬|넣지마|담지마|아니야?|아니요|노노?|no)(?:해|할게|할래)?{GIVE}?$")),
            first: re(format!("^{YES}*(?:위에서|앞에서|위|앞)?(?P<n>[0-9]{{1,2}}|한|두|세|네|다섯|여섯|일곱|여덟|아홉|열)(?:곡|개)만?{put}?$")),
            numbered: re(r"(?P<n>[0-9]{1,2}|첫|두|세|네|다섯|여섯|일곱|여덟|아홉|열|십|일|이|삼|사|오|육|칠|팔|구)\s*(?:번째|번|째)".into()),
            plain: re(r"[0-9]{1,2}".into()),
            range: re(r"([0-9]{1,2})\s*(?:번)?\s*(?:부터|에서|~|-)\s*([0-9]{1,2})\s*(?:번)?\s*(?:까지)?".into()),
            glue: re(format!("^(?:{YES}|아니)*(?:이랑|랑|하고|과|와|그리고|만|은|는|을|를|곡|노래|도|으로|로|거|꺼|것)*{put}?$")),
            instead: re(r"(?:빼고|제외하고|말고)[^0-9]*[0-9]".into()),
            except: re("(?:빼고|제외하고|말고|빼|제외)(?:나머지|다른거)?(?:는|만)?(?:다|전부|모두)?".into()),
        }
    });
    if rest.trim_end().ends_with(['?', '？']) {
        return None;
    }
    let lower = rest.to_lowercase();
    // 「1004 틀어줘」, 「486」은 곡 이름이다. 목록 번호는 두 자리를 넘지 않는다.
    static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]{3}").expect("긴 숫자 정규식"));
    if LONG.is_match(&lower) {
        return None;
    }
    let joined: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    let shapes = &*RE;
    if shapes.cancel.is_match(&joined) {
        return Some(Answer::Cancel);
    }
    if shapes.other.is_match(&joined) {
        return Some(Answer::Other);
    }
    if shapes.all.is_match(&joined) {
        return Some(Answer::All);
    }
    if let Some(found) = shapes.first.captures(&joined) {
        return number(&found["n"]).flatten().map(|n| Answer::Only((1..=n).collect()));
    }
    // 「1번 말고 3번」 — 어느 쪽인지 섞지 않는다.
    if shapes.instead.is_match(&lower) {
        return None;
    }
    // 번호들을 떼어 낸 나머지가 잇는 말뿐이어야 한다.
    let mut picked: Vec<usize> = Vec::new();
    let mut left = lower.clone();
    while let Some(found) = shapes.range.captures(&left) {
        let (from, to): (usize, usize) = (found[1].parse().ok()?, found[2].parse().ok()?);
        if from == 0 || to < from {
            return None;
        }
        picked.extend(from..=to);
        let all = found.get(0)?.range();
        left.replace_range(all, " ");
    }
    for found in shapes.numbered.captures_iter(&left) {
        picked.push(match &found["n"] {
            "첫" | "일" => 1,
            "이" => 2,
            other => number(other).flatten()?,
        });
    }
    left = shapes.numbered.replace_all(&left, " ").into_owned();
    for found in shapes.plain.find_iter(&left) {
        // 「번」을 붙이지 않은 큰 수(「24 틀어줘」)도 곡 이름이다.
        picked.push(found.as_str().parse().ok().filter(|n| *n <= crate::song_infer::pick::MAX_COUNT)?);
    }
    left = shapes.plain.replace_all(&left, " ").into_owned();
    if picked.is_empty() {
        return None;
    }
    let mut left: String = left.chars().filter(|c| c.is_alphanumeric()).collect();
    let except = shapes.except.is_match(&left);
    if except {
        left = shapes.except.replace(&left, "").into_owned();
    }
    if !shapes.glue.is_match(&left) {
        return None;
    }
    // 목록에 보인 순서대로 담는다.
    picked.sort_unstable();
    picked.dedup();
    Some(if except { Answer::Except(picked) } else { Answer::Only(picked) })
}

/// 또렷이 부르지 않은 말에서도 목록의 대답으로 볼 만큼 분명한가 — 담으라는 말이나 「N번」이 있다. 닫는 말은 담지 않으니 괜찮다.
pub fn firm(rest: &str, answer: &Answer) -> bool {
    *answer == Answer::Cancel
        || ["줘", "주세", "주라", "주십", "넣어", "담아", "추가", "틀어", "번"].iter().any(|word| rest.contains(word))
}

impl Answer {
    /// 고른 자리(0부터). 목록에 없는 번호면 까닭.
    pub fn places(&self, shown: usize) -> Result<Vec<usize>, String> {
        let check = |picked: &[usize]| match picked.iter().find(|n| !(1..=shown).contains(*n)) {
            Some(n) => Err(format!("{n}번은 목록에 없어요. 1~{shown}번 중에서 골라 주세요.")),
            None => Ok(()),
        };
        match self {
            Self::All => Ok((0..shown).collect()),
            Self::Only(picked) => check(picked).map(|()| picked.iter().map(|n| n - 1).collect()),
            Self::Except(out) => {
                check(out)?;
                let left: Vec<usize> = (0..shown).filter(|place| !out.contains(&(place + 1))).collect();
                if left.is_empty() { Err("남는 곡이 없어요. 취소하려면 「취소」라고 해 주세요.".into()) } else { Ok(left) }
            }
            Self::Other | Self::Cancel => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(rest: &str) -> Option<(String, Option<usize>)> {
        let rest = reorder(rest).unwrap_or_else(|| rest.to_string());
        let words: Vec<String> = rest
            .split_whitespace()
            .map(|word| word.chars().filter(|c| c.is_alphanumeric()).collect())
            .collect();
        recommend(&rest, &words).map(|pick| {
            assert!(pick.ask && pick.whole.is_none());
            (pick.words, pick.count)
        })
    }

    /// 흔한 부탁 — 말투가 달라도 조건과 개수가 그대로 남는다.
    #[test]
    fn common_requests() {
        for (text, words, count) in [
            ("신나는 노래 추천해줘", "신나는 노래", None),
            ("신나는 일본 노래 5곡 추천해줘", "신나는 일본 노래", Some(5)),
            ("잔잔한 노래 추천 부탁해", "잔잔한 노래", None),
            ("새벽에 듣기 좋은 노래 세 곡만 추천해 주세요", "새벽에 듣기 좋은 노래", Some(3)),
            ("비 오는 날 듣기 좋은 노래 추천해줘", "비 오는 날 듣기 좋은 노래", None),
            ("드라이브할 때 들을 노래 골라줘", "드라이브할 때 들을 노래", None),
            ("게임할 때 듣기 좋은 노래 몇 개 추천해줄래?", "게임할 때 듣기 좋은 노래", None),
            ("일본 노래 좀 추천해줘봐", "일본 노래", None),
            ("요즘 인기곡 추천해줘", "요즘 인기곡", None),
            ("발라드 말고 신나는 노래 추천해줘", "발라드 말고 신나는 노래", None),
            ("미쿠 2026 노래 3개 추천해줘", "미쿠 2026 노래", Some(3)),
            ("미쿠 2026곡 추천해줘", "미쿠 2026", None),
            ("노래 추천 5곡 해줘", ANYTHING, Some(5)),
            ("노래 추천해줘 5곡", ANYTHING, Some(5)),
            ("노래 추천해줘 최신곡 위주로", "최신곡 위주로 노래", None),
            ("신나는 노래 추천 목록 보여줘", "신나는 노래", None),
            ("노래추천해줘", ANYTHING, None),
            ("노래 추천 좀", ANYTHING, None),
            ("노래 추천해 주면 안 돼?", ANYTHING, None),
            ("추천해줘", ANYTHING, None),
        ] {
            assert_eq!(told(text), Some((words.to_string(), count)), "{text}");
        }
        for text in ["밤편지 추천해?", "추천하지 마", "노래 추천 안 해줘도 돼", "자동추천 해줘", "친구가 노래 추천해줬어", "추천곡 좋다"] {
            assert_eq!(told(text), None, "{text}");
        }
    }

    #[test]
    fn counts_are_read() {
        let read = |q: &str| several(q, true).map(|pick| (pick.words, pick.count, pick.whole.is_some()));
        for (q, words, count) in [
            ("신나는 노래 5곡", "신나는 노래", Some(5)),
            ("요네즈 켄시 노래 3개", "요네즈 켄시 노래", Some(3)),
            ("신나는 노래 세 곡", "신나는 노래", Some(3)),
            ("노래 다섯 개", ANYTHING, Some(5)),
            ("아이유 노래 여러 곡", "아이유 노래", None),
            ("몇 개", ANYTHING, None),
            ("5곡만 신나는 노래로", "신나는 노래로", Some(5)),
            ("신나는 노래 다섯 곡 골라서", "신나는 노래", Some(5)),
            ("노래5곡", ANYTHING, Some(5)),
            ("옛날 노래 10곡 정도", "옛날 노래", Some(10)),
            ("노래 20곡", ANYTHING, Some(20)),
            ("미쿠 노래 5곡 랜덤으로", "미쿠 노래 랜덤으로", Some(5)),
            ("최신꺼 위주 미쿠 인기곡 랜덤으로 몇개", "최신꺼 위주 미쿠 인기곡 랜덤으로", None),
            // 연도는 개수가 아니다.
            ("2026 노래 3개", "2026 노래", Some(3)),
            ("미쿠 2026곡", "미쿠 2026", None),
        ] {
            assert_eq!(read(q), Some((words.to_string(), count, false)), "{q}");
        }
    }

    /// 곡 이름에 든 숫자와 「개」 — 개수로 읽지 않거나, 읽더라도 곡 이름일 수 있다고 남긴다.
    #[test]
    fn numbers_in_titles() {
        for q in [
            "세 개의 시선", "두 개의 달", "100개의 태양", "24시간이 모자라", "스물다섯 스물하나", "여섯 번째 여름", "1004",
            "무지개", "번개", "안개", "베개", "조개", "아이유 밤편지", "밤편지 하나", "신나는 노래 한 곡", "이 곡", "이 노래", "지금 나오는 노래",
        ] {
            assert_eq!(several(q, true), None, "{q}");
        }
        for q in ["별 다섯 개", "요네즈 켄시 3개"] {
            assert_eq!(several(q, false).unwrap().whole.as_deref(), Some(q));
        }
    }

    /// 개수가 없으면 「담아줘」만 여러 곡이고, 곡 이름일 수 있어 원래 말을 남긴다.
    #[test]
    fn a_range_without_a_count() {
        for q in ["아이유 노래", "미쿠 2026노래", "너의 노래", "밤편지 노래", "최신곡"] {
            let pick = several(q, true).unwrap();
            assert_eq!((pick.count, pick.whole.as_deref(), pick.ask), (None, Some(q), false));
            assert_eq!(several(q, false), None, "{q} 틀어줘");
        }
        assert!(several("아이유 노래들", false).is_some());
    }

    /// 이름이 깨져 들려도 조건과 개수는 읽는다. 누구인지는 AI 가 원래 표기로 돌린다.
    #[test]
    fn miku_in_every_spelling() {
        for name in ["미쿠", "하츠네 미쿠", "初音ミク", "하츠네 미꾸", "하치네 미쿠", "하츠네미쿠"] {
            let pick = several(&format!("{name} 2026노래 세 개"), true).unwrap();
            assert_eq!((pick.words, pick.count), (format!("{name} 2026노래"), Some(3)));
            let pick = several(&format!("{name} 노래"), true).unwrap();
            assert_eq!((pick.words, pick.count, pick.ask), (format!("{name} 노래"), None, false));
            assert_eq!(told(&format!("{name} 인기곡 추천해줘")), Some((format!("{name} 인기곡"), None)));
        }
    }

    #[test]
    fn little_known_songs_are_not_a_refusal() {
        let words = |text: &str| without_unheard(text.split_whitespace().map(String::from).collect()).join(" ");
        assert_eq!(words("안 유명한 노래"), "유명한 노래");
        assert_eq!(words("노래 추천 안 해줘도 돼"), "노래 추천 안 해줘도 돼");
        assert_eq!(words("안"), "안");
        assert!(several("숨은 명곡", true).is_some());
    }

    #[test]
    fn answers_to_a_list() {
        for text in ["응 다 넣어줘", "다 넣어줘", "응", "좋아", "전부 담아줘", "넣어줘", "모두 다 담아", "오케이 넣어줘"] {
            assert_eq!(answer(text), Some(Answer::All), "{text}");
        }
        for (text, want) in [
            ("1번 3번만", vec![1, 3]),
            ("1번이랑 3번 넣어줘", vec![1, 3]),
            ("일번 삼번만", vec![1, 3]),
            ("첫번째랑 세번째 담아줘", vec![1, 3]),
            ("3, 1, 5", vec![1, 3, 5]),
            ("1번부터 3번까지", vec![1, 2, 3]),
            ("3곡만 넣어줘", vec![1, 2, 3]),
            ("응 1번만", vec![1]),
        ] {
            assert_eq!(answer(text), Some(Answer::Only(want)), "{text}");
        }
        assert_eq!(answer("2번 빼고 다 넣어줘"), Some(Answer::Except(vec![2])));
        for text in ["다른 걸로", "다른 거 추천해줘", "다른 곡으로 보여줘", "다시 추천해줘"] {
            assert_eq!(answer(text), Some(Answer::Other), "{text}");
        }
        for text in ["취소", "됐어", "아니", "아니야 취소해줘"] {
            assert_eq!(answer(text), Some(Answer::Cancel), "{text}");
        }
        // 목록이 떠 있어도 다른 명령은 그대로 간다.
        for text in [
            "1번 교향곡 틀어줘", "밤편지 틀어줘", "그만", "멈춰", "넘겨줘", "볼륨 40", "다음 곡", "다시 틀어줘", "신나는 노래 추천해줘",
            "지금 노래 뭐야", "1번 말고 3번", "음", "1번?",
        ] {
            assert_eq!(answer(text), None, "{text}");
        }
    }

    #[test]
    fn places_stay_on_the_list() {
        assert_eq!(Answer::All.places(3), Ok(vec![0, 1, 2]));
        assert_eq!(Answer::Only(vec![1, 3]).places(3), Ok(vec![0, 2]));
        assert_eq!(Answer::Except(vec![2]).places(3), Ok(vec![0, 2]));
        assert!(Answer::Only(vec![4]).places(3).unwrap_err().contains("4번"));
        assert!(Answer::Only(vec![0]).places(3).is_err());
        assert!(Answer::Except(vec![1]).places(1).is_err());
    }

    /// 숫자로 된 곡 이름을 목록 번호로 쪼개 읽지 않는다.
    #[test]
    fn numeric_titles_are_not_list_numbers() {
        for title in ["1004 틀어줘", "2002 틀어줘", "486 틀어줘", "24 틀어줘", "100번 틀어줘"] {
            assert_eq!(answer(title), None, "{title}");
        }
        assert_eq!(answer("1 3 넣어줘"), Some(Answer::Only(vec![1, 3])));
        assert_eq!(answer("10번 틀어줘"), Some(Answer::Only(vec![10])));
    }

    /// 헤이 없이 들린 「음악봇 좋아」로 목록을 통째로 담지 않는다.
    #[test]
    fn a_mumbled_call_needs_a_firm_answer() {
        for (rest, wanted) in [
            ("좋아", false), ("그래", false), ("네", false), ("다", false), ("두 개", false), ("다른 거", false),
            ("다 넣어줘", true), ("1번 3번만", true), ("좋아 담아줘", true), ("취소", true), ("다른 걸로 해줘", true),
        ] {
            let found = answer(rest).unwrap_or_else(|| panic!("{rest}"));
            assert_eq!(firm(rest, &found), wanted, "{rest}");
        }
    }
}
