use super::super::switches::tests::{CHANNEL, GUILD, PERSON, done, hub};
use super::*;
use crate::models::{CsTimeSpan, ProviderKind};

const ME: Key = (1, 2);

fn chosen(id: &str, title: &str, views: Option<u64>) -> Chosen {
    Chosen {
        track: TrackRef {
            provider: ProviderKind::YouTube,
            content_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            title: Some(title.into()),
            artist: Some("가수".into()),
            duration: Some(CsTimeSpan::from_secs_f64(225.0)),
            variant_key: None,
            is_live: false,
        },
        views,
        chart: None,
        when: Some("2026년".into()),
    }
}

fn list(token: &str, songs: usize) -> List {
    List {
        token: token.into(),
        songs: (0..songs).map(|n| chosen(&format!("v{n}"), &format!("노래{n}"), Some(1_230_000))).collect(),
        about: "신나는 곡으로 골랐어요".into(),
        notes: Vec::new(),
        words: "신나는 노래".into(),
        count: songs,
        typed: true,
        shown: Vec::new(),
        chosen: Vec::new(),
        at: None,
        until: Instant::now() + LIST_TTL,
        rounds: 0,
        mention: true,
        busy: false,
    }
}

/// 두 번 눌러도, 버튼과 말이 겹쳐도 한 번만 집는다.
#[test]
fn a_list_is_taken_once() {
    let desk = Desk::default();
    let now = Instant::now();
    assert!(desk.put(ME, list("가", 3)).is_none());
    assert_eq!(desk.claim(ME, Some("가"), now).unwrap().songs.len(), 3);
    assert_eq!(desk.claim(ME, Some("가"), now).unwrap_err(), Miss::Busy);
    assert_eq!(desk.claim(ME, None, now).unwrap_err(), Miss::Busy);
    assert_eq!(desk.choose(ME, "가", vec![0]).unwrap_err(), Miss::Busy);
    // 담지 못했으면 다시 열리고, 담았으면 끝난다.
    desk.release(ME, "가", now);
    assert!(desk.claim(ME, None, now).is_ok());
    desk.finish(ME, "가", now);
    assert_eq!(desk.claim(ME, Some("가"), now).unwrap_err(), Miss::Gone);
    assert!(!desk.waiting(ME));
    // 늦은 대답에는 끝났다고 알려 준다. 「다른 노래 틀어줘」는 새 부탁이다.
    assert!(desk.too_late(ME, &Answer::All) && !desk.too_late(ME, &Answer::Other));
    assert!(!desk.too_late((1, 3), &Answer::All));
}

#[test]
fn only_the_one_who_asked_may_choose() {
    let desk = Desk::default();
    desk.put(ME, list("가", 3));
    assert_eq!(desk.check(ME, "가"), Ok(()));
    assert_eq!(desk.check((1, 3), "가"), Err(Miss::NotYours));
    assert_eq!(desk.check((9, 2), "가"), Err(Miss::NotYours));
    assert_eq!(desk.check(ME, "없음"), Err(Miss::Gone));
    // 새 목록이 앞 목록을 닫는다. 앞 목록의 버튼은 새 목록을 건드리지 못한다.
    assert_eq!(desk.put(ME, list("나", 2)).unwrap().token, "가");
    let now = Instant::now();
    assert_eq!(desk.claim(ME, Some("가"), now).unwrap_err(), Miss::Gone);
    desk.finish(ME, "가", now);
    assert!(!desk.swap(ME, "가") && desk.waiting(ME));
    // 메뉴에는 없는 자리를 보내도 버린다.
    assert_eq!(desk.choose(ME, "나", vec![1, 7, 1, 0]).unwrap().chosen, [0, 1]);
}

/// 답이 없으면 담지 않고 닫는다. 담는 중이면 기다린다.
#[test]
fn silence_closes_the_list() {
    let desk = Desk::default();
    desk.put(ME, list("가", 3));
    let due = desk.until(ME, "가").unwrap();
    assert!(matches!(desk.expire(ME, "가", due - Duration::from_secs(1)), Expiry::Later));
    assert_eq!(desk.claim(ME, None, due).unwrap_err(), Miss::Gone);
    assert!(desk.claim(ME, None, due - Duration::from_secs(1)).is_ok());
    assert!(matches!(desk.expire(ME, "가", due), Expiry::Later));
    assert!(matches!(desk.expire(ME, "가", due + STUCK), Expiry::Closed(_)));
    assert!(matches!(desk.expire(ME, "가", due + STUCK), Expiry::Gone));
    assert_eq!(desk.until(ME, "가"), None);
}

