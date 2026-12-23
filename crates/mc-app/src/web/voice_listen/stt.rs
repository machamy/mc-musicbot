//! 받아쓰기 서버 — 같은 PC 의 사이드카(`127.0.0.1:8695`)를 찾아 쓴다.
//!
//! 음성 비서가 띄우는 그 사이드카다(discord-voice-assistant `sidecar/app.py`). 모델을 함께 쓰므로
//! VRAM 이 늘지 않는다. 주소는 **호스트 운영자만** 바꾼다(`MUSICBOT_STT_URL`). 화면에서 임의 주소를
//! 넣게 하지 않는다 — 서버 관리자가 봇 호스트의 내부망을 두드리게 되기 때문이다.
//!
//! 엔진(모델)도 호스트 운영자가 고른다(`MUSICBOT_STT_CHAIN`, 쉼표로 여럿 — 앞에서부터 시도). 첫 엔진이 없거나 죽으면
//! 사이드카가 같은 소리를 다음 엔진으로 받아쓴다. 사이드카가 끈 엔진·모르는 엔진은 건너뛴다.
//!
//! - `GET /health` → `{"ok": true, "stt": {"loaded": [...], "cuda_cooldown_s": n, "engines": {이름: {"state"}}, ...}, ...}`
//! - `POST /stt?chain=…` 본문 16 kHz mono s16le → `{"text", "provider", "filtered", "ms"}`
//!
//! 받아쓴 글은 로그에 남기지 않는다(길이·시간·결과 종류만).

use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub const ENV_URL: &str = "MUSICBOT_STT_URL";
pub const DEFAULT_URL: &str = "http://127.0.0.1:8695";
pub const ENV_CHAIN: &str = "MUSICBOT_STT_CHAIN";
/// GPU 모델만 쓴다. CPU 대체는 게임 PC 의 CPU 를 잡아먹으므로 명시적으로 고르지 않는다.
pub const DEFAULT_CHAIN: &str = "local-cohere:transcribe-2.0-q4,local-whisper:cuda:large-v3-turbo";
/// 곡명 다시 받아쓰기는 낱말 시각이 있어야 해서 늘 Whisper 다.
const DEFAULT_TITLE_MODEL: &str = "local-whisper:cuda:large-v3-turbo";
const WHISPER_CUDA: &str = "local-whisper:cuda:";
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);
const STT_TIMEOUT: Duration = Duration::from_secs(20);

/// 받아쓰기 서버 주소 — 환경변수가 있으면 그것, 없으면 기본(같은 PC).
pub fn base_url() -> String {
    std::env::var(ENV_URL)
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_URL.to_string())
}

/// 쓸 엔진 순서. 이 PC 안에서 도는 것(`local-`)만 받는다 — 말소리를 밖으로 보내지 않는다. 하나라도 이상하면 기본값.
/// Whisper 가 하나도 없으면 끝에 붙인다 — 첫 엔진이 죽거나 꺼져도 듣기가 멈추지 않게.
pub fn parse_chain(raw: Option<&str>) -> Vec<String> {
    let split = |text: &str| -> Vec<String> {
        text.split(',')
            .map(str::trim)
            .filter(|provider| !provider.is_empty())
            .map(str::to_string)
            .collect()
    };
    let ok = |provider: &String| {
        let mut parts = provider.splitn(3, ':');
        let kind = match (parts.next(), parts.next(), parts.next()) {
            (Some("local-whisper"), Some("cuda" | "cpu"), Some(model)) => {
                !model.is_empty() && !model.contains(':')
            }
            (Some("local-whisper"), ..) => false,
            (Some(name), Some(model), None) => name.starts_with("local-") && !model.is_empty(),
            _ => false,
        };
        kind && provider.len() <= 80
            && provider
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || "-_.:".contains(ch))
    };
    let mut chain = raw
        .map(split)
        .filter(|chain| (1..=4).contains(&chain.len()) && chain.iter().all(ok))
        .unwrap_or_else(|| split(DEFAULT_CHAIN));
    if !chain
        .iter()
        .any(|provider| provider.starts_with("local-whisper:"))
    {
        chain.push(DEFAULT_TITLE_MODEL.to_string());
    }
    chain
}

