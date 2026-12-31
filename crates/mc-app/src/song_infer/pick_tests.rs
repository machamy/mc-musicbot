use super::super::tests::hit;
use super::*;
use std::sync::{Arc, Mutex};

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn today() -> NaiveDate {
    day(2026, 12, 26)
}

fn scope(text: &str) -> Scope {
    Scope::read(text, today())
}

fn span_of(text: &str) -> Option<(NaiveDate, NaiveDate)> {
    scope(text).period.map(|period| (period.from, period.to))
}

#[test]
fn years_and_periods() {
    let year = |y: i32| Some((day(y, 1, 1), day(y, 12, 31)));
    let this = Some((day(2026, 1, 1), today()));
    for (text, want) in [
        ("미쿠 2026노래", this),
        ("미쿠 2026 노래", this),
        ("2026년에 나온 노래", this),
        ("올해 나온 노래", this),
        ("26년 노래", this),
        ("이천이십육년 노래", this),
        ("이천이십육 노래", this),
        ("작년 노래", year(2025)),
        ("재작년 노래", year(2024)),
        ("3년 전 노래", year(2023)),
        ("98년 노래", year(1998)),
        ("2010년대 노래", Some((day(2010, 1, 1), day(2019, 12, 31)))),
        ("90년대 노래", Some((day(1990, 1, 1), day(1999, 12, 31)))),
        ("구십년대 노래", Some((day(1990, 1, 1), day(1999, 12, 31)))),
        ("지난 98년에 나온 노래", Some((day(1998, 1, 1), day(1998, 12, 31)))),
        ("지난 24년 노래", Some((day(2024, 1, 1), day(2024, 12, 31)))),
        ("가요 98년 노래", Some((day(1998, 1, 1), day(1998, 12, 31)))),
        ("2천년대 노래", Some((day(2000, 1, 1), day(2009, 12, 31)))),
        ("최근 3년 노래", Some((day(2023, 12, 27), day(2026, 12, 26)))),
        ("최근 삼년 동안 나온 노래", Some((day(2023, 12, 27), day(2026, 12, 26)))),
        ("2000년대 발라드", Some((day(2000, 1, 1), day(2009, 12, 31)))),
        ("2020년부터 2023년까지 나온 노래", Some((day(2020, 1, 1), day(2023, 12, 31)))),
        ("2020~2023 노래", Some((day(2020, 1, 1), day(2023, 12, 31)))),
        ("2022년 이후 노래", Some((day(2022, 1, 1), today()))),
        ("최신 노래", Some((day(2025, 12, 26), today()))),
        ("아이유 신곡", Some((day(2025, 12, 26), today()))),
        ("옛날 노래", Some((day(1900, 1, 1), day(2016, 12, 31)))),
        // 숫자가 있어도 때가 아니다.
        ("24시간이 모자라", None),
        ("1004", None),
        ("신나는 노래", None),
        ("98년생 가수", None),
        ("이천 노래", None),
    ] {
        assert_eq!(span_of(text), want, "{text}");
    }
    assert_eq!(scope("미쿠 2026노래").period.unwrap().label, "2026년");
    // 앞으로 올 해는 비어 있는 채로 둔다 — 다른 해로 바꾸지 않는다.
    assert_eq!(span_of("2030년 노래"), Some((day(2030, 1, 1), day(2030, 12, 31))));
}

#[test]
fn leanings() {
    let read = |text: &str| {
        let scope = scope(text);
        (scope.recent, scope.popular, scope.random, scope.period.is_some())
    };
    // 오너의 예 — 「최신꺼 위주」는 꼭 지킬 시기가 아니라 무게다.
    assert_eq!(read("최신꺼 위주 미쿠 인기곡 랜덤으로"), (true, true, true, false));
    assert_eq!(read("요즘 인기곡"), (true, true, false, false));
    assert_eq!(read("유명한 일본 노래"), (false, true, false, false));
    assert_eq!(read("비 오는 날 듣기 좋은 노래"), (false, false, false, false));
    assert_eq!(read("최신 노래"), (true, false, false, true));
    // 「안 유명한」, 「숨은 명곡」은 인기곡을 달라는 말이 아니다.
    for text in ["안 유명한 노래", "숨은 명곡", "유명하지 않은 일본 노래", "덜 알려진 미쿠 노래"] {
        assert!(scope(text).hidden && !scope(text).popular, "{text}");
    }
    assert!(!scope("유명한 노래").hidden && !scope("무서운 노래").hidden);
}

#[test]
fn unknown_songs_are_below_the_floor() {
    let at = |days: i64| Some(today().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - days * 86_400);
    for (views, days, want) in [
        (Some(5_000), at(100), false),
        (Some(10_000), at(3), false),
        (Some(99_999), at(100), false),
        (Some(100_000), at(3_000), true),
        // 막 나온 곡은 하루 조회수도 보되 절반까지만 낮춘다.
        (Some(60_000), at(7), true),
        (Some(60_000), at(20), false),
        (Some(40_000), at(1), false),
        (Some(60_000), None, false),
        (None, at(3), false),
    ] {
        assert_eq!(heard_enough(views, days, today()), want, "{views:?}");
    }
}

