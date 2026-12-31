//! 「틀어줘」 없이 곡 이름만 부른 말 — 「@음악봇 리제 멜트」, 「헤이 음악봇, 보쿠노코토」.
//!
//! 순수 함수만 있다. 다른 명령·목록 대답을 **모두 본 뒤에** 남은 말만 여기로 온다. 여기서는 인사·감탄·물음처럼
//! 곡 이름일 수 없는 것만 거르고, 정말 곡 이름인지는 AI 추론과 실제 검색 결과가 가린다
//! ([`crate::song_infer::SongAsk::bare`]).

use super::intent;
use super::picking::{self, Pick};
use regex::Regex;
use std::sync::LazyLock;

/// 곡 이름만 부른 말.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    /// 한 곡. 가수나 분위기만 말한 것도 「틀어줘」처럼 한 곡이다.
    Song(String),
    /// 「미쿠 2026 노래 5곡」 — 개수를 말했다.
    Several(Pick),
}

/// 곡 이름으로 볼 글의 (낱말 수, 글자 수) 한도. 음성은 옆 사람과의 대화일 수 있어 짧은 말만 받는다.
const TYPED_LIMIT: (usize, usize) = (14, 80);
const SPOKEN_LIMIT: (usize, usize) = (6, 24);

/// 이 말뿐이면 곡 이름이 아니다. 실제 곡명이기도 한 말(「안녕」, 「고마워」)은 가수나 「노래」를 붙였을 때만 곡이다.
const SMALL_TALK: &[&str] = &[
    // 인사
    "안녕", "안녕하세요", "안녕하세용", "안뇽", "하이", "하이요", "헬로", "헬로우", "방가", "반가워", "반가워요", "반갑습니다",
    "잘자", "잘자요", "굿나잇", "굿모닝", "좋은아침", "좋은아침이야", "잘가", "잘있어", "바이", "바이바이", "빠이", "다녀올게", "다녀왔어",
    "hi", "hello", "hey", "bye", "gm", "gn",
    // 고마움·미안함·칭찬·애정
    "고마워", "고마워요", "고맙다", "고맙습니다", "감사", "감사해요", "감사합니다", "땡큐", "쌩큐", "thanks", "thankyou", "thx", "ty",
    "미안", "미안해", "미안해요", "죄송", "죄송해요", "죄송합니다", "수고", "수고해", "수고했어", "수고하셨습니다", "고생했어",
    "잘했어", "잘했다", "잘한다", "잘하네", "최고", "최고야", "최고다", "굿", "good", "nice", "나이스", "사랑해", "사랑해요",
    "좋아", "좋아해", "좋다", "좋네", "좋네요", "좋아요", "좋은데", "좋더라", "멋져", "멋지다", "대박", "대단해", "대단하다", "똑똑하네", "똑똑해",
    "귀여워", "귀엽다", "귀엽네", "예쁘다", "신기하다", "신기하네", "쩐다", "쩔어", "미쳤다", "미쳤네",
    // 감탄·대꾸·군말
    "야", "아", "어", "오", "음", "엥", "헐", "헉", "와", "우와", "와우", "아하", "오호", "응", "웅", "네", "넵", "넹", "예", "그래", "그래그래",
    "아니", "아니야", "아니요", "아냐", "맞아", "맞아요", "맞다", "그치", "그렇지", "인정", "ok", "okay", "오케이", "오키", "yes", "no", "lol",
    "진짜", "정말", "레알", "ㄹㅇ", "아이고", "에휴", "아이씨", "젠장", "제발", "여보세요", "저기", "저기요", "있잖아", "근데", "그냥", "아무튼", "잠깐", "잠깐만", "잠시만",
    // 봇 이야기
    "바보", "바보야", "멍청이", "멍청아", "멍청하네", "똥", "똥봇", "음악봇", "봇", "봇아", "너", "넌", "니가", "네가", "쓸모없네", "별로", "별로야", "별로네",
    "이상해", "이상하네", "이상하다", "고장", "고장났어", "고장났네", "느려", "느리네", "시끄러워", "시끄럽다", "조용히", "조용히해", "조용히해줘", "닥쳐", "꺼져", "나가", "나가줘",
    "들어와", "들어와줘", "이리와", "일해", "일어나", "도와줘", "살려줘", "해줘", "부탁해", "테스트", "test", "뭐해", "뭐하니", "왜", "뭐", "뭐야", "누구", "누구야",
    "왜이래", "왜저래", "왜그래", "심심해", "심심하다", "배고파", "배고프다", "졸려", "졸리다", "피곤해", "피곤하다",
    // 음악 이야기지만 무슨 곡인지 없는 말
    "노래", "음악", "곡", "노래좀", "음악좀", "뮤직", "music", "노래방", "신청", "신청곡", "추천", "재생", "대기열", "큐", "이거", "그거", "저거", "이것", "그것", "다른거", "다른노래",
    "노래좋다", "노래좋네", "음악좋다", "음악좋네", "선곡좋다", "선곡좋네", "선곡굿",
];