pub fn chain() -> &'static [String] {
    static CHAIN: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| parse_chain(std::env::var(ENV_CHAIN).ok().as_deref()));
    &CHAIN
}

fn title_model(chain: &[String]) -> &str {
    chain
        .iter()
        .find(|provider| provider.starts_with(WHISPER_CUDA))
        .map_or(DEFAULT_TITLE_MODEL, String::as_str)
}

/// 화면·로그에 보여 줄 엔진 이름.
pub fn engine_label(provider: &str) -> &str {
    if provider.starts_with("local-cohere:") {
        "Cohere"
    } else if provider.starts_with("local-whisper:") {
        "Whisper"
    } else {
        provider
    }
}

/// `/health` 를 본 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// 아직 안 봤다.
    Unknown,
    /// 연결 안 됨·형식이 다름.
    Down(String),
    /// 응답은 하는데 GPU 받아쓰기를 잠시 쉬는 중(CUDA 오류 뒤 쿨다운).
    Cooling { seconds: u64 },
    /// 쓸 수 있다. `engine` = 다음 말을 받아쓸 엔진, `warm` = 그 모델이 이미 올라가 있다,
    /// `standby` = 앞 순서 엔진이 켜져는 있는데 지금 못 써서 예비로 받는 중.
    Ready {
        engine: String,
        warm: bool,
        standby: bool,
    },
}

impl Health {
    pub fn usable(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Down(_) => "down",
            Self::Cooling { .. } => "cooling",
            Self::Ready { .. } => "ready",
        }
    }
}