/// 상황을 말한 것과 다른 버전을 달라는 것은 다르다.
#[test]
fn situations_are_not_versions() {
    for words in ["노래방에서 부르기 좋은 노래", "작업용 노래", "아이유가 부른 노래", "피아노 곡", "연속으로 들을 노래"] {
        assert_eq!(asked_versions(words), Wants::default(), "{words}");
    }
    assert!(asked_versions("미쿠 커버곡").cover);
    assert!(asked_versions("발라드 모음").long);
    assert!(asked_versions("아이유 라이브").live);
}

#[test]
fn new_songs_beat_old_views_only_when_asked() {
    let at = |days: i64| Some(today().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - days * 86_400);
    let (old, new) = ((Some(30_000_000), at(3650)), (Some(1_000_000), at(60)));
    let heat = |song: (Option<u64>, Option<i64>), recent| heat(song.0, song.1, recent, today());
    assert!(heat(new, true) > heat(old, true));
    assert!(heat(old, false) > heat(new, false));
    // 언제 올라왔는지 모르면 새 곡으로 치지 않는다.
    assert!(heat((Some(1_000_000), None), true) < heat(new, true));
}

#[test]
fn a_song_must_have_come_out_first_in_the_period() {
    let period = scope("2026년 노래").period.unwrap();
    let inside = Span::day(day(2026, 5, 1));
    let before = Span::day(day(2007, 12, 7));
    let straddling = Span { from: day(2025, 12, 1), to: day(2026, 1, 20) };
    let after = Span::day(day(2027, 1, 2));
    for (seen, want) in [
        (vec![inside], true),
        // 옛 곡을 올해 다시 올렸다.
        (vec![inside, before], false),
        // 언제인지 가를 수 없는 증거가 섞였다 — 확인된 것이 아니다.
        (vec![inside, straddling], false),
        (vec![straddling], false),
        (vec![], false),
        (vec![after], false),
        // 음원 공개일은 그해, 영상은 나중에.
        (vec![inside, after], true),
    ] {
        assert_eq!(first_out(&period, &seen), want, "{seen:?}");
    }
}

/// 유튜브는 내림해서 적는다 — 「1년 전」은 1년에서 2년 사이다.
#[test]
fn rough_dates_cover_the_real_one() {
    let at = |days: u64| {
        let told = today().checked_sub_days(Days::new(days)).unwrap();
        upload_span(told.and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp(), today()).unwrap()
    };
    assert!(at(365).from <= day(2024, 12, 27) && at(365).to < day(2026, 1, 1));
    assert!(at(210).from <= day(2026, 4, 30) && at(210).to >= day(2026, 5, 30));
    assert!(at(1).from <= day(2026, 12, 24));
}

fn curated(songs: &[(&str, &str)]) -> Curated {
    Curated {
        kind: CuratedKind::Songs,
        singer: String::new(),
        singer_names: Vec::new(),
        voice_synth: false,
        charts: Vec::new(),
        searches: Vec::new(),
        songs: songs.iter().map(|(title, artist)| Idea { title: title.to_string(), artist: artist.to_string() }).collect(),
        about: "골랐어요".into(),
    }
}

fn miku() -> Curated {
    Curated {
        singer: "初音ミク".into(),
        singer_names: vec!["Hatsune Miku".into(), "하츠네 미쿠".into()],
        voice_synth: true,
        ..curated(&[])
    }
}

/// 제목이 어느 표기로 적혀 있어도 그 목소리의 곡으로 본다.
#[test]
fn the_voice_is_found_in_any_spelling() {
    for title in ["새노래 / 누구 feat.初音ミク", "Someone - New Song ft. Hatsune Miku", "누구 - 새노래 (feat. 하츠네 미쿠)"] {
        assert!(miku().sung_here(&song("a", title, "누구", 1, 1).track), "{title}");
    }
    assert!(!miku().sung_here(&song("a", "누구 - 새노래 feat. 重音テト", "누구", 1, 1).track));
}

/// 정해진 답을 주는 Claude — 거르기는 보여 준 것을 모두 맞다고 한다(`refuse` 가 든 줄만 뺀다).
struct Brain {
    curated: Result<Curated, String>,
    refuse: &'static str,
    lines: Mutex<Vec<String>>,
}

