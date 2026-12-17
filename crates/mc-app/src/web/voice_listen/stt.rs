//! 받아쓰기 서버 — 같은 PC 의 faster-whisper 사이드카(`127.0.0.1:8695`)를 찾아 쓴다.
//!
//! 음성 비서가 띄우는 그 사이드카다(discord-voice-assistant `sidecar/app.py`). 모델을 함께 쓰므로
//! VRAM 이 늘지 않는다. 주소는 **호스트 운영자만** 바꾼다(`MUSICBOT_STT_URL`). 화면에서 임의 주소를
//! 넣게 하지 않는다 — 서버 관리자가 봇 호스트의 내부망을 두드리게 되기 때문이다.
//!
//! - `GET /health` → `{"ok": true, "stt": {"loaded": [...], "cuda_cooldown_s": n, ...}, ...}`
//! - `POST /stt?chain=…` 본문 16 kHz mono s16le → `{"text", "provider", "filtered", "ms"}`
//!
//! 받아쓴 글은 로그에 남기지 않는다(길이·시간·결과 종류만).

use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub const ENV_URL: &str = "MUSICBOT_STT_URL";
pub const DEFAULT_URL: &str = "http://127.0.0.1:8695";
/// GPU 모델만 쓴다. CPU 대체는 게임 PC 의 CPU 를 잡아먹으므로 명시적으로 고르지 않는다.
pub const CHAIN: &str = "local-whisper:cuda:large-v3-turbo";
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

/// `/health` 를 본 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// 아직 안 봤다.
    Unknown,
    /// 연결 안 됨·형식이 다름.
    Down(String),
    /// 응답은 하는데 GPU 받아쓰기를 잠시 쉬는 중(CUDA 오류 뒤 쿨다운).
    Cooling { seconds: u64 },
    /// 쓸 수 있다. `warm` = GPU 모델이 이미 올라가 있다.
    Ready { warm: bool },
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

/// `/health` 응답 해석. 사이드카가 아닌 다른 프로그램이 그 포트에 있으면 `Down`.
pub fn parse_health(body: &Value) -> Health {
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
    if cooldown > 0 {
        return Health::Cooling { seconds: cooldown };
    }
    let warm = stt
        .get("loaded")
        .and_then(Value::as_array)
        .is_some_and(|loaded| {
            loaded
                .iter()
                .filter_map(Value::as_str)
                .any(|model| model.starts_with("cuda:"))
        });
    Health::Ready { warm }
}

pub async fn probe(http: &reqwest::Client, base: &str) -> Health {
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
        Ok(body) => parse_health(&body),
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
    let response = http
        .post(format!("{base}/stt"))
        // keep_kana: 한국어 받아쓰기에 가나가 섞여도(일본어 곡명 「僕のこと」) 환각으로 버리지 않는다.
        // 호출어가 없으면 어차피 버리니 음악봇 쪽에서는 안전하다. 모르는 사이드카는 이 값을 무시한다.
        .query(&[("chain", CHAIN), ("keep_kana", "1")])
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
    response
        .json::<SttResult>()
        .await
        .map_err(|_| "응답 형식이 달라요".to_string())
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
            ("model", CHAIN.to_string()),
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

    #[test]
    fn health_shapes() {
        let ready = json!({"ok": true, "stt": {"loaded": ["cuda:large-v3-turbo"], "cuda_cooldown_s": 0, "last_error": null}});
        assert_eq!(parse_health(&ready), Health::Ready { warm: true });
        let cold = json!({"ok": true, "stt": {"loaded": [], "cuda_cooldown_s": 0}});
        assert_eq!(parse_health(&cold), Health::Ready { warm: false });
        let cooling =
            json!({"ok": true, "stt": {"loaded": ["cuda:large-v3-turbo"], "cuda_cooldown_s": 120}});
        assert_eq!(parse_health(&cooling), Health::Cooling { seconds: 120 });
        assert!(!parse_health(&cooling).usable());
        // 다른 프로그램이 그 포트에 있으면 쓰지 않는다.
        assert!(matches!(
            parse_health(&json!({"status": "up"})),
            Health::Down(_)
        ));
        assert!(matches!(
            parse_health(&json!({"ok": true})),
            Health::Down(_)
        ));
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
        assert_eq!(parse_health(&body), Health::Ready { warm: true });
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