/// `/health` 응답 해석(`chain` 순서로 지금 쓸 엔진을 찾는다). 사이드카가 아닌 다른 프로그램이 그 포트에 있으면 `Down`.
pub fn parse_health(body: &Value, chain: &[String]) -> Health {
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        return Health::Down("받아쓰기 서버 응답이 아니에요(ok 없음).".into());
    }
    let Some(stt) = body.get("stt").filter(|stt| stt.is_object()) else {
        return Health::Down("받아쓰기 서버 응답이 아니에요(stt 없음).".into());
    };
    let cooldown = stt
        .get("cuda_cooldown_s")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let loaded = |model: &str| {
        stt.get("loaded")
            .and_then(Value::as_array)
            .is_some_and(|loaded| loaded.iter().any(|name| name.as_str() == Some(model)))
    };
    let mut standby = false;
    let mut resting: Option<u64> = None;
    for provider in chain {
        let ready = |warm| Health::Ready {
            engine: provider.clone(),
            warm,
            standby,
        };
        if let Some(model) = provider.strip_prefix("local-whisper:") {
            // `cuda:모델` — 사이드카의 loaded 와 같은 이름. 안 올라가 있어도 첫 요청 때 올린다.
            if !model.starts_with("cuda:") || cooldown == 0 {
                return ready(loaded(model));
            }
            resting = Some(resting.map_or(cooldown, |seconds| seconds.min(cooldown)));
            standby = true;
            continue;
        }
        // 따로 도는 엔진 — 칸이 없으면(예전 사이드카) 없는 것, off 면 꺼 둔 것이라 조용히 다음으로.
        let engine = stt.get("engines").and_then(|engines| engines.get(provider));
        match engine
            .and_then(|engine| engine.get("state"))
            .and_then(Value::as_str)
        {
            Some("ready") => return ready(true),
            None | Some("off") => {}
            Some(_) => {
                let seconds = engine
                    .and_then(|engine| engine.get("cooldown_s"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .max(1);
                resting = Some(resting.map_or(seconds, |now| now.min(seconds)));
                standby = true;
            }
        }
    }
    match resting {
        Some(seconds) => Health::Cooling { seconds },
        None => Health::Down("받아쓰기 서버에 쓸 수 있는 엔진이 없어요.".into()),
    }
}

pub async fn probe(http: &reqwest::Client, base: &str) -> Health {
    let chain = chain();
    let response = http
        .get(format!("{base}/health"))
        .timeout(HEALTH_TIMEOUT)
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) if error.is_connect() => {
            return Health::Down("받아쓰기 서버가 꺼져 있어요(연결 안 됨).".into());
        }
        Err(error) if error.is_timeout() => {
            return Health::Down("받아쓰기 서버가 대답하지 않아요(시간 초과).".into());
        }
        Err(_) => return Health::Down("받아쓰기 서버에 연결하지 못했어요.".into()),
    };
    if !response.status().is_success() {
        return Health::Down(format!(
            "받아쓰기 서버가 {} 로 답했어요.",
            response.status()
        ));
    }
    match response.json::<Value>().await {
        Ok(body) => parse_health(&body, chain),
        Err(_) => Health::Down("받아쓰기 서버 응답을 읽지 못했어요.".into()),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SttResult {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub filtered: bool,
    #[serde(default)]
    pub ms: u64,
    /// 먼저 실패한 엔진에 쓴 시간까지 더한 값(예전 사이드카에는 없다).
    #[serde(default)]
    total_ms: Option<u64>,
    /// 실제로 받아쓴 엔진. 예비로 넘어갔으면 체인의 첫 엔진과 다르다.
    #[serde(default)]
    pub provider: Option<String>,
}

impl SttResult {
    pub fn engine(&self) -> &str {
        self.provider.as_deref().map_or("-", engine_label)
    }
}

/// PCM → s16le 바이트.
pub fn pcm_bytes(pcm: &[i16]) -> Vec<u8> {
    let mut body = Vec::with_capacity(pcm.len() * 2);
    for sample in pcm {
        body.extend_from_slice(&sample.to_le_bytes());
    }
    body
}

/// 한 발화 받아쓰기. 오류 문구에 받아쓴 내용은 들어가지 않는다.
pub async fn transcribe(
    http: &reqwest::Client,
    base: &str,
    pcm: &[i16],
) -> Result<SttResult, String> {
    let chain = chain().join(",");
    let response = http
        .post(format!("{base}/stt"))
        // keep_kana: 한국어 받아쓰기에 가나가 섞여도(일본어 곡명 「僕のこと」) 환각으로 버리지 않는다.
        // 호출어가 없으면 어차피 버리니 음악봇 쪽에서는 안전하다. 모르는 사이드카는 이 값을 무시한다.
        .query(&[("chain", chain.as_str()), ("keep_kana", "1")])
        .header("content-type", "application/octet-stream")
        .body(pcm_bytes(pcm))
        .timeout(STT_TIMEOUT)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "시간 초과".to_string()
            } else if error.is_connect() {
                "연결 안 됨".to_string()
            } else {
                "요청 실패".to_string()
            }
        })?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let mut result = response
        .json::<SttResult>()
        .await
        .map_err(|_| "응답 형식이 달라요".to_string())?;
    result.ms = result.total_ms.unwrap_or(result.ms);
    Ok(result)
}