impl super::super::SongBrain for Brain {
    fn plan<'a>(&'a self, _: &'a super::super::SongAsk) -> BoxFuture<'a, Result<(super::super::Plan, Usage), String>> {
        Box::pin(async { Err("한 곡 찾기는 부르지 않는다".into()) })
    }
    fn choose<'a>(
        &'a self,
        _: &'a super::super::SongAsk,
        _: &'a super::super::Plan,
        _: &'a [String],
    ) -> BoxFuture<'a, Result<(super::super::Choice, Usage), String>> {
        Box::pin(async { Err("한 곡 찾기는 부르지 않는다".into()) })
    }
    fn guess<'a>(
        &'a self,
        _: &'a super::super::SongAsk,
    ) -> BoxFuture<'a, Result<(Vec<super::super::Guess>, Usage), String>> {
        Box::pin(async { Err("한 곡 찾기는 부르지 않는다".into()) })
    }
    fn curate<'a>(&'a self, _: &'a Want, _: &'a Around) -> BoxFuture<'a, Result<(Curated, Usage), String>> {
        Box::pin(async move { self.curated.clone().map(|curated| (curated, Usage { input: 1500, output: 400 })) })
    }
    fn judge<'a>(
        &'a self,
        _: &'a Want,
        _: &'a Curated,
        lines: &'a [String],
        _: usize,
    ) -> BoxFuture<'a, Result<(Vec<Fit>, Usage), String>> {
        Box::pin(async move {
            *self.lines.lock().unwrap() = lines.to_vec();
            let fits = lines
                .iter()
                .enumerate()
                .filter(|(_, line)| self.refuse.is_empty() || !line.contains(self.refuse))
                // 시험 영상 제목은 모두 「곡 / 작곡가 feat. 가수」 꼴이다.
                .map(|(index, line)| {
                    let title = line.split(" / ").next().unwrap_or("").to_string();
                    let by = line.split("채널: ").nth(1).unwrap_or("").split([' ', '|']).next().unwrap_or("").to_string();
                    Fit { index, title, by }
                })
                .collect();
            Ok((fits, Usage { input: 2000, output: 300 }))
        })
    }
}

/// 가짜 유튜브 — 검색어마다 결과. 없는 검색어는 빈 목록.
#[derive(Default)]
struct Tube {
    wide: Vec<SearchHit>,
    found: HashMap<String, Vec<SearchHit>>,
    dates: HashMap<String, VideoDates>,
    charts: HashMap<String, Vec<TrackRef>>,
    barred: Vec<&'static str>,
    calls: Mutex<Vec<Find>>,
    asked_dates: Mutex<Vec<String>>,
    /// 날짜를 물어도 답이 없다.
    silent: bool,
}

impl Sources for Tube {
    fn find<'a>(&'a self, find: &'a Find) -> BoxFuture<'a, Vec<SearchHit>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(find.clone());
            match self.found.get(&find.query) {
                Some(hits) => hits.clone(),
                None if find.count == WIDE => self.wide.clone(),
                None => Vec::new(),
            }
        })
    }
    fn dates<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, HashMap<String, VideoDates>> {
        Box::pin(async move {
            self.asked_dates.lock().unwrap().extend(ids.iter().cloned());
            if self.silent {
                return HashMap::new();
            }
            // 따로 정하지 않은 영상은 검색에 나온 게시일이 정확한 날짜다.
            let listed = |id: &String| {
                let hit = self.wide.iter().chain(self.found.values().flatten()).find(|hit| hit.track.content_id == *id)?;
                Some(VideoDates { upload: Some(day_of(hit.published?)?), ..VideoDates::default() })
            };
            ids.iter().filter_map(|id| Some((id.clone(), self.dates.get(id).copied().or_else(|| listed(id))?))).collect()
        })
    }
    fn chart<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Vec<TrackRef>> {
        Box::pin(async move { self.charts.get(name).cloned().unwrap_or_default() })
    }
    fn barred(&self, track: &TrackRef) -> bool {
        self.barred.contains(&track.content_id.as_str())
    }
}

/// `days` 일 전에 올라온 노래.
fn song(id: &str, title: &str, channel: &str, views: u64, days: i64) -> SearchHit {
    let at = today().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp() - days * 86_400;
    SearchHit { published: Some(at), ..hit(id, title, channel, 200.0, views, true) }
}

fn want(words: &str, count: usize) -> Want {
    Want {
        words: words.into(),
        count,
        whole: None,
        typed: true,
        scope: scope(words),
        today: today(),
    }
}

fn around() -> Around {
    Around { max_minutes: 10, ..Around::default() }
}

async fn run(want: &Want, curated: Result<Curated, String>, around: &Around, tube: &Tube) -> (Picked, Notes) {
    let brain = Arc::new(Brain { curated, refuse: "사람 커버", lines: Mutex::default() });
    let infer = SongInfer::with_brain(brain, Duration::from_secs(5));
    infer.pick(want, around, tube, Instant::now() + Duration::from_secs(5)).await
}

fn ids(picked: &Picked) -> Vec<&str> {
    match picked {
        Picked::Songs { songs, .. } => songs.iter().map(|song| song.track.content_id.as_str()).collect(),
        other => panic!("{other:?}"),
    }
}

fn short(picked: &Picked) -> Option<&str> {
    match picked {
        Picked::Songs { short, .. } => short.as_deref(),
        other => panic!("{other:?}"),
    }
}