fn squeeze(text: &str) -> String {
    intent::name_key(text)
}

/// 「ㅋㅋㅋ」, 「ㅠㅠ」, 「ㄱㅅ」, 「ㅇㅇ」, 「하하하」.
fn is_noise(word: &str) -> bool {
    word.chars().all(|c| matches!(c, 'ㄱ'..='ㅣ'))
        || (word.chars().count() >= 2 && word.chars().all(|c| matches!(c, '하' | '히' | '헤' | '호' | '크' | '큭')))
}

/// 묻는 말·봇에게 하는 말. 곡 이름에도 있는 꼴(「너의 의미」, 「뭐라고」)은 남긴다 — 남은 것은 AI 가 가린다.
fn is_talk(text: &str, joined: &str) -> bool {
    static ASKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?:할\s*줄\s*알아요?|할\s*수\s*있어요?|뭐\s*할\s*수\s*있\S*|뭐(?:야|예요|에요|임|냐|니|지|죠|하냐|하니|해요|하는\s*거야|하고\s*있\S*)|누구(?:야|예요|세요|니|냐)|몇\s*(?:시|살|명|곡|개)(?:야|이야|예요|이에요|지|니|냐)|어디(?:야|에\s*있어|예요|니|냐)|언제(?:야|예요|와|해)|어때요?|있나요?|없나요?|되나요?|되냐|되니|습니까|먹지)$",
        )
        .expect("묻는 말 정규식")
    });
    static WANTS: LazyLock<Regex> = LazyLock::new(|| {
        // 음악봇이 할 수 없거나 다른 명령인 부탁.
        Regex::new(r"(?:(?:불러|알려|보여|가르쳐|도와|나가|들어와|설명해|고쳐|바꿔|지워|빼|꺼|켜)\s*(?:줘|줘요|주세요|봐|줄래)|해\s*(?:주세요|줄래)|하지\s*마|시끄러워|조용히\s*해)$")
            .expect("부탁 정규식")
    });
    static ABOUT_BOT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:너|얘|쟤|(?:이|저|우리)?\s?(?:음악\s?)?봇(?:은|이|아|도)?)\s.*(?:다|네|네요|냐|니|야|해|돼|어|아|지|음|임|듯)$").expect("봇 이야기 정규식")
    });
    static THIS_SONG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:노래|음악|선곡|곡)(?:이|가|은|는|도|들)?\s*(?:진짜|정말|너무|왜|좀|다|참|완전|개|안)*\s*(?:좋다|좋네요?|좋아요?|좋은데|좋더라|별로\S*|나와|나온다|안\s*나와|안\s*나오\S*|끊겨|끊긴다|이상\S*|시끄럽\S*|크다|작다|커|작아|미쳤\S*)$").expect("곡 이야기 정규식"));
    ASKS.is_match(text) || WANTS.is_match(text) || ABOUT_BOT.is_match(text) || THIS_SONG.is_match(text) || joined.ends_with("ㅋㅋ") || joined.ends_with("ㅠㅠ")
}