/// 곡명 다시 받아쓰기 한 번(언어 자동 감지) — 사이드카 `/stt-title` 의 `auto`.
#[derive(Debug, Clone, Deserialize)]
pub struct TitlePass {
    #[serde(default)]
    pub text: String,
    pub language: Option<String>,
    #[serde(default)]
    pub prob: f64,
    #[serde(default)]
    pub logprob: f64,
    #[serde(default)]
    pub no_speech: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct TitleReply {
    auto: Option<TitlePass>,
    #[serde(default)]
    ms: u64,
}

/// 곡 담기로 판정된 발화의 같은 소리에서 곡명 자리(앞 `skip_head`·뒤 `skip_tail` 글자를 뺀 곳)만 언어 자동 감지로
/// 다시 받아쓴다 — 음성 비서의 곡명 다시 받아쓰기와 같은 사이드카 `/stt-title`(GPU 2회, 곡 담기 때만).
/// 돌려주는 건 (결과, 걸린 ms). 오류 문구에 받아쓴 내용은 들어가지 않는다.
pub async fn transcribe_title(
    http: &reqwest::Client,
    base: &str,
    pcm: &[i16],
    skip_head: usize,
    skip_tail: usize,
    timeout: Duration,
) -> Result<(Option<TitlePass>, u64), String> {
    let response = http
        .post(format!("{base}/stt-title"))
        .query(&[
            ("skip_head", skip_head.to_string()),
            ("skip_tail", skip_tail.to_string()),
            ("model", title_model(chain()).to_string()),
        ])
        .header("content-type", "application/octet-stream")
        .body(pcm_bytes(pcm))
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "시간 초과".to_string()
            } else {
                "요청 실패".to_string()
            }
        })?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let reply = response
        .json::<TitleReply>()
        .await
        .map_err(|_| "응답 형식이 달라요".to_string())?;
    Ok((reply.auto, reply.ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 엔진이 바뀌기 전 모양으로 보는 시험용.
    fn whisper(body: &Value) -> Health {
        parse_health(body, &parse_chain(Some(DEFAULT_TITLE_MODEL)))
    }

    fn ready(engine: &str, warm: bool, standby: bool) -> Health {
        Health::Ready {
            engine: engine.into(),
            warm,
            standby,
        }
    }

    const COHERE: &str = "local-cohere:transcribe-2.0-q4";
    const WHISPER: &str = "local-whisper:cuda:large-v3-turbo";

    #[test]
    fn chain_setting() {
        assert_eq!(parse_chain(None), [COHERE, WHISPER]);
        assert_eq!(
            parse_chain(Some(" local-whisper:cuda:small , ")),
            ["local-whisper:cuda:small"]
        );
        // 밖으로 보내는 공급자나 이상한 값이 섞이면 통째로 기본값.
        for bad in [
            "",
            "groq-whisper",
            "local-whisper:cuda:x,openai-transcribe",
            "local-a&b=c",
            "local-whisper",
            "local-whisper:cuda:",
            "local-whisper:cuda::small",
            "local-cohere:",
        ] {
            assert_eq!(parse_chain(Some(bad)), [COHERE, WHISPER], "{bad}");
        }
        assert_eq!(parse_chain(Some(COHERE)), [COHERE, WHISPER]);
        assert_eq!(title_model(&parse_chain(None)), WHISPER);
        assert_eq!(title_model(&parse_chain(Some(COHERE))), WHISPER);
        assert_eq!(
            title_model(&parse_chain(Some("local-whisper:cuda:small"))),
            "local-whisper:cuda:small"
        );
    }

    #[test]
    fn health_follows_the_chain() {
        let chain = parse_chain(None);
        let body = |state: &str, whisper_rest: u64| {
            json!({"ok": true, "stt": {"loaded": ["cuda:large-v3-turbo"], "cuda_cooldown_s": whisper_rest,
                "engines": {COHERE: {"state": state, "cooldown_s": 30}}}})
        };
        assert_eq!(
            parse_health(&body("ready", 0), &chain),
            ready(COHERE, true, false)
        );
        // Whisper 가 쉬는 중이어도 첫 엔진이 살아 있으면 쓴다.
        assert_eq!(
            parse_health(&body("ready", 120), &chain),
            ready(COHERE, true, false)
        );
        assert_eq!(
            parse_health(&body("cooldown", 0), &chain),
            ready(WHISPER, true, true)
        );
        assert_eq!(
            parse_health(&body("starting", 0), &chain),
            ready(WHISPER, true, true)
        );
        // 꺼 둔 것은 예비 전환이 아니다.
        assert_eq!(
            parse_health(&body("off", 0), &chain),
            ready(WHISPER, true, false)
        );
        assert_eq!(
            parse_health(&body("cooldown", 120), &chain),
            Health::Cooling { seconds: 30 }
        );
        assert_eq!(
            parse_health(&body("off", 120), &chain),
            Health::Cooling { seconds: 120 }
        );
        // 엔진 칸이 없는 예전 사이드카.
        let old =
            json!({"ok": true, "stt": {"loaded": ["cuda:large-v3-turbo"], "cuda_cooldown_s": 0}});
        assert_eq!(parse_health(&old, &chain), ready(WHISPER, true, false));
        // 다른 크기 모델만 올라가 있으면 예열된 게 아니다.
        assert_eq!(
            parse_health(&old, &parse_chain(Some("local-whisper:cuda:small"))),
            ready("local-whisper:cuda:small", false, false)
        );
        assert!(matches!(
            parse_health(&old, &[COHERE.to_string()]),
            Health::Down(_)
        ));
    }

    #[test]
    fn health_shapes() {
        let ready_body = json!({"ok": true, "stt": {"loaded": ["cuda:large-v3-turbo"], "cuda_cooldown_s": 0, "last_error": null}});
        assert_eq!(whisper(&ready_body), ready(WHISPER, true, false));
        let cold = json!({"ok": true, "stt": {"loaded": [], "cuda_cooldown_s": 0}});
        assert_eq!(whisper(&cold), ready(WHISPER, false, false));
        let cooling =
            json!({"ok": true, "stt": {"loaded": ["cuda:large-v3-turbo"], "cuda_cooldown_s": 120}});
        assert_eq!(whisper(&cooling), Health::Cooling { seconds: 120 });
        assert!(!whisper(&cooling).usable());
        // 다른 프로그램이 그 포트에 있으면 쓰지 않는다.
        assert!(matches!(whisper(&json!({"status": "up"})), Health::Down(_)));
        assert!(matches!(whisper(&json!({"ok": true})), Health::Down(_)));
    }

    /// 2026-12-17 보조 PC 8695 `/stt-title` 실제 응답 모양(합성 음성 「헤이 음악봇 보쿠노코토 틀어줘」).
    #[test]
    fn title_reply_shape() {
        let reply: TitleReply = serde_json::from_str(
            r#"{"ko":"복구노코토","clip":[1.05,2.25],"auto":{"text":"ご視聴ありがとうございました","language":"ja","prob":0.522,"logprob":-0.267,"no_speech":0.0},"ms":2332}"#,
        )
        .unwrap();
        let auto = reply.auto.unwrap();
        assert_eq!(auto.language.as_deref(), Some("ja"));
        assert_eq!(reply.ms, 2332);
        let none: TitleReply =
            serde_json::from_str(r#"{"ko":"","auto":null,"clip":null}"#).unwrap();
        assert!(none.auto.is_none());
    }

    /// 2026-12-16 보조 PC 8695 `/health` 실제 응답(읽기만 함) — gpu·tts 칸이 더 있어도 읽힌다.
    #[test]
    fn health_real_sidecar_reply() {
        let body: Value = serde_json::from_str(
            r#"{"ok":true,"stt":{"loaded":["cuda:large-v3-turbo"],"cuda_cooldown_s":0,"last_error":""},"gpu":{"used_mib":3184,"total_mib":6144,"util_pct":100},"tts":{"melotts":true,"rvc":true,"rvc_models":["teto"]}}"#,
        )
        .unwrap();
        assert_eq!(whisper(&body), ready(WHISPER, true, false));
    }

    #[test]
    fn pcm_is_little_endian() {
        assert_eq!(pcm_bytes(&[1, -2]), vec![1, 0, 0xfe, 0xff]);
    }

    #[test]
    fn url_override_must_be_http() {
        // 환경변수는 프로세스 전역이라 이 시험에서만 만진다.
        unsafe { std::env::set_var(ENV_URL, "ftp://x") };
        assert_eq!(base_url(), DEFAULT_URL);
        unsafe { std::env::set_var(ENV_URL, "http://127.0.0.1:9000/") };
        assert_eq!(base_url(), "http://127.0.0.1:9000");
        unsafe { std::env::remove_var(ENV_URL) };
        assert_eq!(base_url(), DEFAULT_URL);
    }
}