/// 분위기 부탁 — Claude 가 떠올린 곡 중 유튜브에 실제로 있는 것만. 커버만 나오면 그 곡은 버린다.
#[tokio::test]
async fn only_songs_found_on_youtube() {
    let songs = curated(&[("맑은 날", "가수하나"), ("지어낸 곡", "없는가수"), ("커버뿐", "가수둘"), ("흐린 날", "가수셋")]);
    let mut tube = Tube::default();
    tube.found.insert("맑은 날 가수하나".into(), vec![song("a", "가수하나 - 맑은 날 MV", "가수하나", 900_000, 900)]);
    tube.found.insert("지어낸 곡 없는가수".into(), vec![song("x", "다른노래 - 다른가수 MV", "다른가수", 9_000_000, 900)]);
    tube.found.insert("커버뿐 가수둘".into(), vec![song("c", "커버뿐 - 가수둘 (cover)", "아무개", 1000, 900)]);
    tube.found.insert("흐린 날 가수셋".into(), vec![song("d", "가수셋 - 흐린 날 MV", "가수셋", 200_000, 900)]);
    let (picked, notes) = run(&want("비 오는 날 듣기 좋은 노래", 3), Ok(songs), &around(), &tube).await;
    assert_eq!(ids(&picked), ["a", "d"]);
    assert!(short(&picked).unwrap().contains("2곡만"));
    assert!(!notes.line().contains("맑은"), "로그에 곡 이름을 남기지 않는다");
}

/// 최근에 튼 곡(다른 영상이어도), 대기열, 이미 보여 준 곡, 막은 곡은 고르지 않는다. 한 가수가 몰리지 않는다.
#[tokio::test]
async fn avoids_what_was_just_played() {
    let songs = curated(&[("첫눈", "가"), ("둘째곡", "가수나"), ("셋째곡", "가수나"), ("넷째곡", "가수나"), ("막힌곡", "가수다"), ("다섯째", "가수라")]);
    let mut tube = Tube { barred: vec!["blocked"], ..Tube::default() };
    for (id, title, by) in [
        ("n2", "둘째곡", "가수나"),
        ("n3", "셋째곡", "가수나"),
        ("n4", "넷째곡", "가수나"),
        ("blocked", "막힌곡", "가수다"),
        ("r1", "다섯째", "가수라"),
    ] {
        tube.found.insert(format!("{title} {by}"), vec![song(id, &format!("{by} - {title} MV"), by, 500_000, 900)]);
    }
    let around = Around {
        recent: vec![song("old", "가수라 - 다섯째 (Live Clip)", "딴채널", 1, 1).track],
        ..around()
    };
    let (picked, _) = run(&want("신나는 노래", 4), Ok(songs), &around, &tube).await;
    // 「가수나」는 많아야 두 곡, 「다섯째」는 다른 영상으로 이미 틀었다.
    assert_eq!(ids(&picked), ["n2", "n3"]);
}

/// 「미쿠 2026 노래」 — 올해 처음 나온 곡만. 옛 곡을 올해 다시 올린 것, 날짜를 모르는 것, 사람이 부른 것은 뺀다.
#[tokio::test]
async fn a_year_means_first_released_that_year() {
    let by = |title: &str| format!("{title} / 초음 feat.初音ミク");
    let mut tube = Tube {
        wide: vec![
            song("new1", &by("새노래"), "작곡가A", 9_000_000, 200),
            song("again", &by("옛노래"), "작곡가B", 8_000_000, 100),
            song("human", "사람 커버 / 初音ミク", "가수C", 7_000_000, 90),
            // 자동 생성 음원 — 검색 화면에 날짜가 없다.
            SearchHit { published: None, ..song("topic", &by("음원곡"), "작곡가D", 6_000_000, 0) },
            SearchHit { published: None, ..song("unknown", &by("모르는곡"), "작곡가E", 5_000_000, 0) },
            song("lastyear", &by("작년노래"), "작곡가F", 99_000_000, 400),
            song("other", "딴사람 노래 MV", "딴가수", 99_000_000, 50),
        ],
        ..Tube::default()
    };
    for (title, by_whom, others) in [
        ("새노래", "작곡가A", vec![song("new1", &by("새노래"), "작곡가A", 1, 200)]),
        ("옛노래", "작곡가B", vec![song("b0", &by("옛노래"), "작곡가B", 1, 4000)]),
        ("음원곡", "작곡가D", vec![song("topic2", "다른 것", "누구", 1, 10)]),
        ("모르는곡", "작곡가E", vec![song("e2", "다른 것", "누구", 1, 10)]),
    ] {
        tube.found.insert(format!("{title} {by_whom}"), others);
    }
    tube.dates.insert(
        "topic".into(),
        VideoDates { upload: Some(day(2026, 3, 2)), release: Some(day(2026, 3, 1)), release_year: Some(2026), ..VideoDates::default() },
    );
    let (picked, notes) = run(&want("미쿠 2026 노래", 5), Ok(miku()), &around(), &tube).await;
    let mut got = ids(&picked);
    got.sort();
    assert_eq!(got, ["new1", "topic"]);
    assert!(short(&picked).unwrap().contains("2026년에 처음 나온 곡으로 확인된 것이 2곡뿐"));
    assert_eq!(notes.unproven, 2);
    let calls = tube.calls.lock().unwrap();
    assert!(calls.contains(&Find { query: "初音ミク".into(), count: WIDE, by_views: true, this_year: true }));
    assert!(calls.len() <= MAX_FINDS);
    // 어림값으로 분명해 보여도 정확한 날짜를 묻고, 답이 없으면 넣지 않는다.
    assert!(tube.asked_dates.lock().unwrap().contains(&"new1".to_string()));
    drop(calls);
    tube.silent = true;
    let (picked, _) = run(&want("미쿠 2026 노래", 5), Ok(miku()), &around(), &tube).await;
    assert!(matches!(picked, Picked::Nothing(_)), "{picked:?}");
}

