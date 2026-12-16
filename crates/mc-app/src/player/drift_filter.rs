//! 자동추천 흐름 보정 — 시작 분위기에서 크게 벗어난 후보를 Claude 로 한 번 걸러 낸다.
//!
//! **왜 필요한가.** `recent` 모드는 지금 나오는 곡을 시드로 쓴다. 그 곡도 자동추천이 고른
//! 곡이라, 오래 틀어 두면 시드가 한 걸음씩 옆으로 미끄러진다. 몇 시간 뒤에는 처음 사람이
//! 고른 곡과 다른 나라·다른 장르가 나온다(랜덤 워크). 라디오 후보 목록 자체는 매번
//! "지금 곡과 비슷한 것" 이라 엔진 안에서는 이 미끄러짐을 알아챌 방법이 없다.
//!
//! **그래서 기준(앵커)을 따로 둔다.** 사람이 직접 고른 최근 곡(없으면 등록된 기준 곡)이
//! 앵커다. 후보 묶음을 앵커와 함께 싼 모델(`claude-haiku-5-5`)에 **한 번** 보내고,
//! 분위기·언어·장르가 확실히 어긋나는 번호만 돌려받아 뺀다.
//!
//! **기본은 꺼짐이다.** `MUSICBOT_AUTOPLAY_AI_FILTER=1` 이고 키가 있을 때만 켜진다.
//! 키가 없거나, 호출이 실패하거나, 시간을 넘기면 **지금 동작 그대로** 간다 —
//! 이 필터 때문에 자동 재생이 멈추는 일은 없어야 한다. 다 빼라는 답이 와도 무시한다.

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::models::TrackRef;

/// 켜는 스위치. `1`/`true`/`on` 이면 켠다.
pub const ENV_ENABLE: &str = "MUSICBOT_AUTOPLAY_AI_FILTER";
/// 키 파일 경로를 바꿀 때. 없으면 `<data_root>/anthropic-api-key.secret` 을 본다.
pub const ENV_KEY_FILE: &str = "MUSICBOT_ANTHROPIC_API_KEY_FILE";
/// 키 파일이 없을 때 마지막으로 보는 환경변수.
pub const ENV_KEY: &str = "ANTHROPIC_API_KEY";
/// `<data_root>` 안의 기본 키 파일 이름. `.gitignore` 의 `*.secret` 에 걸린다.
pub const DEFAULT_KEY_FILE: &str = "anthropic-api-key.secret";

/// 싼 모델. 분류 한 번이라 이걸로 충분하다.
pub const MODEL: &str = "claude-haiku-5-5";
const API_URL: &str = "https://api.anthropic.com/v1/messages";
const API_VERSION: &str = "2026-10-21";

/// 한 번에 심사받을 후보 수. 정책 창(`balanced` 상위 10곡)보다 넉넉하고,
/// 프롬프트가 1~2천 토큰 안에 들어오는 크기다.
pub const JUDGE_LIMIT: usize = 30;
/// 앵커 곡 수. 많을수록 프롬프트만 길어진다.
pub const ANCHOR_LIMIT: usize = 5;
/// 이 시간을 넘기면 포기하고 거르지 않은 목록으로 간다. 미리보기(다음 곡 미리 고르기)는
/// 곡이 끝나기 한참 전에 돌아서 몇 초는 티가 안 나지만, 미리보기가 없을 때는 이만큼 늦어진다.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(6);
/// 한 곡 설명의 최대 길이(문자). 긴 제목이 프롬프트를 부풀리지 않게 자른다.
const LINE_CHARS: usize = 80;

const SYSTEM_PROMPT: &str = "You keep a music autoplay session on track. \
You get the session's anchor tracks (what listeners chose) and numbered candidates. \
Return the numbers of candidates that clearly break the anchors' overall mood, language, \
or genre (for example a different country's music scene, an unrelated genre, or something \
that is not music). Keep a candidate when unsure. Reply with JSON only.";