/// 명령 동사가 없는 말 → 곡 이름. `typed` 는 채팅에 쓴 글.
///
/// 다른 명령(묻기·넘기기·볼륨·추천·목소리 켜고 끄기)과 목록 대답이면 `None` — 규칙이 이미 뜻을 안 말이다.
pub fn read(text: &str, typed: bool) -> Option<Named> {
    let text = text.trim();
    if text.is_empty() || !intent::without_verb(text) || intent::is_voice_switch(text) {
        return None;
    }
    // 목록에 하는 대답은 목록이 없어도 곡 이름이 아니다. 「486」처럼 세 자리가 넘는 수는 번호일 수 없다.
    let number = text.chars().count() > 2 && text.chars().all(|c| c.is_ascii_digit());
    if !number && picking::answer(text).is_some() {
        return None;
    }
    // 주소에 말을 덧붙인 글은 무슨 뜻인지 모른다.
    if text.contains("://") || text.split_whitespace().any(crate::media::resolver::can_resolve) {
        return None;
    }
    // 음성에서 말이 이어지면(「보쿠노코토. 아니 그게 아니라」) 대화다.
    static NEXT_SENTENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[가-힣]\s*[.。…]+\s*[^\s.。…]").expect("다음 문장 정규식"));
    if !typed && NEXT_SENTENCE.is_match(text) {
        return None;
    }
    let title = title_part(text);
    let joined = squeeze(&title);
    let letters = joined.chars().count();
    let words: Vec<String> = title.split_whitespace().map(squeeze).filter(|word| !word.is_empty()).collect();
    let (most_words, most_letters) = if typed { TYPED_LIMIT } else { SPOKEN_LIMIT };
    if letters < 2 || letters > most_letters || words.len() > most_words {
        return None;
    }
    // 「40」만으로는 볼륨인지 번호인지 모른다.
    if letters < 3 && joined.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let small = |word: &str| is_noise(word) || SMALL_TALK.contains(&word);
    // 「안녕 고마워」, 「야 ㅋㅋ」도 아니다.
    if small(&joined) || (words.iter().all(|word| small(word)) && !names_a_song(&words)) {
        return None;
    }
    if picking::points_at_a_song(&title) || is_talk(&title, &joined) {
        return None;
    }
    if let Some(pick) = picking::several(&title, false) {
        return Some(Named::Several(pick));
    }
    Some(Named::Song(title))
}

/// 「안녕 노래」 — 인사말이지만 「노래」를 붙여 곡이라고 말했다.
fn names_a_song(words: &[String]) -> bool {
    words.len() >= 2
        && words.last().is_some_and(|word| ["노래", "곡"].contains(&word.as_str()))
        && words[..words.len() - 1].iter().any(|word| ["안녕", "고마워", "사랑해", "미안해", "좋아", "좋아해", "잘가", "잘자", "바보", "좋은아침", "심심해"].contains(&word.as_str()))
}

/// 곡 이름 앞뒤의 부탁 말과 문장부호를 뗀다 — 「신청곡 멜트」, 「멜트 부탁해」, 「멜트 바로」.
fn title_part(text: &str) -> String {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:신청곡?|노래\s*신청|곡\s*신청)[\s:,.]+").expect("신청 정규식"));
    static TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\s,.]+(?:부탁(?:해|해요|드려요|드립니다|합니다|이요)?|신청(?:이요|합니다|해요|할게요?)?|좀|제발|플리즈|please|ㄱㄱ+|고고|ㅂㅌ)$").expect("부탁 말 정규식")
    });
    let trim = |text: &str| {
        text.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '(' | ')' | '\'' | '"' | '&')).to_string()
    };
    let mut title = trim(text.trim());
    title = trim(&HEAD.replace(&title, ""));
    title = trim(&TAIL.replace(&title, ""));
    // 지금 곡을 끊지 않는다 — 「바로」를 붙여도 대기열에 담는다.
    if let Some(rest) = intent::strip_now(&title).filter(|rest| !rest.is_empty()) {
        title = trim(&rest);
    }
    title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(intent::MAX_QUERY_CHARS).collect()
}