/// `(id, 조회수)` 마다 올해 나온 곡 하나. 처음 나온 때를 확인할 검색 결과도 같이 만든다.
fn this_year(songs: &[(&str, u64)], singer: &str) -> Tube {
    let make = |id: &str, views| song(id, &format!("{id}곡 / {id}님 feat.{singer}"), &format!("{id}님"), views, 150);
    let mut tube = Tube { wide: songs.iter().map(|(id, views)| make(id, *views)).collect(), ..Tube::default() };
    for (id, views) in songs {
        tube.found.insert(format!("{id}곡 {id}님"), vec![make(id, *views)]);
    }
    tube
}

/// 오너의 걱정 — 연도만 맞는 5천·1만 회 곡으로 채우지 않는다. 모자라면 모자란다고 말한다.
#[tokio::test]
async fn a_matching_year_is_not_enough() {
    let mixed = [("가천", 5_000), ("큰", 3_000_000), ("나만", 10_000), ("중간", 400_000), ("다만", 19_000)];
    let tube = this_year(&mixed, "初音ミク");
    let (picked, notes) = run(&want("미쿠 2026 노래", 5), Ok(miku()), &around(), &tube).await;
    // 「인기」라고 하지 않아도 많이 들은 곡부터다.
    assert_eq!(ids(&picked), ["큰", "중간"]);
    assert_eq!(notes.low, 3);
    let why = short(&picked).unwrap();
    assert!(why.contains("조회수 10만 회가 넘는 곡은 2곡뿐") && why.contains("안 유명한 노래"), "{why}");
    let Picked::Songs { songs, .. } = &picked else { panic!() };
    assert_eq!((songs[0].views, songs[0].when.as_deref()), (Some(3_000_000), Some("2026년")));

    // 모두 무명이면 담지 않는다 — 그 목소리의 대표곡은 따로 있다.
    let mut nobody = this_year(&[("가천", 5_000), ("나만", 10_000)], "初音ミク");
    nobody.found.insert("初音ミク".into(), vec![song("대표", "대표곡 / 누구 feat.初音ミク", "누구", 50_000_000, 4_000)]);
    let (picked, _) = run(&want("미쿠 2026 노래", 5), Ok(miku()), &around(), &nobody).await;
    assert!(matches!(&picked, Picked::Nothing(why) if why.contains("조회수 10만 회")), "{picked:?}");

    // 떠올린 곡을 찾았을 때도 같다.
    let mut tube = Tube::default();
    tube.found.insert("작은곡 아무개".into(), vec![song("s", "아무개 - 작은곡 MV", "아무개", 9_000, 900)]);
    let (picked, _) = run(&want("새벽 노래", 1), Ok(curated(&[("작은곡", "아무개")])), &around(), &tube).await;
    assert!(matches!(picked, Picked::Nothing(_)));
}

/// 직접 말했거나 가수 자체가 작으면 바닥을 걷는다.
#[tokio::test]
async fn the_floor_lifts_when_asked_or_when_the_singer_is_small() {
    let tube = this_year(&[("가천", 5_000), ("나만", 10_000)], "初音ミク");
    let (picked, _) = run(&want("미쿠 안 유명한 2026 노래", 2), Ok(miku()), &around(), &tube).await;
    let mut got = ids(&picked);
    got.sort();
    assert_eq!(got, ["가천", "나만"]);
    assert!(tube.calls.lock().unwrap().iter().all(|find| !find.by_views));

    let small = Curated { singer: "작은가수".into(), ..curated(&[]) };
    let tube = this_year(&[("가천", 5_000), ("나만", 30_000)], "작은가수");
    let (picked, _) = run(&want("작은가수 2026 노래", 2), Ok(small), &around(), &tube).await;
    assert_eq!(ids(&picked), ["나만", "가천"]);
}

/// 유튜브가 답하지 않은 것을 「대표곡도 작은 가수」로 보지 않는다.
#[tokio::test]
async fn a_failed_search_does_not_lift_the_floor() {
    let mut tube = Tube::default();
    tube.found.insert("작은곡 큰가수".into(), vec![song("s", "큰가수 - 작은곡 MV", "큰가수", 9_000, 900)]);
    let known = Curated { singer: "큰가수".into(), ..curated(&[("작은곡", "큰가수")]) };
    let (picked, _) = run(&want("큰가수 노래", 1), Ok(known), &around(), &tube).await;
    assert!(matches!(picked, Picked::Nothing(_)), "{picked:?}");
}