/// 후보를 심사하는 쪽. 실제로는 Anthropic API, 테스트에서는 가짜를 꽂는다.
///
/// `candidates` 의 **0-based 위치**로 뺄 것을 돌려준다.
pub trait CandidateJudge: Send + Sync {
    fn judge<'a>(
        &'a self,
        anchors: &'a [String],
        candidates: &'a [String],
    ) -> BoxFuture<'a, Result<HashSet<usize>, String>>;
}

/// 필터를 돌린 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftVerdict {
    /// 꺼져 있거나 심사할 거리가 없다. 원래 목록 그대로.
    Off,
    /// 이 위치(0-based)들을 뺀다. 비어 있으면 전부 통과.
    Drop(HashSet<usize>),
    /// 실패·시간 초과. 원래 목록 그대로 간다.
    Failed(String),
}

#[derive(Clone)]
pub struct DriftFilter {
    judge: Option<Arc<dyn CandidateJudge>>,
    timeout: Duration,
}

impl std::fmt::Debug for DriftFilter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 키는 judge 안에 있다. 절대 찍지 않는다.
        formatter
            .debug_struct("DriftFilter")
            .field("enabled", &self.is_enabled())
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl DriftFilter {
    pub fn disabled() -> Self {
        Self {
            judge: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_judge(judge: Arc<dyn CandidateJudge>, timeout: Duration) -> Self {
        Self {
            judge: Some(judge),
            timeout,
        }
    }

    /// 환경변수와 키 파일로 만든다. 반환값의 두 번째는 기동 로그에 찍을 한 줄이다
    /// (**키 값은 들어가지 않는다**).
    pub fn from_env(data_root: &Path) -> (Self, String) {
        let enabled = std::env::var(ENV_ENABLE)
            .ok()
            .is_some_and(|value| switch_on(&value));
        if !enabled {
            return (Self::disabled(), "자동추천 AI 필터: 꺼짐".into());
        }
        let Some((key, source)) = load_api_key(data_root) else {
            return (
                Self::disabled(),
                format!(
                    "자동추천 AI 필터: {ENV_ENABLE} 는 켜져 있지만 API 키가 없어서 꺼 둡니다 (키 파일 {} 또는 {ENV_KEY}).",
                    key_file_path(data_root).display()
                ),
            );
        };
        match AnthropicJudge::new(key) {
            Ok(judge) => (
                Self::with_judge(Arc::new(judge), DEFAULT_TIMEOUT),
                format!("자동추천 AI 필터: 켜짐 ({MODEL}, {source})"),
            ),
            Err(error) => (
                Self::disabled(),
                format!("자동추천 AI 필터: HTTP 클라이언트를 못 만들어 꺼 둡니다: {error}"),
            ),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.judge.is_some()
    }

    /// 후보를 심사한다. **실패해도 에러를 올리지 않는다** — 호출부는 `Failed` 면 원래 목록을 쓴다.
    pub async fn review(&self, anchors: &[TrackRef], candidates: &[TrackRef]) -> DriftVerdict {
        let Some(judge) = &self.judge else {
            return DriftVerdict::Off;
        };
        if anchors.is_empty() || candidates.len() < 2 {
            return DriftVerdict::Off;
        }
        let anchor_lines: Vec<String> = anchors.iter().take(ANCHOR_LIMIT).map(describe).collect();
        let candidate_lines: Vec<String> = candidates.iter().map(describe).collect();
        match tokio::time::timeout(self.timeout, judge.judge(&anchor_lines, &candidate_lines)).await
        {
            Ok(Ok(drop)) => DriftVerdict::Drop(
                drop.into_iter()
                    .filter(|index| *index < candidates.len())
                    .collect(),
            ),
            Ok(Err(error)) => DriftVerdict::Failed(error),
            Err(_) => DriftVerdict::Failed(format!(
                "{}초 안에 답이 없었어요",
                self.timeout.as_secs_f64()
            )),
        }
    }
}

/// 키 파일 경로 — `MUSICBOT_ANTHROPIC_API_KEY_FILE`, 없으면 `<data_root>/anthropic-api-key.secret`.
pub fn key_file_path(data_root: &Path) -> PathBuf {
    std::env::var(ENV_KEY_FILE)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_root.join(DEFAULT_KEY_FILE))
}

/// Anthropic API 키와 「어디서 읽었나」 한 줄(**키 값은 안 들어간다**). 키 파일이 먼저,
/// 없거나 비었으면 `ANTHROPIC_API_KEY`. 음성 곡 추론(`song_infer`)도 같은 키를 쓴다.
pub fn load_api_key(data_root: &Path) -> Option<(String, String)> {
    let key_file = key_file_path(data_root);
    let from_file = std::fs::read_to_string(&key_file)
        .ok()
        .map(|text| text.trim_start_matches('\u{feff}').to_string());
    let from_env = std::env::var(ENV_KEY).ok();
    let (key, source) = resolve_key(from_file, from_env)?;
    let source = match source {
        KeySource::File => format!("키 파일 {}", key_file.display()),
        KeySource::Env => format!("환경변수 {ENV_KEY}"),
    };
    Some((key, source))
}

fn switch_on(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "on" | "yes"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeySource {
    File,
    Env,
}

/// 키 파일이 먼저, 없거나 비었으면 환경변수.
fn resolve_key(from_file: Option<String>, from_env: Option<String>) -> Option<(String, KeySource)> {
    let clean = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    clean(from_file)
        .map(|key| (key, KeySource::File))
        .or_else(|| clean(from_env).map(|key| (key, KeySource::Env)))
}

/// 모델에 보낼 한 줄. `제목 — 아티스트`, 길면 자른다.
fn describe(track: &TrackRef) -> String {
    let title = track.display_title().trim();
    let line = match track.artist.as_deref().map(str::trim) {
        Some(artist) if !artist.is_empty() && !title.contains(artist) => {
            format!("{title} — {artist}")
        }
        _ => title.to_string(),
    };
    // 줄바꿈이 섞이면 번호 목록이 깨진다.
    let line = line.replace(['\n', '\r'], " ");
    if line.chars().count() > LINE_CHARS {
        line.chars().take(LINE_CHARS).collect()
    } else {
        line
    }
}

/// 사용자 메시지. 번호는 1부터다 — 모델이 0부터 세는 것보다 덜 헷갈린다.
pub fn build_user_prompt(anchors: &[String], candidates: &[String]) -> String {
    let mut text = String::from("Anchors:\n");
    for anchor in anchors {
        text.push_str("- ");
        text.push_str(anchor);
        text.push('\n');
    }
    text.push_str("Candidates:\n");
    for (index, candidate) in candidates.iter().enumerate() {
        text.push_str(&format!("{}. {}\n", index + 1, candidate));
    }
    text
}

/// 요청 본문. 구조화 출력으로 `{"drop": [번호...]}` 만 받는다.
pub fn build_request(anchors: &[String], candidates: &[String]) -> Value {
    json!({
        "model": MODEL,
        "max_tokens": 1024,
        "system": SYSTEM_PROMPT,
        "output_config": {
            "effort": "low",
            "format": {
                "type": "json_schema",
                "schema": {
                    "type": "object",
                    "properties": {
                        "drop": { "type": "array", "items": { "type": "integer" } }
                    },
                    "required": ["drop"],
                    "additionalProperties": false
                }
            }
        },
        "messages": [
            { "role": "user", "content": build_user_prompt(anchors, candidates) }
        ]
    })
}

/// Messages API 응답 본문에서 뺄 후보(0-based)를 꺼낸다.
///
/// - `stop_reason` 이 `end_turn` 이 아니면(잘림·거절 등) 실패로 본다.
/// - 응답은 `thinking` 블록으로 시작할 수 있어서 **`type == "text"` 인 블록**을 찾는다.
/// - 범위 밖 번호와 중복은 버린다. 번호는 1부터라 1을 뺀다.
pub fn parse_drop_response(body: &str, candidate_count: usize) -> Result<HashSet<usize>, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("응답이 JSON 이 아니에요: {error}"))?;
    let stop = value
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    if stop != "end_turn" {
        return Err(format!("응답이 끝까지 오지 않았어요 (stop_reason={stop})"));
    }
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
    parse_drop_text(text, candidate_count)
}

/// `{"drop":[...]}` 텍스트 해석. 코드펜스 같은 군더더기가 붙어도 첫 `{` ~ 마지막 `}` 만 본다.
pub fn parse_drop_text(text: &str, candidate_count: usize) -> Result<HashSet<usize>, String> {
    let start = text.find('{').ok_or("답에 JSON 객체가 없어요")?;
    let end = text.rfind('}').ok_or("답에 JSON 객체가 없어요")?;
    if end < start {
        return Err("답에 JSON 객체가 없어요".into());
    }
    let value: Value = serde_json::from_str(&text[start..=end])
        .map_err(|error| format!("답을 해석하지 못했어요: {error}"))?;
    let list = value
        .get("drop")
        .and_then(Value::as_array)
        .ok_or("답에 drop 목록이 없어요")?;
    Ok(list
        .iter()
        .filter_map(Value::as_u64)
        .filter(|number| *number >= 1 && (*number as usize) <= candidate_count)
        .map(|number| number as usize - 1)
        .collect())
}

/// Anthropic Messages API 로 심사한다. Rust 공식 SDK 가 없어서 HTTP 로 직접 부른다.
pub struct AnthropicJudge {
    client: reqwest::Client,
    api_key: String,
}

impl AnthropicJudge {
    pub fn new(api_key: String) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_TIMEOUT)
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { client, api_key })
    }

    async fn call(
        &self,
        anchors: &[String],
        candidates: &[String],
    ) -> Result<HashSet<usize>, String> {
        let response = self
            .client
            .post(API_URL)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .json(&build_request(anchors, candidates))
            .send()
            .await
            // reqwest 오류 문구에는 키가 안 들어간다(헤더는 찍지 않는다).
            .map_err(|error| format!("요청 실패: {error}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| format!("응답을 못 읽었어요: {error}"))?;
        if !status.is_success() {
            // 오류 본문에서 type/message 만 뽑는다. 본문 전체를 로그에 남기지 않는다.
            let detail = serde_json::from_str::<Value>(&body)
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
        parse_drop_response(&body, candidates.len())
    }
}

impl CandidateJudge for AnthropicJudge {
    fn judge<'a>(
        &'a self,
        anchors: &'a [String],
        candidates: &'a [String],
    ) -> BoxFuture<'a, Result<HashSet<usize>, String>> {
        Box::pin(self.call(anchors, candidates))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::models::ProviderKind;

    pub(crate) fn track(id: &str, title: &str, artist: &str) -> TrackRef {
        TrackRef {
            provider: ProviderKind::YouTube,
            content_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            title: Some(title.into()),
            artist: Some(artist.into()),
            duration: None,
            variant_key: None,
            is_live: false,
        }
    }

    /// 고정된 답을 주는 가짜 심사자.
    pub(crate) struct FixedJudge(pub Result<HashSet<usize>, String>);

    impl CandidateJudge for FixedJudge {
        fn judge<'a>(
            &'a self,
            _anchors: &'a [String],
            _candidates: &'a [String],
        ) -> BoxFuture<'a, Result<HashSet<usize>, String>> {
            let answer = self.0.clone();
            Box::pin(async move { answer })
        }
    }

    /// 답을 안 주고 버티는 심사자 — 시간 초과 확인용.
    struct SlowJudge;

    impl CandidateJudge for SlowJudge {
        fn judge<'a>(
            &'a self,
            _anchors: &'a [String],
            _candidates: &'a [String],
        ) -> BoxFuture<'a, Result<HashSet<usize>, String>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(HashSet::new())
            })
        }
    }

    fn sample() -> (Vec<TrackRef>, Vec<TrackRef>) {
        (
            vec![track("a1", "봄날", "BTS")],
            vec![
                track("c1", "Dynamite", "BTS"),
                track("c2", "Metal Song", "Some Band"),
                track("c3", "Spring Day", "IU"),
            ],
        )
    }

    #[tokio::test]
    async fn off_when_disabled() {
        let (anchors, candidates) = sample();
        assert_eq!(
            DriftFilter::disabled().review(&anchors, &candidates).await,
            DriftVerdict::Off
        );
    }

    #[tokio::test]
    async fn off_without_anchors() {
        let (_, candidates) = sample();
        let filter =
            DriftFilter::with_judge(Arc::new(FixedJudge(Ok([0].into()))), Duration::from_secs(1));
        assert_eq!(filter.review(&[], &candidates).await, DriftVerdict::Off);
    }

    #[tokio::test]
    async fn on_returns_the_judges_drops_inside_range() {
        let (anchors, candidates) = sample();
        let filter = DriftFilter::with_judge(
            Arc::new(FixedJudge(Ok([1, 99].into()))),
            Duration::from_secs(1),
        );
        assert_eq!(
            filter.review(&anchors, &candidates).await,
            DriftVerdict::Drop([1].into())
        );
    }

    #[tokio::test]
    async fn judge_error_is_reported_as_failed() {
        let (anchors, candidates) = sample();
        let filter = DriftFilter::with_judge(
            Arc::new(FixedJudge(Err("HTTP 500".into()))),
            Duration::from_secs(1),
        );
        assert!(matches!(
            filter.review(&anchors, &candidates).await,
            DriftVerdict::Failed(_)
        ));
    }

    #[tokio::test]
    async fn timeout_is_reported_as_failed() {
        let (anchors, candidates) = sample();
        let filter = DriftFilter::with_judge(Arc::new(SlowJudge), Duration::from_millis(50));
        assert!(matches!(
            filter.review(&anchors, &candidates).await,
            DriftVerdict::Failed(_)
        ));
    }

    #[test]
    fn parses_a_structured_response_after_a_thinking_block() {
        let body = r#"{
            "stop_reason": "end_turn",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "x"},
                {"type": "text", "text": "{\"drop\": [2, 3, 3, 0, 9]}"}
            ]
        }"#;
        assert_eq!(parse_drop_response(body, 4).unwrap(), [1, 2].into());
    }

    #[test]
    fn empty_drop_keeps_everything() {
        let body =
            r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"{\"drop\":[]}"}]}"#;
        assert!(parse_drop_response(body, 3).unwrap().is_empty());
    }

    #[test]
    fn truncated_or_refused_responses_fail() {
        for stop in ["max_tokens", "refusal"] {
            let body = format!(
                r#"{{"stop_reason":"{stop}","content":[{{"type":"text","text":"{{\"drop\":[1]}}"}}]}}"#
            );
            assert!(parse_drop_response(&body, 3).is_err(), "{stop}");
        }
    }

    #[test]
    fn garbage_text_fails() {
        assert!(parse_drop_text("no json here", 3).is_err());
        assert!(parse_drop_text("{\"keep\": [1]}", 3).is_err());
        assert!(parse_drop_response("not json", 3).is_err());
    }

    #[test]
    fn fenced_json_is_accepted() {
        assert_eq!(
            parse_drop_text("```json\n{\"drop\": [1]}\n```", 2).unwrap(),
            [0].into()
        );
    }

    #[test]
    fn key_file_wins_over_env_and_blank_values_are_skipped() {
        assert_eq!(
            resolve_key(Some(" file-key \n".into()), Some("env-key".into())),
            Some(("file-key".into(), KeySource::File))
        );
        assert_eq!(
            resolve_key(Some("   ".into()), Some("env-key".into())),
            Some(("env-key".into(), KeySource::Env))
        );
        assert_eq!(resolve_key(None, Some(" ".into())), None);
    }

    #[test]
    fn switch_values() {
        assert!(switch_on("1") && switch_on(" TRUE ") && switch_on("on"));
        assert!(!switch_on("0") && !switch_on("") && !switch_on("off"));
    }

    #[test]
    fn prompt_is_numbered_from_one_and_lines_are_short() {
        let long = "x".repeat(300);
        let line = describe(&track("id", &long, "artist"));
        assert_eq!(line.chars().count(), LINE_CHARS);
        let prompt = build_user_prompt(&["A — a".into()], &["B".into(), "C".into()]);
        assert!(prompt.contains("1. B\n2. C\n"));
        let request = build_request(&["A".into()], &["B".into()]);
        assert_eq!(request["model"], MODEL);
        assert_eq!(request["output_config"]["effort"], "low");
    }
}