#[test]
fn undo_works_once_and_only_for_the_one_who_added() {
    let desk = Desk::default();
    let now = Instant::now();
    let added = || Added { key: ME, items: vec!["a".into()], mention: true, until: now + UNDO_TTL };
    let token = desk.remember(added());
    assert_eq!(desk.take_added((1, 3), &token, now).unwrap_err(), Miss::NotYours);
    assert_eq!(desk.take_added(ME, &token, now).unwrap().items, ["a"]);
    assert_eq!(desk.take_added(ME, &token, now).unwrap_err(), Miss::Gone);
    let token = desk.remember(added());
    assert_eq!(desk.take_added(ME, &token, now + UNDO_TTL).unwrap_err(), Miss::Gone);
    assert!(undone_text(3, &["가".into(), "나".into()], None).contains("나머지 1곡은"));
    assert!(!undone_text(1, &["가".into()], None).contains("나머지"));
    assert!(undone_text(2, &[], None).contains("뺄 곡이 없어요"));
    assert_eq!(undone_text(1, &[], Some("가")).trim(), "↩ 나오던 「가」 곡을 껐어요.");
    assert!(undone_text(3, &["나".into()], Some("가")).contains("대기열에서도 1곡을 뺐어요. 나머지 1곡은"));
}

/// 곡 이름만 부른 말 — 곡이 아니었으면 글에는 쓰는 법을 답하고, 음성은 곡인지 알기 전의 거절에도 조용하다.
#[test]
fn bare_titles_fail_quietly() {
    for typed in [true, false] {
        assert!(not_a_song(&VoiceError::NotFound("없음".into()), typed));
        // 곡은 찾았는데 담지 못한 것은 알린다.
        assert!(!not_a_song(&VoiceError::Duplicate, typed));
        assert!(!not_a_song(&VoiceError::QueueFull("가득".into()), typed));
    }
    let soon = VoiceError::RateLimited { retry_after_secs: 3 };
    assert!(not_a_song(&soon, false) && !not_a_song(&soon, true));
    assert!(!mention::HOW.contains('\n'));
}

#[test]
fn a_list_shows_views_and_year() {
    let mut shown = list("토큰", 2);
    shown.songs[0] = chosen("abc", "[MV] <@1> **노래** `1`", Some(88_736_113));
    shown.songs[1].views = None;
    shown.songs[1].chart = Some(3);
    shown.notes = vec!["2곡뿐이에요.".into()];
    let text = list_text(2, &shown);
    assert!(
        text.contains("1. [(MV) @1 노래 1](<https://www.youtube.com/watch?v=abc>) · 3:45 · 조회수 8873만 · 2026년\n"),
        "{text}"
    );
    assert!(text.contains("2. [노래1](<https://www.youtube.com/watch?v=v1>) · 3:45 · 인기 차트 3위 · 2026년\n"), "{text}");
    assert!(text.contains("⚠ 2곡뿐이에요.") && !text.contains("<@2>"));
    // 음성으로 부탁했으면 누구 목록인지 적는다.
    shown.mention = false;
    assert!(list_text(2, &shown).contains("<@2> "));
    for (views, want) in [(120_000_000, "1.2억"), (99_999_999, "9999만"), (100_000, "10만"), (9_030, "9,030"), (12, "12")] {
        assert_eq!(views_text(views), want);
    }
}

/// 가장 긴 목록도 디스코드 글자 제한(답장은 1,900자) 안이다.
#[test]
fn the_longest_list_fits_in_one_message() {
    let mut long = list("토큰", MAX_COUNT);
    for song in &mut long.songs {
        song.track.title = Some("아주 긴 제목 ".repeat(30));
        song.when = Some("2018~2019년 게시".into());
    }
    long.about = "가".repeat(60);
    long.notes = vec!["가".repeat(110), "나".repeat(90)];
    let text = list_text(u64::MAX, &long);
    assert!(text.chars().count() <= 1_900, "{}", text.chars().count());
}