/// 다시 올린 영상이 더 많이 들렸어도 그 가수의 영상을 고른다.
#[test]
fn the_original_upload_wins() {
    let hits = vec![
        song("again", "작곡가A - 새노래 MV", "퍼온이", 9_000_000, 100),
        song("own", "새노래 / 작곡가A feat.初音ミク", "작곡가A", 2_000_000, 150),
        song("else", "딴노래 / 작곡가A feat.初音ミク", "작곡가A", 5_000_000, 150),
    ];
    let pool: Vec<Candidate> = rank::rank(&[hits], Wants::default(), 10)
        .kept
        .into_iter()
        .map(|ranked| Candidate { ranked, chart: None, heat: 0.0 })
        .collect();
    let again = pool.iter().find(|one| one.ranked.track().content_id == "again").unwrap();
    assert_eq!(original(&pool, again, "새노래", "작곡가A").ranked.track().content_id, "own");
    assert_eq!(original(&pool, again, "새노래", "모르는 이").ranked.track().content_id, "again");
}

/// 확인한 해가 없으면 영상이 올라온 때를 그렇다고 적는다.
#[test]
fn the_year_label_says_what_it_is() {
    let chosen = |days: i64, year| {
        let hit = song("a", "가 - 나 MV", "가", 1, days);
        Song { track: hit.track, title: "나".into(), by: "가".into(), published: hit.published, views: Some(1), chart: None, year, uploaded: None }
            .chosen(today())
            .when
    };
    assert_eq!(chosen(150, Some(2026)).as_deref(), Some("2026년"));
    assert_eq!(chosen(150, None).as_deref(), Some("2026년 게시"));
    assert_eq!(chosen(3 * 365, None).as_deref(), Some("2022~2023년 게시"));
}

/// 랜덤은 인기 후보에서 섞어 고른다 — 여러 번 부르면 묶음이 달라지고, 작곡가가 몰리지 않는다.
#[tokio::test]
async fn random_changes_and_spreads() {
    let wide: Vec<SearchHit> = (0..24)
        .map(|n| {
            // 세 곡에 하나는 같은 작곡가.
            let by = if n % 3 == 0 { "몰린이".to_string() } else { format!("작곡가{n}") };
            song(&format!("v{n:02}"), &format!("제목{n:02} / {by} feat.初音ミク"), &by, 1_000_000 + n, 100)
        })
        .collect();
    let tube = Tube { wide, ..Tube::default() };
    let mut seen = HashSet::new();
    for _ in 0..12 {
        let (picked, _) = run(&want("미쿠 인기곡 랜덤으로", 5), Ok(miku()), &around(), &tube).await;
        let Picked::Songs { songs, .. } = &picked else { panic!("{picked:?}") };
        assert_eq!(songs.len(), 5);
        assert!(songs.iter().filter(|song| song.track.artist.as_deref() == Some("몰린이")).count() <= 1);
        seen.insert(ids(&picked).join(","));
    }
    assert!(seen.len() > 1);
}

/// 「인기곡」만 말하면 조회수 많은 순이다.
#[tokio::test]
async fn popular_means_most_viewed_first() {
    let wide = [("low", 120_000), ("top", 9_000_000), ("mid", 500_000)]
        .map(|(id, views)| song(id, &format!("{id}곡 / {id} feat.初音ミク"), &format!("{id}님"), views, 700))
        .to_vec();
    let tube = Tube { wide, ..Tube::default() };
    let (picked, _) = run(&want("미쿠 인기곡", 3), Ok(miku()), &around(), &tube).await;
    assert_eq!(ids(&picked), ["top", "mid", "low"]);
}

/// 「요즘 인기곡」은 AI 의 기억이 아니라 지금 차트에서 고른다. 없는 차트 이름은 무시한다.
#[tokio::test]
async fn trending_comes_from_the_chart() {
    let mut asked = curated(&[]);
    asked.charts = vec!["지어낸 차트".into(), "한국 인기곡".into()];
    let tracks = (0..6).map(|n| song(&format!("c{n}"), &format!("차트곡{n} / 가수{n}"), &format!("가수{n}"), 0, 0).track).collect();
    let mut tube = Tube { charts: HashMap::from([("한국 인기곡".to_string(), tracks)]), ..Tube::default() };
    // 차트에 있어도 덜 들은 곡(c1)과 조회수를 모르는 곡(c2)은 넣지 않는다. 어제 나온 곡(c4)은 5만 회면 된다.
    for (id, views, upload) in [("c0", 9_000_000, day(2024, 5, 1)), ("c1", 60_000, day(2024, 5, 1)), ("c3", 100_000, day(2024, 5, 1)), ("c4", 60_000, day(2026, 12, 25))] {
        tube.dates.insert(id.into(), VideoDates { upload: Some(upload), views: Some(views), ..VideoDates::default() });
    }
    let around = Around { charts: vec!["한국 인기곡".into()], ..around() };
    let (picked, notes) = run(&want("요즘 인기곡", 3), Ok(asked.clone()), &around, &tube).await;
    assert_eq!(ids(&picked), ["c0", "c3", "c4"]);
    assert_eq!(notes.low, 1);
    let Picked::Songs { songs, .. } = &picked else { unreachable!() };
    assert_eq!((songs[0].views, songs[0].when.as_deref()), (Some(9_000_000), Some("2024년 게시")));
    // 모자라면 모자란다고 말한다.
    let (picked, _) = run(&want("요즘 인기곡", 5), Ok(asked), &around, &tube).await;
    assert_eq!(ids(&picked), ["c0", "c3", "c4"]);
    assert!(matches!(&picked, Picked::Songs { short: Some(short), .. } if short.contains("3곡뿐")), "{picked:?}");
}