/// 가수·분위기·시기로 범위만 말했나 — 「미쿠 노래」, 「신나는 노래」. AI 가 고른 곡의 제목이 말과 같을 수 없다.
pub fn is_range(text: &str) -> bool {
    picking::is_range(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(text: &str) -> Option<Named> {
        Some(Named::Song(text.into()))
    }

    #[test]
    fn titles_without_a_verb() {
        for text in [
            "리제 멜트", "보쿠노코토", "아이유 밤편지", "멜트", "밤편지", "Bad Apple", "僕のこと", "사건의 지평선", "벚꽃 엔딩", "너의 의미",
            "헤어지자 말해요", "좋니", "벌써 12시", "폴킴 안녕", "안녕 노래", "아이유 좋은 날", "사랑했나봐", "그대라는 사치", "바로 너", "AC/DC Thunderstruck", "486",
            // 가수·분위기만 말한 것도 한 곡.
            "미쿠 노래", "신나는 노래", "비 오는 날 듣기 좋은 노래", "아이유",
        ] {
            assert_eq!(read(text, true), song(text), "{text}");
        }
        for text in ["보쿠노코토", "리제 멜트", "미세스 그린 애플 보쿠노코토", "미쿠 노래"] {
            assert_eq!(read(text, false), song(text), "음성: {text}");
        }
        for (text, title) in [
            ("리제 멜트.", "리제 멜트"),
            ("멜트 부탁해", "멜트"),
            ("신청곡: 아이유 밤편지", "아이유 밤편지"),
            ("밤편지 좀", "밤편지"),
            // 바로 끊고 틀지 않는다.
            ("밤편지 지금 바로", "밤편지"),
        ] {
            assert_eq!(read(text, true), song(title), "{text}");
        }
    }

    #[test]
    fn a_count_asks_for_that_many() {
        for (text, words, count) in [("미쿠 2026 노래 5곡", "미쿠 2026 노래", 5), ("신나는 노래 세 곡", "신나는 노래", 3), ("아이유 3곡", "아이유", 3)] {
            let Some(Named::Several(pick)) = read(text, true) else { panic!("{text}") };
            assert_eq!((pick.words.as_str(), pick.count, pick.ask), (words, Some(count), false), "{text}");
            assert!(pick.whole.is_none(), "{text}");
        }
        // 곡 이름일 수도 있으면 그 말을 남겨 AI 가 가린다.
        let Some(Named::Several(pick)) = read("별 다섯 개", true) else { panic!() };
        assert_eq!(pick.whole.as_deref(), Some("별 다섯 개"));
        // 연도는 개수가 아니다.
        assert_eq!(read("미쿠 2026 노래", true), song("미쿠 2026 노래"));
    }

    #[test]
    fn commands_and_answers_come_first() {
        for text in [
            "멈춰", "그만", "넘겨줘", "스킵", "다음 곡", "다음 노래 뭐야", "지금 노래 뭐야", "이거 무슨 노래야", "볼륨 40", "소리 줄여줘", "다시 틀어줘", "계속 틀어줘",
            "목소리 꺼줘", "목소리로 대답 켜줘", "목소리 켜져 있어", "신나는 노래 추천해줘", "일본 노래 추천", "미쿠 노래 3곡 담아줘", "리제 멜트 틀어줘", "틀어줘",
            // 목록에 하는 대답 — 목록이 없을 때도 곡 이름은 아니다.
            "1번 3번", "1번 3번만", "응", "다 넣어줘", "다른 걸로", "취소",
            "밤편지 말고", "틀지 마", "https://youtu.be/dQw4w9WgXcQ 이거 웃기다", "이 노래", "아까 그 노래",
        ] {
            for typed in [true, false] {
                assert_eq!(read(text, typed), None, "{text}");
            }
        }
    }

    #[test]
    fn chatter_is_not_a_title() {
        for text in [
            "", "안녕", "안녕!", "안녕하세요", "ㅋㅋ", "ㅋㅋㅋㅋㅋ", "ㅠㅠ", "하하하", "고마워", "고마워~", "야", "야 ㅋㅋ", "안녕 고마워", "사랑해", "너 뭐 할 줄 알아", "너 뭐 할 줄 알아?",
            "넌 누구야", "너 바보야", "너 진짜 똑똑하네", "이 봇 좋다", "음악봇 좋네", "좋더라", "노래 좋다", "노래가 안 나와", "노래 불러줘", "도와줘", "조용히 해", "뭐해", "심심해", "배고프다",
            "오늘 뭐 먹지", "지금 몇 시야", "밤편지 알아?", "테스트", "40", "노래", "그거 진짜 웃기다ㅋㅋ",
        ] {
            for typed in [true, false] {
                assert_eq!(read(text, typed), None, "{text}");
            }
        }
    }

    /// 음성은 짧은 말만 — 길거나 문장이 이어지면 옆 사람과의 대화다.
    #[test]
    fn long_speech_is_a_conversation() {
        for text in ["보쿠노코토. 아니 그게 아니라", "어제 내가 말했던 그 식당 진짜 맛있었거든", "그래서 내가 어제 친구랑 게임을 했는데 말이지"] {
            assert_eq!(read(text, false), None, "{text}");
        }
        assert!(read("Mrs. GREEN APPLE 僕のこと", false).is_some());
    }

    /// 규칙이 가르지 못하는 말은 AI 와 검색 결과가 가린다 — 여기서는 지나간다.
    #[test]
    fn the_rest_is_left_to_the_model() {
        assert!(read("오늘 날씨 좋다", true).is_some());
        assert!(read("내일 비 온대", true).is_some());
    }
}