#[test]
fn buttons_carry_the_token() {
    let mut shown = list("토큰", 3);
    shown.chosen = vec![0, 2];
    let rows = serde_json::to_value(list_rows(&shown)).unwrap();
    let menu = &rows[0]["components"][0];
    assert_eq!((&menu["custom_id"], &menu["max_values"]), (&json!("mbrc:sel:토큰"), &json!(3)));
    let ticked: Vec<bool> =
        menu["options"].as_array().unwrap().iter().map(|one| one["default"] == json!(true)).collect();
    assert_eq!(ticked, [true, false, true]);
    let labels: Vec<(&str, &str)> = rows[1]["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|button| (button["label"].as_str().unwrap(), button["custom_id"].as_str().unwrap()))
        .collect();
    assert_eq!(labels, [
        ("모두 담기", "mbrc:all:토큰"),
        ("고른 2곡만 담기", "mbrc:some:토큰"),
        ("다른 곡으로", "mbrc:other:토큰"),
        ("취소", "mbrc:no:토큰"),
    ]);
    // 디스코드의 id 는 100자까지.
    assert!(format!("{BUTTON}other:{}", new_token()).len() <= 100);
}

#[test]
fn counts_and_reasons_are_told() {
    assert_eq!(wanted_count(None), (DEFAULT_COUNT, None));
    assert_eq!(wanted_count(Some(3)), (3, None));
    let (count, why) = wanted_count(Some(30));
    assert!(count == MAX_COUNT && why.unwrap().contains("10곡까지"));
    let full = || VoiceError::QueueFull("한 사람이 담을 수 있는 5곡을 다 채웠어요.".into());
    let rule = VoiceError::Blocked("차단 규칙 때문에 담을 수 없어요: 제목 **[나쁜](https://a.b)** ||말||".into());
    assert_eq!(missed_notes(&[(0, rule)]), ["1곡은 못 담았어요: 차단 규칙 때문에 담을 수 없어요: 제목 (나쁜)(https://a.b) 말"]);
    let notes = missed_notes(&[(0, VoiceError::Duplicate), (1, full()), (2, full())]);
    assert_eq!(notes.len(), 2);
    assert!(notes[0].starts_with("1곡은") && notes[1].starts_with("2곡은") && notes[1].contains("5곡을 다"));
}

/// 담는 순간 음성 채널에 없거나 봇이 들어가지 못하면 담지 않고, 목록은 그대로 열어 둔다.
#[tokio::test]
async fn a_failed_confirm_keeps_the_list() {
    let (hub, root) = hub(&[]);
    let hub = Arc::new(hub);
    let key = (GUILD, PERSON);
    for channel in [0, CHANNEL] {
        hub.desk.put(key, list("가", 3));
        let job = JobMeta {
            guild_id: GUILD,
            generation: 0,
            user_id: PERSON,
            channel_id: channel,
            id: "시험".into(),
            rec: Arc::default(),
            chat: Some((1, 2)),
        };
        let session = Arc::new(Session::new(GUILD, 0));
        let turn = Turn { session: &session, job: &job, press: true };
        let claimed = hub.desk.claim(key, None, Instant::now()).unwrap();
        hub.confirm(&turn, claimed, vec![0, 1]).await;
        assert!(hub.desk.claim(key, Some("가"), Instant::now()).is_ok(), "{channel}");
        let player = hub.state.app.player.get_state(GUILD).await;
        assert!(player.current_item.is_none() && player.upcoming.is_empty());
    }
    let hub = Arc::try_unwrap(hub).unwrap_or_else(|_| panic!("허브를 아직 쓰는 중"));
    done(hub, root);
}

/// 말한 것·제목·AI 의 말에 든 서식은 글자로만 보인다.
#[test]
fn markdown_does_not_leak() {
    let text = plain_text("[눌러](https://x.example) **굵게** `코드` ~~줄~~ <@1>");
    assert!(!text.contains(['[', ']', '*', '`', '~', '<', '>']), "{text}");
}