#[tokio::test]
async fn titles_and_failures_are_told_apart() {
    let one = Curated { kind: CuratedKind::OneSong, ..curated(&[]) };
    let mut title = want("너의 노래", 5);
    title.whole = Some("너의 노래".into());
    let tube = Tube::default();
    assert!(matches!(run(&title, Ok(one.clone()), &around(), &tube).await.0, Picked::OneSong));
    // 곡 이름일 수 없는 부탁이면 한 곡 찾기로 넘기지 않는다.
    assert!(matches!(run(&want("노래", 5), Ok(one), &around(), &tube).await.0, Picked::Nothing(_)));
    let food = Curated { kind: CuratedKind::NotMusic, ..curated(&[]) };
    assert!(matches!(run(&want("점심 메뉴", 5), Ok(food), &around(), &tube).await.0, Picked::NotMusic));
    assert!(matches!(run(&want("노래", 5), Err("HTTP 500".into()), &around(), &tube).await.0, Picked::Failed));
    let (off, _) = SongInfer::disabled().pick(&want("노래", 5), &around(), &tube, Instant::now() + Duration::from_secs(1)).await;
    assert!(matches!(off, Picked::Failed));
}

/// 유튜브 요청 수에는 상한이 있다.
#[tokio::test]
async fn the_number_of_searches_is_capped() {
    let tube = Tube::default();
    let runner = Runner::new(&tube, Instant::now() + Duration::from_secs(5));
    let find = Find { query: "가".into(), count: 5, by_views: false, this_year: false };
    for _ in 0..MAX_FINDS + 5 {
        let _ = runner.find(&find).await;
    }
    assert_eq!(tube.calls.lock().unwrap().len(), MAX_FINDS);
    assert!(runner.cut.load(Ordering::SeqCst));
}

/// 보내는 것은 부탁한 말·조건·곡 제목뿐이고, 받아 온 말은 데이터로만 들어간다.
#[test]
fn requests_carry_only_the_ask_and_titles() {
    let around = Around {
        recent: vec![song("r", "튼 곡", "채널이름", 1, 1).track],
        charts: vec!["한국 인기곡".into()],
        ..around()
    };
    let judge = judge_request(&want("미쿠 2026 노래", 5), &curated(&[]), &["가".into()], 14);
    assert_eq!(judge["thinking"]["type"], "disabled", "후보마다 따지다 시간을 넘긴다");
    let body = curate_request(&want("미쿠 2026 노래", 5), &around);
    let user: Value = serde_json::from_str(body["messages"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(user["today"], json!("2026-12-26"));
    assert_eq!(user["period"], json!({ "from": "2026-01-01", "to": "2026-12-26" }));
    assert_eq!(user["recently_played"], json!(["튼 곡"]));
    assert!(!user.to_string().contains("채널이름"));
    assert_eq!(body["model"], json!(super::super::MODEL));
}

#[test]
fn answers_outside_the_list_are_dropped() {
    let answer = |text: Value| {
        json!({
            "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": text.to_string() }],
            "usage": { "input_tokens": 10, "output_tokens": 5 },
        })
        .to_string()
    };
    let body = answer(json!({ "fits": [
        { "number": 0, "title": "가", "by": "나" },
        { "number": 2, "title": "다", "by": "라" },
        { "number": 9, "title": "마", "by": "바" },
    ] }));
    let (fits, _) = read_fits(&body, 3).unwrap();
    assert_eq!(fits, [Fit { index: 1, title: "다".into(), by: "라".into() }]);
    let body = answer(json!({
        "kind": "songs", "singer": "初音ミク", "singer_names": ["ミク"], "voice_synth": true, "charts": [],
        "searches": [], "songs": [{ "title": "", "artist": "x" }, { "title": "가", "artist": "나" }], "about": "골랐어요",
    }));
    let (read, _) = read_curated(&body).unwrap();
    assert_eq!(read.songs, [Idea { title: "가".into(), artist: "나".into() }]);
    assert!(read.voice_synth);
}

#[test]
fn short_titles_match_whole_words_only() {
    let track = |title: &str| song("t", title, "채널", 1, 1).track;
    assert!(holds_title(&track("가수 - 봄 MV"), "봄"));
    assert!(says_title(&track("BTS 'Butter' MV"), "Butter") && !says_title(&track("BTS - Butterfly MV"), "Butter"));
    assert!(!holds_title(&track("방탄소년단 - 봄날 MV"), "봄"));
    assert!(holds_title(&track("[MV] IU(아이유) _ Through the Night(밤편지)"), "밤편지"));
    assert_eq!(own_title(&track("채널 - 어떤 노래 MV")), "어떤 노래 MV");
}

struct Real(crate::media::ytdlp::YtDlp);
impl Sources for Real {
    fn find<'a>(&'a self, find: &'a Find) -> BoxFuture<'a, Vec<SearchHit>> {
        Box::pin(self.0.search_dated(&find.query, find.count, find.by_views, find.this_year))
    }
    fn dates<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, HashMap<String, VideoDates>> {
        Box::pin(self.0.video_dates(ids))
    }
    fn chart<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Vec<TrackRef>> {
        Box::pin(async { Vec::new() })
    }
    fn barred(&self, _: &TrackRef) -> bool {
        false
    }
}

fn real() -> Real {
    Real(crate::media::ytdlp::YtDlp {
        exe: std::env::var("YTDLP").unwrap_or_else(|_| "yt-dlp".into()),
        browser_profile: String::new(),
        cookie_file: None,
        retry_rounds: 1,
    })
}

/// 실제 유튜브로 고르기. Claude 자리에는 정해 둔 답을 넣는다(거르기는 모두 통과) — 검색·조회수 바닥·시기 확인만 본다.
/// `YTDLP=… cargo test --release live_picks -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_picks() {
    let miku = Curated {
        singer: "初音ミク".into(),
        singer_names: vec!["Hatsune Miku".into(), "하츠네 미쿠".into(), "ミク".into()],
        voice_synth: true,
        searches: vec!["初音ミク オリジナル曲 新曲".into()],
        ..curated(&[])
    };
    let mood = curated(&[
        ("불타오르네", "방탄소년단"), ("뱅뱅뱅", "BIGBANG"), ("Super Shy", "NewJeans"), ("질풍가도", "유정석"), ("Uptown Funk", "Mark Ronson"),
        ("붉은 노을", "이문세"), ("DNA", "방탄소년단"), ("없는 노래 이름이다", "없는 가수"), ("강남스타일", "PSY"),
    ]);
    let now = chrono::Utc::now().date_naive();
    let runs = [("미쿠 2026노래", 5, miku.clone()), ("최신 위주 미쿠 인기곡 랜덤으로", 5, miku), ("신나는 노래", 5, mood)].map(|(words, count, curated)| {
        let real = real();
        async move {
            let brain = Brain { curated: Ok(curated), refuse: "", lines: Mutex::default() };
            let infer = SongInfer::with_brain(Arc::new(brain), Duration::from_secs(20));
            let want = Want { scope: Scope::read(words, now), words: words.into(), count, whole: None, typed: true, today: now };
            let around = Around { max_minutes: 10, ..Around::default() };
            let (picked, notes) = infer.pick(&want, &around, &real, Instant::now() + PICK_LIMIT).await;
            (words, picked, notes)
        }
    });
    for (words, picked, notes) in join_all(runs).await {
        println!("== {words}\n   {}", notes.line());
        let Picked::Songs { songs, short, .. } = picked else { panic!("{words}: {picked:?}") };
        for song in &songs {
            println!("   {} | {} | {:?}회 | {:?} | {}", song.track.display_title(), channel(&song.track), song.views, song.when, song.track.content_id);
            assert!(song.views.unwrap_or(0) >= NEW_FLOOR, "무명 곡이 섞였다");
        }
        println!("   모자란 까닭: {short:?}");
    }
}

/// 실제 Claude + 유튜브로 여러 곡 고르기. 비용이 든다(묶음마다 두 번씩). `CASE` 로 묶음을 고른다.
#[tokio::test]
#[ignore]
async fn live_v508_picks() {
    let first = std::env::var("CASE").is_ok_and(|case| case == "0");
    let words: &[&str] = if first { &["미쿠 2026노래", "최신 위주 미쿠 인기곡 랜덤으로"] } else { &["신나는 노래", "비 오는 날 듣기 좋은 노래", "잔잔한 일본 노래"] };
    let infer = super::super::tests::live_brain(words.len() * 2);
    let now = chrono::Utc::now().date_naive();
    for words in words {
        let want = Want { scope: Scope::read(words, now), words: words.to_string(), count: 5, whole: None, typed: true, today: now };
        let around = Around { max_minutes: 10, ..Around::default() };
        let (picked, notes) = infer.pick(&want, &around, &real(), Instant::now() + PICK_LIMIT).await;
        println!("== {words}\n   {}", notes.line());
        match picked {
            Picked::Songs { songs, short, about } => {
                for song in &songs {
                    println!("   * {} | {} | {:?}회 | {:?} | {}", song.track.display_title(), channel(&song.track), song.views, song.when, song.track.content_id);
                }
                println!("   한 마디: {about} / 모자란 까닭: {short:?}");
            }
            other => println!("   {other:?}"),
        }
    }
}
