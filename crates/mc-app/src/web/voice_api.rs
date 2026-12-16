//! 음성 비서 내부 재생 API — `POST /internal/voice/play` 하나.
//!
//! **같은 PC 의 음성 비서만 부르는 길이다.** 웹(`0.0.0.0:8693`)·Cloudflare 터널과 섞지 않으려고
//! 루프백(`127.0.0.1`)에만 따로 리스너를 연다. 바깥 라우터에 붙이면 `host_scope_guard` ·
//! 터널 경로를 하나라도 잘못 건드리는 순간 인터넷에서 곡을 넣을 수 있게 된다.
//!
//! **기본은 꺼짐이다.** `MUSICBOT_VOICE_API=1` 이고 키 파일이 있을 때만 뜬다.
//!
//! 인증은 공유 비밀 키의 HMAC-SHA256 서명이다.
//!
//! ```text
//! X-Voice-Timestamp: <unix 초>
//! X-Voice-Signature: hex(HMAC_SHA256(key, "v1:" + <timestamp> + ":" + <원문 본문 바이트>))
//! ```
//!
//! 서명이 맞아도 타임스탬프가 30초 넘게 어긋나거나 같은 `request_id` 를 다시 쓰면 거부한다.
//! 서명이 통과한 뒤에도 **음성 곡 담기 권한**(서버 관리 콘솔 → 권한 → 「음성으로 곡 담기」,
//! 판정은 `remote::voice_acl`)·사용자당 속도 제한·기존 승인/정지/`search` 규칙을 차례로 거친다.
//!
//! 예전 허용 목록 파일(`voice-api-allow.json`)은 **화면에서 한 번도 저장하지 않은 서버**에만
//! 하위 호환으로 읽는다(매 요청마다 다시 읽는다). 콘솔이 그 목록을 미리 채워 보여 주므로
//! 저장 한 번이면 이관이 끝난다.
//!
//! 곡 처리는 디스코드 `/재생` 과 같은 길이다 — `resolve_input` 으로 한 곡을 찾고,
//! 웹 `api_enqueue` 와 같은 차단·길이·중복·대기열 한도를 본 뒤 `QueueItem::new_user`
//! (실제 요청자 ID)로 넣고 `sync_guild` 한다. 봇이 음성에 없으면 요청자 채널로 들어가고,
//! **다른 채널에 있으면 옮기지 않고 거부한다.** 바로 재생은 없다.
//!
//! **합류는 곡을 담기 전에 실제로 확인한다**(시간 제한 15초). 못 들어가면 `join_failed` 로
//! 답하고 곡은 담지 않는다. 그래서 200 은 "봇이 요청자 채널에 있고 곡이 대기열에 들어갔다"
//! 는 뜻이다 — 곡 받기·재생은 응답 뒤에 돌므로, 받기 실패로 넘어가는 것까지는 알려 주지 않는다.

use super::WebState;
use crate::models::{QueueItem, TrackRef};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 켜는 스위치. `1`/`true`/`on` 이면 켠다.
pub const ENV_ENABLE: &str = "MUSICBOT_VOICE_API";
/// 루프백 포트. 없으면 [`DEFAULT_PORT`].
pub const ENV_PORT: &str = "MUSICBOT_VOICE_API_PORT";
/// 키 파일 경로를 바꿀 때. 없으면 `<data_root>/voice-api-key.secret`.
/// **키 값 자체를 환경변수로 받지 않는다** — 프로세스 목록·덤프에 남는다.
pub const ENV_KEY_FILE: &str = "MUSICBOT_VOICE_API_KEY_FILE";
pub const DEFAULT_KEY_FILE: &str = "voice-api-key.secret";
/// 예전 허용 사용자 목록 파일 경로를 바꿀 때. 없으면 `<data_root>/voice-api-allow.json`.
/// **하위 호환 전용** — 콘솔에서 음성 곡 담기 권한을 저장한 서버에는 안 쓰인다.
pub const ENV_ALLOW_FILE: &str = "MUSICBOT_VOICE_API_ALLOW_FILE";
pub const DEFAULT_ALLOW_FILE: &str = "voice-api-allow.json";
/// 8695 는 같은 PC 의 음성 비서 STT 사이드카가 쓴다 — 겹치면 이쪽 바인드가 실패한다.
pub const DEFAULT_PORT: u16 = 8696;
pub const PLAY_PATH: &str = "/internal/voice/play";
/// 음성 비서가 서버별 켜짐·호출어를 읽어 가는 곳(같은 서명). 설정은 음악봇 콘솔 한 곳에만 있다.
pub const CONFIG_PATH: &str = "/internal/voice/config";
pub const HEADER_TIMESTAMP: &str = "x-voice-timestamp";
pub const HEADER_SIGNATURE: &str = "x-voice-signature";

/// 이보다 짧은 키는 받지 않는다(바이트 수). 32자 무작위 문자열이면 충분하다.
const MIN_KEY_BYTES: usize = 32;
/// 타임스탬프 허용 오차.
const MAX_SKEW: Duration = Duration::from_secs(30);
/// 같은 사람이 이 간격 안에 다시 부르면 거부한다.
const RATE_INTERVAL: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_QUERY_CHARS: usize = 200;
const MAX_REQUEST_ID_CHARS: usize = 128;

// ───────────────────────── 서명 ─────────────────────────

/// RFC 2104 HMAC-SHA256. 의존성을 늘리지 않으려고 `sha2` 위에 직접 짰다(블록 64바이트).
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

/// 길이가 같으면 내용과 무관하게 같은 시간이 걸리는 비교.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn signing_input(timestamp: &str, body: &[u8]) -> Vec<u8> {
    let mut input = Vec::with_capacity(body.len() + timestamp.len() + 4);
    input.extend_from_slice(b"v1:");
    input.extend_from_slice(timestamp.as_bytes());
    input.push(b':');
    input.extend_from_slice(body);
    input
}

/// 보내는 쪽이 붙일 서명(소문자 hex). 음성 비서가 같은 식을 쓴다 — 여기서는 시험만 부른다.
#[cfg(test)]
fn sign(key: &[u8], timestamp: &str, body: &[u8]) -> String {
    hmac_sha256(key, &signing_input(timestamp, body))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let value = value.trim();
    if !value.len().is_multiple_of(2) {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(value.get(index..index + 2)?, 16).ok())
        .collect()
}

// ───────────────────────── 요청·거부 ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayRequest {
    pub guild_id: u64,
    pub user_id: u64,
    pub voice_channel_id: u64,
    pub query: String,
    pub request_id: String,
    pub ts: i64,
}

/// 서명된 본문이 공통으로 가져야 하는 두 칸.
pub trait Envelope {
    fn ts(&self) -> i64;
    fn request_id(&self) -> &str;
}

impl Envelope for PlayRequest {
    fn ts(&self) -> i64 {
        self.ts
    }
    fn request_id(&self) -> &str {
        &self.request_id
    }
}

/// `POST /internal/voice/config` 본문 — 음성 비서 봇의 사용자 ID 와 그 봇이 들어가 있는 서버들.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRequest {
    /// 음성 비서 봇 계정. 음악봇은 같은 채널에 이 봇이 있으면 직접 듣기를 양보한다.
    pub bot_user_id: u64,
    pub guild_ids: Vec<u64>,
    pub request_id: String,
    pub ts: i64,
}

impl Envelope for ConfigRequest {
    fn ts(&self) -> i64 {
        self.ts
    }
    fn request_id(&self) -> &str {
        &self.request_id
    }
}

/// 서버 수 상한 — 본문 8 KiB 안에서 넉넉하다.
const MAX_CONFIG_GUILDS: usize = 200;

fn parse_config_request(body: &[u8]) -> Result<ConfigRequest, VoiceError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| VoiceError::BadRequest("본문이 JSON 이 아니에요.".into()))?;
    let request_id = value
        .get("request_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if request_id.is_empty() || request_id.chars().count() > MAX_REQUEST_ID_CHARS {
        return Err(VoiceError::BadRequest(format!(
            "request_id 는 1~{MAX_REQUEST_ID_CHARS}자여야 해요."
        )));
    }
    let ts = match value.get("ts") {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| VoiceError::BadRequest("ts 가 없어요.".into()))?;
    let guilds = value
        .get("guild_ids")
        .and_then(Value::as_array)
        .ok_or_else(|| VoiceError::BadRequest("guild_ids 배열이 없어요.".into()))?;
    if guilds.len() > MAX_CONFIG_GUILDS {
        return Err(VoiceError::BadRequest(format!(
            "guild_ids 는 {MAX_CONFIG_GUILDS}개까지예요."
        )));
    }
    let mut guild_ids = Vec::with_capacity(guilds.len());
    for guild in guilds {
        let id = match guild {
            Value::String(text) => text.trim().parse::<u64>().ok(),
            Value::Number(number) => number.as_u64(),
            _ => None,
        }
        .filter(|id| *id != 0)
        .ok_or_else(|| VoiceError::BadRequest("guild_ids 에 올바르지 않은 ID 가 있어요.".into()))?;
        if !guild_ids.contains(&id) {
            guild_ids.push(id);
        }
    }
    Ok(ConfigRequest {
        bot_user_id: id_field(&value, "bot_user_id")?,
        guild_ids,
        request_id,
        ts,
    })
}

/// Discord ID 는 JS 안전 정수를 넘으니 문자열로도 받는다.
fn id_field(body: &Value, key: &str) -> Result<u64, VoiceError> {
    let value = body
        .get(key)
        .ok_or_else(|| VoiceError::BadRequest(format!("{key} 가 없어요.")))?;
    let parsed = match value {
        Value::String(text) => text.trim().parse().ok(),
        Value::Number(number) => number.as_u64(),
        _ => None,
    };
    parsed
        .filter(|id| *id != 0)
        .ok_or_else(|| VoiceError::BadRequest(format!("{key} 가 올바른 ID 가 아니에요.")))
}

fn parse_request(body: &[u8]) -> Result<PlayRequest, VoiceError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| VoiceError::BadRequest("본문이 JSON 이 아니에요.".into()))?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let query = text("query");
    if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
        return Err(VoiceError::BadRequest(format!(
            "query 는 1~{MAX_QUERY_CHARS}자여야 해요."
        )));
    }
    let request_id = text("request_id");
    if request_id.is_empty() || request_id.chars().count() > MAX_REQUEST_ID_CHARS {
        return Err(VoiceError::BadRequest(format!(
            "request_id 는 1~{MAX_REQUEST_ID_CHARS}자여야 해요."
        )));
    }
    let ts = match value.get("ts") {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| VoiceError::BadRequest("ts 가 없어요.".into()))?;
    Ok(PlayRequest {
        guild_id: id_field(&value, "guild_id")?,
        user_id: id_field(&value, "user_id")?,
        voice_channel_id: id_field(&value, "voice_channel_id")?,
        query,
        request_id,
        ts,
    })
}

/// 거부 사유. `code()` 가 음성 비서와 맞춘 계약이다 — 바꾸면 그쪽도 같이 바꾼다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceError {
    /// 서명 없음·틀림·헤더와 본문 타임스탬프 불일치.
    Unauthorized,
    /// 타임스탬프가 허용 오차 밖.
    Expired,
    /// 같은 `request_id` 재사용.
    Replayed,
    BadRequest(String),
    /// 허용 사용자 목록에 없음.
    NotAllowed,
    RateLimited { retry_after_secs: u64 },
    /// 봇이 그 서버에 없거나 서버가 승인되지 않음.
    GuildUnavailable(String),
    /// 요청자가 음성 채널에 없거나, 보낸 채널이 실제 채널과 다름.
    NotInVoice,
    /// 봇이 이미 다른 음성 채널에 있다. 옮기지 않는다.
    OtherChannel,
    Suspended(String),
    /// 서버 권한 규칙(곡 담기)에 막힘.
    Forbidden(String),
    NotFound(String),
    Blocked(String),
    TooLong { max_seconds: i32 },
    Duplicate,
    QueueFull(String),
    /// 재생목록·앨범 링크. 펼치기 전에 거절한다.
    Unsupported,
    /// 요청자 채널에 들어가지 못했다(시간 초과 포함). 이때는 곡을 담지 않는다.
    JoinFailed(String),
    /// 서버 관리 콘솔에서 이 서버의 「헤이 음악봇」을 꺼 두었다.
    Disabled,
    /// 같은 사람의 같은 말을 다른 길(음성 비서 경유 ↔ 직접 듣기)이 방금 받았다. 계약상 `duplicate`.
    RecentDuplicate,
}

impl VoiceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Expired => "expired",
            Self::Replayed => "replayed",
            Self::BadRequest(_) => "bad_request",
            Self::NotAllowed => "not_allowed",
            Self::RateLimited { .. } => "rate_limited",
            Self::GuildUnavailable(_) => "guild_unavailable",
            Self::NotInVoice => "not_in_voice",
            Self::OtherChannel => "other_channel",
            Self::Suspended(_) => "suspended",
            Self::Forbidden(_) => "forbidden",
            Self::NotFound(_) => "not_found",
            Self::Blocked(_) => "blocked",
            Self::TooLong { .. } => "too_long",
            Self::Duplicate => "duplicate",
            Self::QueueFull(_) => "queue_full",
            Self::Unsupported => "unsupported",
            Self::JoinFailed(_) => "join_failed",
            Self::Disabled => "disabled",
            Self::RecentDuplicate => "duplicate",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized | Self::Expired => StatusCode::UNAUTHORIZED,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::NotAllowed
            | Self::GuildUnavailable(_)
            | Self::Suspended(_)
            | Self::Forbidden(_)
            | Self::Disabled => StatusCode::FORBIDDEN,
            Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Blocked(_) | Self::TooLong { .. } | Self::Unsupported => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::JoinFailed(_) => StatusCode::BAD_GATEWAY,
            Self::Replayed
            | Self::NotInVoice
            | Self::OtherChannel
            | Self::Duplicate
            | Self::RecentDuplicate
            | Self::QueueFull(_) => StatusCode::CONFLICT,
        }
    }

    /// 사람에게 읽어 줄 수 있는 한 문장.
    pub fn message(&self) -> String {
        match self {
            Self::Unauthorized => "서명이 없거나 틀렸어요.".into(),
            Self::Expired => "요청 시각이 너무 오래됐어요.".into(),
            Self::Replayed => "이미 처리한 요청이에요.".into(),
            Self::BadRequest(reason)
            | Self::GuildUnavailable(reason)
            | Self::Suspended(reason)
            | Self::Forbidden(reason)
            | Self::NotFound(reason)
            | Self::Blocked(reason)
            | Self::QueueFull(reason)
            | Self::JoinFailed(reason) => reason.clone(),
            Self::Unsupported => "재생목록은 음성 요청으로 담을 수 없어요. 한 곡을 말해 주세요.".into(),
            Self::NotAllowed => "이 서버에서 음성으로 곡을 담을 수 있게 허용되지 않았어요.".into(),
            Self::Disabled => "이 서버는 서버 관리 콘솔에서 음성으로 곡 담기를 꺼 두었어요.".into(),
            Self::RateLimited { retry_after_secs } => {
                format!("너무 자주 불렀어요. {retry_after_secs}초 뒤에 다시 해 주세요.")
            }
            Self::NotInVoice => "먼저 음성 채널에 들어가 주세요.".into(),
            Self::OtherChannel => "봇이 다른 음성 채널에서 재생 중이에요.".into(),
            Self::TooLong { max_seconds } => format!("허용 곡 길이({max_seconds}초)를 넘었어요."),
            Self::Duplicate => "이미 지금 재생 중이거나 대기열에 있는 곡이에요.".into(),
            Self::RecentDuplicate => "방금 같은 요청을 이미 받았어요.".into(),
        }
    }

    fn into_response(self) -> Response {
        let mut body = json!({
            "ok": false,
            "code": self.code(),
            "message": self.message(),
        });
        if let Self::RateLimited { retry_after_secs } = &self {
            body["retryAfterSeconds"] = json!(retry_after_secs);
        }
        (self.status(), axum::Json(body)).into_response()
    }
}

/// 담긴 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub item_id: String,
    pub title: String,
    pub duration_seconds: Option<u64>,
    pub queue_position: Option<usize>,
    /// 이번 요청으로 봇이 요청자 채널에 들어갔는가.
    pub joined: bool,
}

// ───────────────────────── 문지기 ─────────────────────────

/// 음성으로 곡 담기의 **공통 판정 상태** — 속도 제한·길드 잠금·방금 담은 요청 기억.
///
/// 음성 비서 경유(8696)와 음악봇 직접 듣기(`voice_listen`)가 **같은 것**을 쓴다. 같은 사람의 같은
/// 말을 두 길이 동시에 처리해도 하나만 담기게 하는 마지막 그물이다([`VoicePolicy::claim_recent`]).
#[derive(Default)]
pub struct VoicePolicy {
    last_request: Mutex<HashMap<(u64, u64), Instant>>,
    /// **길드별** 잠금. 봇 채널 확인 → 합류 → 담기를 한 줄로 세운다. 서로 다른 채널의
    /// 두 요청이 동시에 "봇이 없다" 를 보고 각자 봇을 끌어가는 일을 막는다.
    /// 검색·다운로드·알림은 이 잠금 밖에서 한다 — 한 서버의 느린 곡이 다른 서버를 막지 않게.
    guild_locks: Mutex<HashMap<u64, Arc<tokio::sync::Mutex<()>>>>,
    /// (서버, 사람, 정규화한 검색어) → 처리를 시작한 시각. 두 길이 같은 발화를 각각 받아써도
    /// 먼저 온 쪽만 담고 뒤쪽은 `duplicate` 로 끝난다.
    recent: Mutex<HashMap<(u64, u64, String), Instant>>,
}

/// 같은 요청을 같은 것으로 보는 시간. 두 받아쓰기가 끝나는 시각 차이(수 초)를 넉넉히 덮는다.
const RECENT_WINDOW: Duration = Duration::from_secs(20);

impl VoicePolicy {
    /// 프로세스 하나에 하나 — 두 길이 같은 상태를 보게.
    pub fn shared() -> Arc<VoicePolicy> {
        static SHARED: std::sync::OnceLock<Arc<VoicePolicy>> = std::sync::OnceLock::new();
        SHARED
            .get_or_init(|| Arc::new(VoicePolicy::default()))
            .clone()
    }

    fn guild_lock(&self, guild_id: u64) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.guild_locks.lock().unwrap();
        // 아무도 안 쥔 잠금은 치운다(길드 수만큼만 남는다 — 그래도 가볍게 유지).
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks.entry(guild_id).or_default().clone()
    }

    fn take_rate(&self, guild_id: u64, user_id: u64, now: Instant) -> Result<(), VoiceError> {
        let mut last = self.last_request.lock().unwrap();
        last.retain(|_, at| now.duration_since(*at) < RATE_INTERVAL);
        if let Some(at) = last.get(&(guild_id, user_id)) {
            let left = RATE_INTERVAL.saturating_sub(now.duration_since(*at));
            // 올림한다 — 내림하면 그 초에 다시 불러도 또 막힌다.
            return Err(VoiceError::RateLimited {
                retry_after_secs: left.as_millis().div_ceil(1000).max(1) as u64,
            });
        }
        last.insert((guild_id, user_id), now);
        Ok(())
    }

    /// 같은 사람의 같은 검색어를 방금 다른 길에서 받았으면 `Duplicate`. 아니면 자리를 잡는다.
    pub fn claim_recent(
        &self,
        guild_id: u64,
        user_id: u64,
        query: &str,
        now: Instant,
    ) -> Result<(), VoiceError> {
        let key = (guild_id, user_id, recent_key(query));
        let mut recent = self.recent.lock().unwrap();
        recent.retain(|_, at| now.duration_since(*at) < RECENT_WINDOW);
        if recent.contains_key(&key) {
            return Err(VoiceError::RecentDuplicate);
        }
        recent.insert(key, now);
        Ok(())
    }

    /// 담기에 실패했으면 자리를 돌려준다(다른 길이 다시 시도할 수 있게).
    fn release_recent(&self, guild_id: u64, user_id: u64, query: &str) {
        self.recent
            .lock()
            .unwrap()
            .remove(&(guild_id, user_id, recent_key(query)));
    }
}

/// 띄어쓰기·문장부호·대소문자 차이는 같은 요청으로 본다(두 받아쓰기가 조금 다르게 적는다).
fn recent_key(query: &str) -> String {
    query
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 서명·재사용·허용 목록. 디스코드와 무관한 부분이라 그대로 시험한다.
pub struct VoiceGate {
    key: Vec<u8>,
    allow_file: PathBuf,
    seen_requests: Mutex<HashMap<String, Instant>>,
    policy: Arc<VoicePolicy>,
}

impl std::fmt::Debug for VoiceGate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 키는 절대 찍지 않는다.
        formatter
            .debug_struct("VoiceGate")
            .field("allow_file", &self.allow_file)
            .finish_non_exhaustive()
    }
}

impl VoiceGate {
    /// 시험용 — 판정 상태를 따로 갖는다.
    #[cfg(test)]
    pub fn new(key: Vec<u8>, allow_file: PathBuf) -> Self {
        Self::with_policy(key, allow_file, Arc::new(VoicePolicy::default()))
    }

    pub fn with_policy(key: Vec<u8>, allow_file: PathBuf, policy: Arc<VoicePolicy>) -> Self {
        Self {
            key,
            allow_file,
            seen_requests: Mutex::new(HashMap::new()),
            policy,
        }
    }

    #[cfg(test)]
    fn guild_lock(&self, guild_id: u64) -> Arc<tokio::sync::Mutex<()>> {
        self.policy.guild_lock(guild_id)
    }

    #[cfg(test)]
    fn take_rate(&self, guild_id: u64, user_id: u64, now: Instant) -> Result<(), VoiceError> {
        self.policy.take_rate(guild_id, user_id, now)
    }

    /// 서명 → 본문 → 타임스탬프 → 재사용 순. 서명이 맞기 전에는 본문을 믿지 않는다.
    fn verify(
        &self,
        timestamp: Option<&str>,
        signature: Option<&str>,
        body: &[u8],
        now_unix: i64,
        now: Instant,
    ) -> Result<PlayRequest, VoiceError> {
        self.verify_with(timestamp, signature, body, now_unix, now, parse_request)
    }

    /// 서명·시각·재사용 검사는 모든 내부 경로가 같다. 본문 해석만 경로마다 다르다.
    fn verify_with<T>(
        &self,
        timestamp: Option<&str>,
        signature: Option<&str>,
        body: &[u8],
        now_unix: i64,
        now: Instant,
        parse: impl Fn(&[u8]) -> Result<T, VoiceError>,
    ) -> Result<T, VoiceError>
    where
        T: Envelope,
    {
        let timestamp = timestamp.map(str::trim).ok_or(VoiceError::Unauthorized)?;
        let given = signature
            .and_then(decode_hex)
            .ok_or(VoiceError::Unauthorized)?;
        let expected = hmac_sha256(&self.key, &signing_input(timestamp, body));
        if !constant_time_eq(&given, &expected) {
            return Err(VoiceError::Unauthorized);
        }
        let header_ts: i64 = timestamp.parse().map_err(|_| VoiceError::Unauthorized)?;
        let request = parse(body)?;
        if request.ts() != header_ts {
            return Err(VoiceError::Unauthorized);
        }
        if now_unix.abs_diff(header_ts) > MAX_SKEW.as_secs() {
            return Err(VoiceError::Expired);
        }
        let mut seen = self.seen_requests.lock().unwrap();
        // 허용 오차 두 배가 지난 ID 는 어차피 타임스탬프에서 걸린다.
        seen.retain(|_, at| now.duration_since(*at) <= MAX_SKEW * 2);
        if seen.contains_key(request.request_id()) {
            return Err(VoiceError::Replayed);
        }
        seen.insert(request.request_id().to_string(), now);
        Ok(request)
    }

    /// 예전 허용 목록 파일의 이 서버 사용자들. 매 요청마다 다시 읽는다.
    /// 파일이 없거나 깨졌으면 빈 목록 — 그때는 콘솔 설정(과 기본값)만으로 판정한다.
    fn legacy_users(&self, guild_id: u64) -> Vec<u64> {
        legacy_users_in(&self.allow_file, guild_id)
    }
}

/// 예전 허용 목록 파일 경로(환경변수 → `<data_root>/voice-api-allow.json`).
pub fn legacy_allow_path(data_root: &Path) -> PathBuf {
    path_from_env(ENV_ALLOW_FILE, data_root, DEFAULT_ALLOW_FILE)
}

/// 파일의 한 서버 사용자 목록. 못 읽으면 빈 목록.
pub fn legacy_users_in(path: &Path, guild_id: u64) -> Vec<u64> {
    load_allow_list(path)
        .ok()
        .and_then(|mut list| list.remove(&guild_id))
        .unwrap_or_default()
}

/// `{"guilds": {"<guild_id>": ["<user_id>", ...]}}`. ID 는 문자열·숫자 둘 다 받는다.
fn load_allow_list(path: &Path) -> Result<HashMap<u64, Vec<u64>>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let guilds = value
        .get("guilds")
        .and_then(Value::as_object)
        .ok_or("guilds 객체가 없어요.")?;
    let as_id = |value: &Value| match value {
        Value::String(text) => text.trim().parse::<u64>().ok(),
        Value::Number(number) => number.as_u64(),
        _ => None,
    };
    Ok(guilds
        .iter()
        .filter_map(|(guild, users)| {
            let guild = guild.trim().parse::<u64>().ok()?;
            let users = users.as_array()?.iter().filter_map(as_id).collect();
            Some((guild, users))
        })
        .collect())
}

// ───────────────────────── 디스코드 쪽 ─────────────────────────

/// 디스코드·플레이어와 닿는 부분. 실제로는 [`AppVoiceHost`], 시험에서는 가짜를 꽂는다.
pub trait VoiceHost: Send + Sync {
    /// 음성 비서 경유 요청을 받는 서버인가(콘솔의 「헤이 음악봇」 켜기). 직접 듣기는 따로 거른다.
    fn relay_enabled(&self, _guild_id: u64) -> bool {
        true
    }
    /// 요청자가 **지금** 들어가 있는 음성 채널(게이트웨이 캐시).
    fn requester_channel(&self, guild_id: u64, user_id: u64) -> Option<u64>;
    /// 봇이 실제로 연결된 음성 채널(songbird 라이브 연결).
    fn bot_channel(&self, guild_id: u64) -> BoxFuture<'_, Option<u64>>;
    /// 음성 곡 담기 권한(`remote::voice_acl`). `legacy` 는 예전 파일의 이 서버 사용자들.
    fn voice_allowed(&self, guild_id: u64, user_id: u64, legacy: &[u64]) -> Result<(), VoiceError>;
    /// 서버 승인·정지·곡 담기 권한 규칙.
    fn check_access(&self, guild_id: u64, user_id: u64) -> Result<(), VoiceError>;
    /// 한 곡 검색. 재생목록 링크는 이미 [`reject_collection`] 에서 걸렀다.
    fn resolve<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<TrackRef, VoiceError>>;
    /// 합류 **전에** 보는 판정 — 차단·길이와, 잠금 없이 읽은 대기열로 본 중복·한도.
    /// 담을 수 없는 곡 때문에 봇이 괜히 들어오는 일을 막는다. 확정은 [`Self::enqueue`] 가 한다.
    fn precheck<'a>(
        &'a self,
        guild_id: u64,
        user_id: u64,
        track: &'a TrackRef,
    ) -> BoxFuture<'a, Result<(), VoiceError>>;
    /// 요청자 채널에 실제로 들어가고(시간 제한), 들어간 것을 확인한 뒤 그 채널로 묶는다.
    /// 확인하지 못하면 `JoinFailed` 이고 아무것도 남기지 않는다.
    fn join(&self, guild_id: u64, channel_id: u64) -> BoxFuture<'_, Result<(), VoiceError>>;
    /// 방금 들어갔는데 곡을 못 담았을 때 되돌린다.
    fn leave(&self, guild_id: u64) -> BoxFuture<'_, ()>;
    /// 중복·한도 판정과 삽입을 같은 잠금 안에서 한다(웹 `api_enqueue` 와 같은 길).
    fn enqueue(
        &self,
        guild_id: u64,
        user_id: u64,
        track: TrackRef,
    ) -> BoxFuture<'_, Result<Queued, VoiceError>>;
    /// 재생 맞추기·대기열 방송·알림. **기다리지 않는다** — 다운로드가 응답을 붙잡지 않게.
    fn after_enqueue(&self, guild_id: u64, user_id: u64, queued: &Queued);
}

/// 봇이 어디 있든 요청자 채널과 맞춰 본다. 다른 채널이면 거부, 없으면 합류할 채널.
fn plan_join(bot: Option<u64>, requester: u64) -> Result<Option<u64>, VoiceError> {
    match bot {
        Some(channel) if channel == requester => Ok(None),
        Some(_) => Err(VoiceError::OtherChannel),
        None => Ok(Some(requester)),
    }
}

/// 재생목록·앨범 링크는 **펼치기 전에** 거절한다. 펼치는 것만으로 yt-dlp 가 수십 초를 쓴다.
fn reject_collection(query: &str) -> Result<(), VoiceError> {
    use crate::media::resolver::{self, Resolved};
    if resolver::can_resolve(query)
        && matches!(resolver::resolve(query), Ok(Resolved::Collection(_)))
    {
        return Err(VoiceError::Unsupported);
    }
    Ok(())
}

/// 요청 하나의 전체 판정. HTTP 와 시계를 떼어 내 시험이 그대로 부른다.
pub async fn handle_play(
    gate: &VoiceGate,
    host: &dyn VoiceHost,
    timestamp: Option<&str>,
    signature: Option<&str>,
    body: &[u8],
    now_unix: i64,
    now: Instant,
) -> Result<Queued, VoiceError> {
    let request = gate.verify(timestamp, signature, body, now_unix, now)?;
    if !host.relay_enabled(request.guild_id) {
        return Err(VoiceError::Disabled);
    }
    let legacy = gate.legacy_users(request.guild_id);
    handle_request(&gate.policy, host, &legacy, request, now).await
}

/// 서명이 끝난(또는 서명이 필요 없는 같은 프로세스의) 요청 판정 — 음성 비서 경유와 음악봇 직접
/// 듣기가 **같은 함수**를 지난다. 권한·속도 제한·같은 채널·대기열 한도가 한 곳에만 있다.
///
/// 잠금은 **길드별**이고 합류·담기만 감싼다. 검색은 잠금 밖, 재생 맞추기(다운로드)와
/// 알림은 응답 뒤에 돈다.
pub async fn handle_request(
    policy: &VoicePolicy,
    host: &dyn VoiceHost,
    legacy: &[u64],
    request: PlayRequest,
    now: Instant,
) -> Result<Queued, VoiceError> {
    let (guild_id, user_id) = (request.guild_id, request.user_id);
    host.voice_allowed(guild_id, user_id, legacy)?;
    // 다른 길이 방금 같은 말을 받았으면 여기서 끝(속도 제한보다 먼저 — 이쪽이 더 정확한 답이다).
    policy.claim_recent(guild_id, user_id, &request.query, now)?;
    let result = admit(policy, host, &request, now).await;
    if result.is_err() {
        policy.release_recent(guild_id, user_id, &request.query);
    }
    result
}

async fn admit(
    policy: &VoicePolicy,
    host: &dyn VoiceHost,
    request: &PlayRequest,
    now: Instant,
) -> Result<Queued, VoiceError> {
    let (guild_id, user_id) = (request.guild_id, request.user_id);
    policy.take_rate(guild_id, user_id, now)?;
    // 음성이 들린 채널과 디스코드가 아는 채널이 다르면 받지 않는다.
    if host.requester_channel(guild_id, user_id) != Some(request.voice_channel_id) {
        return Err(VoiceError::NotInVoice);
    }
    // 느린 검색 전에 한 번 거른다. 확정은 아래 잠금 안에서 다시 본다.
    plan_join(host.bot_channel(guild_id).await, request.voice_channel_id)?;
    host.check_access(guild_id, user_id)?;
    reject_collection(&request.query)?;
    let track = host.resolve(&request.query).await?;
    host.precheck(guild_id, user_id, &track).await?;

    let lock = policy.guild_lock(guild_id);
    let held = lock.lock().await;
    let join = plan_join(host.bot_channel(guild_id).await, request.voice_channel_id)?;
    if let Some(channel) = join {
        host.join(guild_id, channel).await?;
    }
    let mut queued = match host.enqueue(guild_id, user_id, track).await {
        Ok(queued) => queued,
        Err(error) => {
            // 들어오자마자 담을 곡이 없어졌다(잠금 밖에서 다른 길로 같은 곡이 들어온 경우).
            // 빈손으로 채널에 앉아 있지 않게 되돌린다.
            if join.is_some() {
                host.leave(guild_id).await;
            }
            return Err(error);
        }
    };
    drop(held);
    queued.joined = join.is_some();
    host.after_enqueue(guild_id, user_id, &queued);
    Ok(queued)
}

/// `POST /internal/voice/config` 판정 — 서명 확인 뒤 비서 봇을 기억하고 서버별 설정을 돌려준다.
pub fn handle_config(
    gate: &VoiceGate,
    timestamp: Option<&str>,
    signature: Option<&str>,
    body: &[u8],
    now_unix: i64,
    now: Instant,
) -> Result<ConfigRequest, VoiceError> {
    gate.verify_with(
        timestamp,
        signature,
        body,
        now_unix,
        now,
        parse_config_request,
    )
}

/// 대기열 판정 결과를 음성 API 오류로.
fn queue_error(reject: super::remote::QueueReject) -> VoiceError {
    use super::remote::QueueReject;
    match reject {
        QueueReject::Duplicate => VoiceError::Duplicate,
        QueueReject::UserFull(limit) => {
            VoiceError::QueueFull(format!("한 사람이 담을 수 있는 {limit}곡을 다 채웠어요."))
        }
        QueueReject::GuildFull(limit) => {
            VoiceError::QueueFull(format!("서버 대기열 {limit}곡이 꽉 찼어요."))
        }
    }
}

/// 합류를 기다리는 최대 시간. songbird 는 게이트웨이 응답이 안 오면 오래 매달린다.
const JOIN_TIMEOUT: Duration = Duration::from_secs(15);
/// 합류 뒤 게이트웨이 캐시가 따라올 때까지 기다리는 시간. 캐시가 "음성에 없음" 이면
/// `sync_guild` 가 웹 가상 재생 쪽으로 빠질 수 있다.
const CACHE_SETTLE: Duration = Duration::from_secs(5);

/// 실제 봇에 붙는 판.
pub struct AppVoiceHost {
    pub state: Arc<WebState>,
}

impl AppVoiceHost {
    /// 캐시에서 이 사람의 멤버 정보 — 특권 인텐트가 없으면 음성 상태에 실린 것으로 대신한다.
    fn member(&self, guild_id: u64, user_id: u64) -> Option<serenity::all::Member> {
        use serenity::all::{GuildId, UserId};
        let cache = self.state.app.discord_cache.get()?;
        let guild = cache.guild(GuildId::new(guild_id))?;
        let user = UserId::new(user_id);
        guild.members.get(&user).cloned().or_else(|| {
            guild
                .voice_states
                .get(&user)
                .and_then(|voice| voice.member.clone())
        })
    }

    fn display_name(&self, guild_id: u64, user_id: u64) -> String {
        self.member(guild_id, user_id)
            .map(|member| member.display_name().to_string())
            .unwrap_or_else(|| "음성 요청".into())
    }

    fn audit_reject(&self, guild_id: u64, user_id: u64, track: &TrackRef, error: &VoiceError) {
        let reason = match error {
            VoiceError::Blocked(_) => "blacklisted",
            VoiceError::TooLong { .. } => "track_too_long",
            VoiceError::Duplicate => "duplicate",
            _ => "queue_limit",
        };
        super::remote::audit_failure_as(
            &self.state,
            guild_id,
            user_id,
            &self.display_name(guild_id, user_id),
            "queue.add",
            Some(track.display_title()),
            reason,
        );
    }

    /// 서버 관리자 판정 — 리모컨 멤버 목록과 같은 식(소유자·ADMINISTRATOR·MANAGE_GUILD·관리자 역할).
    fn member_context(
        &self,
        guild_id: u64,
        user_id: u64,
        settings: &crate::remote::RemoteGuildSettings,
    ) -> (super::remote::MemberContext, bool) {
        use serenity::all::{GuildId, Permissions, RoleId};
        let member = self.member(guild_id, user_id);
        let roles_known = member.is_some();
        let role_ids: Vec<u64> = member
            .as_ref()
            .map(|member| member.roles.iter().map(|role| role.get()).collect())
            .unwrap_or_default();
        let guild_admin = self
            .state
            .app
            .discord_cache
            .get()
            .and_then(|cache| cache.guild(GuildId::new(guild_id)))
            .is_some_and(|guild| {
                guild.owner_id.get() == user_id
                    || role_ids.iter().chain(std::iter::once(&guild_id)).any(|role| {
                        guild.roles.get(&RoleId::new(*role)).is_some_and(|role| {
                            role.permissions.contains(Permissions::ADMINISTRATOR)
                                || role.permissions.contains(Permissions::MANAGE_GUILD)
                        })
                    })
            });
        let is_admin = super::remote::is_owner_user(&self.state, user_id)
            || guild_admin
            || role_ids
                .iter()
                .any(|role| settings.manager_roles().contains(role));
        (
            super::remote::MemberContext {
                is_admin,
                // 요청자 채널 = 봇 채널(또는 봇이 곧 그 채널로 들어간다)은 위에서 이미 확인했다.
                same_voice_channel: true,
                bot_in_voice: true,
                role_ids,
            },
            roles_known,
        )
    }
}

impl VoiceHost for AppVoiceHost {
    fn relay_enabled(&self, guild_id: u64) -> bool {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        crate::remote::voice_acl::relay_enabled(settings.voice_listen.as_ref())
    }

    fn requester_channel(&self, guild_id: u64, user_id: u64) -> Option<u64> {
        use serenity::all::{GuildId, UserId};
        let cache = self.state.app.discord_cache.get()?;
        let guild = cache.guild(GuildId::new(guild_id))?;
        guild
            .voice_states
            .get(&UserId::new(user_id))
            .and_then(|voice| voice.channel_id)
            .map(|channel| channel.get())
    }

    fn bot_channel(&self, guild_id: u64) -> BoxFuture<'_, Option<u64>> {
        Box::pin(crate::commands::handlers::bot_live_voice_channel(
            &self.state.app,
            guild_id,
        ))
    }

    fn voice_allowed(&self, guild_id: u64, user_id: u64, legacy: &[u64]) -> Result<(), VoiceError> {
        use crate::remote::voice_acl::{VoiceSource, VoiceSubject, decide};
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        let global_default = self.state.app.db.load_global_settings().voice_request_default;
        let member = self.member(guild_id, user_id);
        let role_ids: Vec<u64> = member
            .as_ref()
            .map(|member| member.roles.iter().map(|role| role.get()).collect())
            .unwrap_or_default();
        let verdict = decide(
            settings.voice_request.as_ref(),
            legacy,
            global_default,
            VoiceSubject {
                user_id,
                role_ids: &role_ids,
                roles_known: member.is_some(),
            },
        );
        if verdict.allowed {
            return Ok(());
        }
        if verdict.source == VoiceSource::RolesUnknown {
            return Err(VoiceError::Forbidden(
                "역할을 확인하지 못해 음성 곡 담기 권한을 판정할 수 없어요.".into(),
            ));
        }
        Err(VoiceError::NotAllowed)
    }

    fn check_access(&self, guild_id: u64, user_id: u64) -> Result<(), VoiceError> {
        use crate::remote::SuspensionScope;
        let app = &self.state.app;
        if !super::remote::bot_in_guild(&self.state, guild_id) {
            return Err(VoiceError::GuildUnavailable("봇이 이 Discord 서버에 없어요.".into()));
        }
        if !super::remote::is_owner_user(&self.state, user_id) {
            let approval = app
                .remote
                .guild_approval(guild_id)
                .map(|row| row.status)
                .unwrap_or_default();
            if !approval.is_usable() {
                return Err(VoiceError::GuildUnavailable(approval.reason().into()));
            }
        }
        if let Some(hit) = app
            .remote
            .active_suspensions(guild_id, user_id)
            .into_iter()
            .find(|item| matches!(item.scope, SuspensionScope::Queue | SuspensionScope::All))
        {
            return Err(VoiceError::Suspended(format!(
                "{} 정지 중이에요.{}",
                hit.scope.label(),
                hit.reason
                    .as_deref()
                    .map(|reason| format!(" 사유: {reason}"))
                    .unwrap_or_default()
            )));
        }
        let settings = app.remote.load_guild_settings(guild_id);
        let (member, roles_known) = self.member_context(guild_id, user_id, &settings);
        let rule = settings.search_rule;
        if super::remote::permission_allowed("search", rule, &settings, &member) {
            return Ok(());
        }
        Err(VoiceError::Forbidden(if !roles_known && rule.needs_roles() {
            "역할을 확인하지 못해 곡 담기 권한을 판정할 수 없어요.".into()
        } else {
            "이 서버에서 대기열에 곡을 담을 권한이 없어요.".into()
        }))
    }

    fn resolve<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<TrackRef, VoiceError>> {
        use crate::commands::handlers::{ResolveOutcome, resolve_input};
        Box::pin(async move {
            match resolve_input(&self.state.app, query).await {
                Ok(ResolveOutcome::Single(mut track)) => {
                    track.ensure_source_url();
                    Ok(track)
                }
                // `reject_collection` 이 못 알아본 모양이라도 여기서 한 번 더 막는다.
                Ok(ResolveOutcome::Collection(_)) => Err(VoiceError::Unsupported),
                Err(reason) => Err(VoiceError::NotFound(reason)),
            }
        })
    }

    fn precheck<'a>(
        &'a self,
        guild_id: u64,
        user_id: u64,
        track: &'a TrackRef,
    ) -> BoxFuture<'a, Result<(), VoiceError>> {
        Box::pin(async move {
            let app = &self.state.app;
            let settings = app.remote.load_guild_settings(guild_id);
            let verdict = if let Some(rule) = app.blacklist.try_get_blocker(guild_id, track) {
                Err(VoiceError::Blocked(format!(
                    "차단 규칙 때문에 담을 수 없어요: {}",
                    crate::blacklist::Blacklist::describe_rule(&rule)
                )))
            } else if super::remote::track_too_long(settings.max_track_seconds, track) {
                Err(VoiceError::TooLong {
                    max_seconds: settings.max_track_seconds,
                })
            } else {
                let player = app.player.get_state(guild_id).await;
                super::remote::queue_admission(track, &player, user_id, &settings)
                    .map_err(queue_error)
            };
            if let Err(error) = &verdict {
                self.audit_reject(guild_id, user_id, track, error);
            }
            verdict
        })
    }

    fn join(&self, guild_id: u64, channel_id: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
        Box::pin(async move {
            let app = &self.state.app;
            let failed = |reason: String| {
                app.log.warn(
                    "VoiceApi",
                    &format!("Voice request could not join channel {channel_id} in guild {guild_id}: {reason}"),
                );
                VoiceError::JoinFailed(format!("음성 채널에 들어가지 못했어요: {reason}"))
            };
            let Some(manager) = app.songbird.get() else {
                return Err(failed("음성 엔진이 아직 준비되지 않았어요".into()));
            };
            let (Some(gid), Some(cid)) = (
                std::num::NonZeroU64::new(guild_id),
                std::num::NonZeroU64::new(channel_id),
            ) else {
                return Err(failed("잘못된 ID".into()));
            };
            let gid = songbird::id::GuildId(gid);
            crate::web::voice_listen::prepare_call(app, guild_id).await;
            let joined =
                tokio::time::timeout(JOIN_TIMEOUT, manager.join(gid, songbird::id::ChannelId(cid)))
                    .await;
            let problem = match joined {
                Err(_) => Some(format!("{}초 안에 연결되지 않았어요", JOIN_TIMEOUT.as_secs())),
                Ok(Err(error)) => Some(error.to_string()),
                Ok(Ok(_)) => {
                    // 돌아왔다고 믿지 않고 라이브 연결을 직접 본다.
                    let live =
                        crate::commands::handlers::bot_live_voice_channel(app, guild_id).await;
                    (live != Some(channel_id)).then(|| "연결을 확인하지 못했어요".to_string())
                }
            };
            if let Some(problem) = problem {
                // 반쯤 붙은 연결을 남기지 않는다.
                let _ = manager.remove(gid).await;
                return Err(failed(problem));
            }
            // 게이트웨이 캐시가 따라오기를 잠깐 기다린다. `sync_guild` 는 캐시로 "봇이 음성에
            // 있나" 를 보고, 없다고 보면 웹 가상 재생으로 빠질 수 있다.
            let settle = Instant::now();
            while crate::web::remote::bot_voice_status_of(app, guild_id).channel_id
                != Some(channel_id)
            {
                if settle.elapsed() >= CACHE_SETTLE {
                    app.log.warn(
                        "VoiceApi",
                        &format!("Joined {channel_id} in guild {guild_id}, but the gateway cache has not caught up yet."),
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            app.player.connect_voice(guild_id, channel_id).await;
            app.log.info(
                "VoiceApi",
                &format!("Joined requester channel {channel_id} in guild {guild_id} (voice request)."),
            );
            Ok(())
        })
    }

    fn leave(&self, guild_id: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let app = &self.state.app;
            if let (Some(manager), Some(gid)) =
                (app.songbird.get(), std::num::NonZeroU64::new(guild_id))
            {
                let _ = manager.remove(songbird::id::GuildId(gid)).await;
            }
            app.player.disconnect_voice(guild_id).await;
        })
    }

    fn enqueue(
        &self,
        guild_id: u64,
        user_id: u64,
        track: TrackRef,
    ) -> BoxFuture<'_, Result<Queued, VoiceError>> {
        Box::pin(async move {
            let app = &self.state.app;
            let settings = app.remote.load_guild_settings(guild_id);
            let name = self.display_name(guild_id, user_id);
            let duration_seconds = track
                .duration
                .as_ref()
                .map(|duration| duration.as_secs_f64().round() as u64);
            let item = QueueItem::new_user(track.clone(), name.clone(), Some(user_id));
            let item_id = item.id.clone();
            let title = item.track.display_title().to_string();
            let queued = app
                .player
                .enqueue_checked(guild_id, item, |player| {
                    super::remote::queue_admission(&track, player, user_id, &settings)
                })
                .await
                .map_err(queue_error);
            let queued = match queued {
                Ok(queued) => queued,
                Err(error) => {
                    self.audit_reject(guild_id, user_id, &track, &error);
                    return Err(error);
                }
            };
            super::remote::audit_ok_as(
                &self.state,
                guild_id,
                user_id,
                &name,
                "queue.add",
                Some(&title),
                Some("voice"),
            );
            Ok(Queued {
                queue_position: queued
                    .upcoming
                    .iter()
                    .position(|item| item.id == item_id)
                    .map(|index| index + 1),
                item_id,
                title,
                duration_seconds,
                joined: false,
            })
        })
    }

    fn after_enqueue(&self, guild_id: u64, user_id: u64, queued: &Queued) {
        let state = self.state.clone();
        let title = queued.title.clone();
        tokio::spawn(async move {
            let app = state.app.clone();
            super::remote::broadcast_queue(&state, guild_id).await;
            announce(&app, guild_id, user_id, &title).await;
            // 곡을 받는 동안(최대 수 분) 걸릴 수 있다. 응답은 이미 나갔다.
            app.coordinator.sync_guild(&app, guild_id).await;
        });
    }
}

/// 알림 채널이 기록돼 있으면 한 줄 남긴다. 멘션은 보이되 알림(핑)은 울리지 않게 한다.
async fn announce(app: &Arc<crate::app::App>, guild_id: u64, user_id: u64, title: &str) {
    let Some(http) = app.http.get() else { return };
    let Some(channel) = app.announce_channels.lock().unwrap().get(&guild_id).copied() else {
        return;
    };
    let message = serenity::builder::CreateMessage::new()
        .content(format!("🎵 <@{user_id}> 음성 요청: {title}"))
        .allowed_mentions(serenity::builder::CreateAllowedMentions::new());
    let _ = serenity::model::id::ChannelId::new(channel)
        .send_message(http, message)
        .await;
}

// ───────────────────────── 리스너 ─────────────────────────

#[derive(Clone)]
struct ListenerState {
    gate: Arc<VoiceGate>,
    host: Arc<AppVoiceHost>,
}

fn switch_on(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "on" | "yes"
    )
}

fn path_from_env(key: &str, data_root: &Path, default_name: &str) -> PathBuf {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_root.join(default_name))
}

/// 켜져 있으면 루프백 리스너를 띄운다. 꺼져 있거나 키가 없으면 로그 한 줄만 남긴다.
pub fn spawn(state: Arc<WebState>) {
    let app = state.app.clone();
    if !std::env::var(ENV_ENABLE).ok().is_some_and(|value| switch_on(&value)) {
        app.log.info("VoiceApi", "음성 비서 내부 API: 꺼짐");
        return;
    }
    let data_root = app.config.data_root.clone();
    let key_path = path_from_env(ENV_KEY_FILE, &data_root, DEFAULT_KEY_FILE);
    let key = match std::fs::read_to_string(&key_path) {
        Ok(text) => text.trim().trim_start_matches('\u{feff}').as_bytes().to_vec(),
        Err(error) => {
            app.log.warn(
                "VoiceApi",
                &format!(
                    "음성 비서 내부 API 를 켜지 않습니다 — 키 파일을 못 읽었어요 ({}): {error}",
                    key_path.display()
                ),
            );
            return;
        }
    };
    if key.len() < MIN_KEY_BYTES {
        app.log.warn(
            "VoiceApi",
            &format!("음성 비서 내부 API 를 켜지 않습니다 — 키가 {MIN_KEY_BYTES}바이트보다 짧아요."),
        );
        return;
    }
    let allow_file = legacy_allow_path(&data_root);
    // 예전 파일은 이제 선택이다. 있는데 못 읽을 때만 알린다 — 없으면 콘솔 설정만 쓴다.
    if allow_file.exists()
        && let Err(error) = load_allow_list(&allow_file)
    {
        app.log.warn(
            "VoiceApi",
            &format!(
                "예전 음성 허용 목록 파일을 못 읽었어요 ({}): {error} — 콘솔에서 저장하지 않은 서버는 기본값으로만 판정합니다.",
                allow_file.display()
            ),
        );
    }
    let port = std::env::var(ENV_PORT)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);
    // **언제나 루프백에만 묶는다.** 주소는 설정으로 받지 않는다.
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener_state = ListenerState {
        gate: Arc::new(VoiceGate::with_policy(
            key,
            allow_file,
            VoicePolicy::shared(),
        )),
        host: Arc::new(AppVoiceHost { state }),
    };
    let router = Router::new()
        .route(PLAY_PATH, post(play_route))
        .route(CONFIG_PATH, post(config_route))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(listener_state);
    tokio::spawn(async move {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                app.log.info(
                    "VoiceApi",
                    &format!("음성 비서 내부 API: 켜짐 (http://{addr}{PLAY_PATH}, {CONFIG_PATH}, 루프백 전용)"),
                );
                if let Err(error) = axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                {
                    app.log
                        .error("VoiceApi", &format!("음성 비서 내부 API 가 멈췄어요: {error}"));
                }
            }
            Err(error) => app.log.error(
                "VoiceApi",
                &format!("음성 비서 내부 API 바인드 실패 ({addr}): {error}"),
            ),
        }
    });
}

async fn play_route(
    State(listener): State<ListenerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 루프백에만 묶었지만 한 번 더 본다.
    if !peer.ip().is_loopback() {
        return VoiceError::Unauthorized.into_response();
    }
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let result = handle_play(
        &listener.gate,
        listener.host.as_ref(),
        header(HEADER_TIMESTAMP),
        header(HEADER_SIGNATURE),
        &body,
        chrono::Utc::now().timestamp(),
        Instant::now(),
    )
    .await;
    let log = &listener.host.state.app.log;
    match result {
        Ok(queued) => {
            log.info(
                "VoiceApi",
                &format!("Voice request queued '{}' (joined: {}).", queued.title, queued.joined),
            );
            (
                StatusCode::OK,
                axum::Json(json!({
                    "ok": true,
                    "itemId": queued.item_id,
                    "title": queued.title,
                    "durationSeconds": queued.duration_seconds,
                    "queuePosition": queued.queue_position,
                    "joined": queued.joined,
                })),
            )
                .into_response()
        }
        Err(error) => {
            log.info("VoiceApi", &format!("Voice request rejected: {}.", error.code()));
            error.into_response()
        }
    }
}

/// 음성 비서가 30초마다 부른다. 서버별 켜짐·호출어를 돌려주고, 부른 비서 봇을 기억한다
/// (같은 채널에 그 봇이 있으면 음악봇 직접 듣기가 양보한다 — `voice_listen`).
async fn config_route(
    State(listener): State<ListenerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !peer.ip().is_loopback() {
        return VoiceError::Unauthorized.into_response();
    }
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let request = match handle_config(
        &listener.gate,
        header(HEADER_TIMESTAMP),
        header(HEADER_SIGNATURE),
        &body,
        chrono::Utc::now().timestamp(),
        Instant::now(),
    ) {
        Ok(request) => request,
        Err(error) => {
            listener.host.state.app.log.info(
                "VoiceApi",
                &format!("Voice config request rejected: {}.", error.code()),
            );
            return error.into_response();
        }
    };
    let state = &listener.host.state;
    super::voice_listen::note_assistant(request.bot_user_id, &request.guild_ids);
    let base = state.app.public_base_url.get().cloned();
    let guilds: serde_json::Map<String, Value> = request
        .guild_ids
        .iter()
        .map(|guild_id| {
            let settings = state.app.remote.load_guild_settings(*guild_id);
            let mut entry =
                crate::remote::voice_acl::listen_config_json(settings.voice_listen.as_ref());
            entry["consoleUrl"] = base
                .as_ref()
                .map(|base| json!(format!("{base}/music/guilds/{guild_id}/admin")))
                .unwrap_or(Value::Null);
            (guild_id.to_string(), entry)
        })
        .collect();
    (
        StatusCode::OK,
        axum::Json(json!({
            "ok": true,
            "defaultWake": super::voice_listen::intent::DEFAULT_WAKE,
            "pollSeconds": super::voice_listen::ASSISTANT_POLL_SECONDS,
            "guilds": guilds,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CsTimeSpan, GuildPlayerState, ProviderKind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef-test-key";
    const GUILD: u64 = 100;
    const USER: u64 = 200;
    const CHANNEL: u64 = 300;
    const NOW: i64 = 1_800_000_000;

    /// RFC 4231 테스트 케이스 2 — 손으로 짠 HMAC 이 표준과 같은지.
    #[test]
    fn hmac_matches_rfc_4231() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // 블록보다 긴 키는 먼저 해시한다 (케이스 6).
        let long = hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        let hex: String = long.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            hex,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    fn track(id: &str, seconds: Option<f64>) -> TrackRef {
        TrackRef {
            provider: ProviderKind::YouTube,
            content_id: id.into(),
            source_url: format!("https://www.youtube.com/watch?v={id}"),
            title: Some(format!("곡 {id}")),
            artist: None,
            duration: seconds.map(CsTimeSpan::from_secs_f64),
            variant_key: None,
            is_live: false,
        }
    }

    struct FakeHost {
        requester: Option<u64>,
        bot: Mutex<Option<u64>>,
        /// 합류를 시도하면 실패하게 한다(시간 초과 흉내).
        join_fails: bool,
        /// 확정 단계에서 이 오류로 거절한다(잠금 밖에서 같은 곡이 먼저 들어온 경우).
        enqueue_fails: Option<VoiceError>,
        joins: AtomicUsize,
        leaves: AtomicUsize,
        commits: AtomicUsize,
        after: AtomicUsize,
        last_join: Mutex<Option<Option<u64>>>,
        /// 콘솔에서 저장한 음성 곡 담기 규칙(없으면 예전 파일로 판정).
        acl: Option<crate::remote::voice_acl::VoiceRequestAcl>,
        global_default: bool,
    }

    impl FakeHost {
        fn new(requester: Option<u64>, bot: Option<u64>) -> Self {
            Self {
                requester,
                bot: Mutex::new(bot),
                join_fails: false,
                enqueue_fails: None,
                joins: AtomicUsize::new(0),
                leaves: AtomicUsize::new(0),
                commits: AtomicUsize::new(0),
                after: AtomicUsize::new(0),
                last_join: Mutex::new(None),
                acl: None,
                global_default: false,
            }
        }
    }

    impl VoiceHost for FakeHost {
        fn requester_channel(&self, _: u64, _: u64) -> Option<u64> {
            self.requester
        }
        fn bot_channel(&self, _: u64) -> BoxFuture<'_, Option<u64>> {
            Box::pin(async move { *self.bot.lock().unwrap() })
        }
        fn voice_allowed(&self, _: u64, user_id: u64, legacy: &[u64]) -> Result<(), VoiceError> {
            use crate::remote::voice_acl::{VoiceSubject, decide};
            let subject = VoiceSubject { user_id, role_ids: &[], roles_known: true };
            if decide(self.acl.as_ref(), legacy, self.global_default, subject).allowed {
                Ok(())
            } else {
                Err(VoiceError::NotAllowed)
            }
        }
        fn check_access(&self, _: u64, _: u64) -> Result<(), VoiceError> {
            Ok(())
        }
        fn resolve<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<TrackRef, VoiceError>> {
            Box::pin(async move {
                if query == "없는 곡" {
                    Err(VoiceError::NotFound("찾은 곡이 없어요.".into()))
                } else {
                    Ok(track("abc", Some(200.0)))
                }
            })
        }
        fn precheck<'a>(
            &'a self,
            _: u64,
            _: u64,
            _: &'a TrackRef,
        ) -> BoxFuture<'a, Result<(), VoiceError>> {
            Box::pin(async { Ok(()) })
        }
        fn join(&self, _: u64, channel_id: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
            Box::pin(async move {
                self.joins.fetch_add(1, Ordering::SeqCst);
                if self.join_fails {
                    return Err(VoiceError::JoinFailed("시간 초과".into()));
                }
                *self.bot.lock().unwrap() = Some(channel_id);
                Ok(())
            })
        }
        fn leave(&self, _: u64) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                self.leaves.fetch_add(1, Ordering::SeqCst);
                *self.bot.lock().unwrap() = None;
            })
        }
        fn enqueue(
            &self,
            _: u64,
            _: u64,
            track: TrackRef,
        ) -> BoxFuture<'_, Result<Queued, VoiceError>> {
            Box::pin(async move {
                if let Some(error) = &self.enqueue_fails {
                    return Err(error.clone());
                }
                self.commits.fetch_add(1, Ordering::SeqCst);
                *self.last_join.lock().unwrap() = Some(*self.bot.lock().unwrap());
                Ok(Queued {
                    item_id: "item-1".into(),
                    title: track.display_title().to_string(),
                    duration_seconds: track.duration.map(|d| d.as_secs_f64() as u64),
                    queue_position: Some(1),
                    joined: false,
                })
            })
        }
        fn after_enqueue(&self, _: u64, _: u64, _: &Queued) {
            self.after.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// 시험마다 자기 허용 목록 파일을 쓴다.
    fn gate(name: &str, allow: &str) -> VoiceGate {
        let dir = std::env::temp_dir().join(format!(
            "mc-voice-api-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(DEFAULT_ALLOW_FILE);
        std::fs::write(&path, allow).unwrap();
        VoiceGate::new(KEY.to_vec(), path)
    }

    fn allow_me() -> String {
        format!(r#"{{"guilds": {{"{GUILD}": ["{USER}"]}}}}"#)
    }

    fn make_body(request_id: &str, ts: i64, query: &str) -> Vec<u8> {
        json!({
            "guild_id": GUILD.to_string(),
            "user_id": USER.to_string(),
            "voice_channel_id": CHANNEL.to_string(),
            "query": query,
            "request_id": request_id,
            "ts": ts,
        })
        .to_string()
        .into_bytes()
    }

    async fn call(
        gate: &VoiceGate,
        host: &FakeHost,
        body: &[u8],
        ts: i64,
        signature: Option<String>,
        now_unix: i64,
        now: Instant,
    ) -> Result<Queued, VoiceError> {
        let ts = ts.to_string();
        handle_play(
            gate,
            host,
            Some(&ts),
            signature.as_deref(),
            body,
            now_unix,
            now,
        )
        .await
    }

    async fn signed(
        gate: &VoiceGate,
        host: &FakeHost,
        request_id: &str,
        now: Instant,
    ) -> Result<Queued, VoiceError> {
        signed_query(gate, host, request_id, now, "아이유 밤편지").await
    }

    async fn signed_query(
        gate: &VoiceGate,
        host: &FakeHost,
        request_id: &str,
        now: Instant,
        query: &str,
    ) -> Result<Queued, VoiceError> {
        let body = make_body(request_id, NOW, query);
        let signature = sign(KEY, &NOW.to_string(), &body);
        call(gate, host, &body, NOW, Some(signature), NOW, now).await
    }

    #[tokio::test]
    async fn missing_signature_is_unauthorized() {
        let gate = gate("missing", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = make_body("r1", NOW, "곡");
        let result = call(&gate, &host, &body, NOW, None, NOW, Instant::now()).await;
        assert_eq!(result, Err(VoiceError::Unauthorized));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn wrong_signature_is_unauthorized() {
        let gate = gate("wrong", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = make_body("r1", NOW, "곡");
        let other_key = sign(b"another-key-another-key-another-key", &NOW.to_string(), &body);
        let result = call(&gate, &host, &body, NOW, Some(other_key), NOW, Instant::now()).await;
        assert_eq!(result, Err(VoiceError::Unauthorized));
        // 본문을 한 글자라도 바꾸면 같은 서명이 안 맞는다.
        let good = sign(KEY, &NOW.to_string(), &body);
        let tampered = String::from_utf8(body.clone()).unwrap().replace("곡", "딴곡");
        let result = call(
            &gate,
            &host,
            tampered.as_bytes(),
            NOW,
            Some(good),
            NOW,
            Instant::now(),
        )
        .await;
        assert_eq!(result, Err(VoiceError::Unauthorized));
    }

    #[tokio::test]
    async fn header_and_body_timestamp_must_agree() {
        let gate = gate("tsmismatch", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        // 본문은 NOW-100 인데 헤더(서명 포함)는 NOW — 오래된 본문을 새 헤더로 되살리는 시도.
        let body = make_body("r1", NOW - 100, "곡");
        let signature = sign(KEY, &NOW.to_string(), &body);
        let result = call(&gate, &host, &body, NOW, Some(signature), NOW, Instant::now()).await;
        assert_eq!(result, Err(VoiceError::Unauthorized));
    }

    #[tokio::test]
    async fn stale_timestamp_is_expired() {
        let gate = gate("expired", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let old = NOW - 31;
        let body = make_body("r1", old, "곡");
        let signature = sign(KEY, &old.to_string(), &body);
        let result = call(&gate, &host, &body, old, Some(signature), NOW, Instant::now()).await;
        assert_eq!(result, Err(VoiceError::Expired));
        // 미래 쪽도 같다.
        let future = NOW + 31;
        let body = make_body("r2", future, "곡");
        let signature = sign(KEY, &future.to_string(), &body);
        let result = call(&gate, &host, &body, future, Some(signature), NOW, Instant::now()).await;
        assert_eq!(result, Err(VoiceError::Expired));
    }

    #[tokio::test]
    async fn reused_request_id_is_replayed() {
        let gate = gate("replay", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = make_body("same-id", NOW, "곡");
        let signature = sign(KEY, &NOW.to_string(), &body);
        let now = Instant::now();
        let first = call(&gate, &host, &body, NOW, Some(signature.clone()), NOW, now).await;
        assert!(first.is_ok());
        let again = call(&gate, &host, &body, NOW, Some(signature), NOW, now).await;
        assert_eq!(again, Err(VoiceError::Replayed));
        assert_eq!(host.commits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn user_outside_allow_list_is_rejected() {
        let gate = gate("notallowed", r#"{"guilds": {"100": ["999"]}}"#);
        let host = FakeHost::new(Some(CHANNEL), None);
        let result = signed(&gate, &host, "r1", Instant::now()).await;
        assert_eq!(result, Err(VoiceError::NotAllowed));
        // 목록 파일이 없거나 깨져도 막는다.
        let broken = gate_with_missing_file();
        let result = signed(&broken, &host, "r2", Instant::now()).await;
        assert_eq!(result, Err(VoiceError::NotAllowed));
    }

    fn gate_with_missing_file() -> VoiceGate {
        VoiceGate::new(
            KEY.to_vec(),
            std::env::temp_dir().join("mc-voice-api-definitely-missing.json"),
        )
    }

    #[tokio::test]
    async fn console_settings_win_over_the_legacy_file() {
        use crate::remote::voice_acl::{VoiceDefault, VoiceRequestAcl, VoiceRule, VoiceTarget};
        // 파일에는 있어도 콘솔에서 막았으면 막힌다.
        let gate = gate("console-deny", &allow_me());
        let mut host = FakeHost::new(Some(CHANNEL), None);
        host.acl = Some(VoiceRequestAcl {
            default: VoiceDefault::Inherit,
            rules: vec![VoiceRule { target: VoiceTarget::User, id: USER, allow: false }],
        });
        assert_eq!(
            signed(&gate, &host, "r1", Instant::now()).await,
            Err(VoiceError::NotAllowed)
        );
        // 파일이 없어도 콘솔에서 서버 기본값을 허용으로 두면 된다.
        let missing = gate_with_missing_file();
        let mut host = FakeHost::new(Some(CHANNEL), None);
        host.acl = Some(VoiceRequestAcl { default: VoiceDefault::Allow, rules: vec![] });
        assert!(signed(&missing, &host, "r2", Instant::now()).await.is_ok());
        // 전역 기본값 허용은 저장 안 한 서버에도 먹는다.
        let mut host = FakeHost::new(Some(CHANNEL), None);
        host.global_default = true;
        // 같은 사람의 10초 속도 제한에 안 걸리게 문지기를 새로 둔다.
        assert!(signed(&gate_with_missing_file(), &host, "r3", Instant::now()).await.is_ok());
    }

    #[tokio::test]
    async fn allow_list_is_reread_every_request() {
        let gate = gate("reread", r#"{"guilds": {}}"#);
        let host = FakeHost::new(Some(CHANNEL), None);
        assert_eq!(
            signed(&gate, &host, "r1", Instant::now()).await,
            Err(VoiceError::NotAllowed)
        );
        std::fs::write(&gate.allow_file, allow_me()).unwrap();
        assert!(signed(&gate, &host, "r2", Instant::now()).await.is_ok());
    }

    #[tokio::test]
    async fn bot_in_other_channel_is_rejected_without_moving() {
        let gate = gate("otherchannel", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL + 1));
        let result = signed(&gate, &host, "r1", Instant::now()).await;
        assert_eq!(result, Err(VoiceError::OtherChannel));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn requester_must_really_be_in_the_channel() {
        let gate = gate("notinvoice", &allow_me());
        let host = FakeHost::new(Some(CHANNEL + 5), None);
        assert_eq!(
            signed(&gate, &host, "r1", Instant::now()).await,
            Err(VoiceError::NotInVoice)
        );
        let gate = gate_named_ok("notinvoice2");
        let host = FakeHost::new(None, None);
        assert_eq!(
            signed(&gate, &host, "r1", Instant::now()).await,
            Err(VoiceError::NotInVoice)
        );
    }

    fn gate_named_ok(name: &str) -> VoiceGate {
        gate(name, &allow_me())
    }

    #[tokio::test]
    async fn second_request_within_ten_seconds_is_rate_limited() {
        let gate = gate("rate", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let start = Instant::now();
        assert!(
            signed_query(&gate, &host, "r1", start, "밤편지")
                .await
                .is_ok()
        );
        let result =
            signed_query(&gate, &host, "r2", start + Duration::from_secs(3), "좋은날").await;
        assert_eq!(
            result,
            Err(VoiceError::RateLimited {
                retry_after_secs: 7
            })
        );
        assert!(
            signed_query(
                &gate,
                &host,
                "r3",
                start + Duration::from_secs(11),
                "좋은날"
            )
            .await
            .is_ok()
        );
        assert_eq!(host.commits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn valid_request_joins_requester_channel_and_enqueues() {
        let gate = gate("ok", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let queued = signed(&gate, &host, "r1", Instant::now()).await.unwrap();
        assert_eq!(queued.title, "곡 abc");
        assert_eq!(queued.duration_seconds, Some(200));
        assert!(queued.joined);
        assert_eq!(host.joins.load(Ordering::SeqCst), 1);
        // 담을 때 봇은 이미 요청자 채널에 있다 — 합류가 담기보다 먼저다.
        assert_eq!(*host.last_join.lock().unwrap(), Some(Some(CHANNEL)));
        assert_eq!(host.after.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn bot_already_in_same_channel_does_not_rejoin() {
        let gate = gate("same", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let queued = signed(&gate, &host, "r1", Instant::now()).await.unwrap();
        assert!(!queued.joined);
        assert_eq!(host.joins.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn resolver_miss_is_not_found() {
        let gate = gate("notfound", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = make_body("r1", NOW, "없는 곡");
        let signature = sign(KEY, &NOW.to_string(), &body);
        let result = call(&gate, &host, &body, NOW, Some(signature), NOW, Instant::now()).await;
        assert_eq!(result.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn join_failure_is_reported_and_nothing_is_queued() {
        let gate = gate("joinfail", &allow_me());
        let mut host = FakeHost::new(Some(CHANNEL), None);
        host.join_fails = true;
        let error = signed(&gate, &host, "r1", Instant::now()).await.unwrap_err();
        assert_eq!(error.code(), "join_failed");
        assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
        assert_eq!(host.after.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn rejected_after_joining_leaves_the_channel_again() {
        let gate = gate("joinedthenfull", &allow_me());
        let mut host = FakeHost::new(Some(CHANNEL), None);
        host.enqueue_fails = Some(VoiceError::Duplicate);
        let error = signed(&gate, &host, "r1", Instant::now()).await.unwrap_err();
        assert_eq!(error, VoiceError::Duplicate);
        assert_eq!(host.joins.load(Ordering::SeqCst), 1);
        assert_eq!(host.leaves.load(Ordering::SeqCst), 1);
        assert_eq!(*host.bot.lock().unwrap(), None);
        // 원래 같은 채널에 있었으면 나가지 않는다.
        let gate = gate_named_ok("joinedthenfull2");
        let mut host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        host.enqueue_fails = Some(VoiceError::Duplicate);
        assert!(signed(&gate, &host, "r1", Instant::now()).await.is_err());
        assert_eq!(host.leaves.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_busy_guild_does_not_block_another_guild() {
        let gate = gate("perguild", &format!(r#"{{"guilds": {{"{GUILD}": ["{USER}"], "101": ["{USER}"]}}}}"#));
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        // 다른 길드(101)의 잠금을 쥔 채로도 이 길드 요청은 끝난다.
        let other = gate.guild_lock(101);
        let _held = other.lock().await;
        let done = tokio::time::timeout(
            Duration::from_secs(2),
            signed(&gate, &host, "r1", Instant::now()),
        )
        .await;
        assert!(done.expect("다른 길드 잠금에 묶이면 안 된다").is_ok());
        // 같은 길드는 같은 잠금을 받는다.
        assert!(Arc::ptr_eq(&gate.guild_lock(GUILD), &gate.guild_lock(GUILD)));
    }

    #[tokio::test]
    async fn playlist_links_are_rejected_before_resolving() {
        let gate = gate("playlist", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = make_body(
            "r1",
            NOW,
            "https://www.youtube.com/playlist?list=PL0123456789abcdef",
        );
        let signature = sign(KEY, &NOW.to_string(), &body);
        let result = call(&gate, &host, &body, NOW, Some(signature), NOW, Instant::now()).await;
        assert_eq!(result, Err(VoiceError::Unsupported));
        assert_eq!(host.joins.load(Ordering::SeqCst), 0);
        // 단곡 링크·검색어는 통과한다.
        assert_eq!(reject_collection("https://youtu.be/dQw4w9WgXcQ"), Ok(()));
        assert_eq!(reject_collection("아이유 밤편지"), Ok(()));
    }

    #[test]
    fn retry_after_rounds_up() {
        let gate = gate_named_ok("ceil");
        let start = Instant::now();
        gate.take_rate(GUILD, USER, start).unwrap();
        let error = gate
            .take_rate(GUILD, USER, start + Duration::from_millis(9_100))
            .unwrap_err();
        assert_eq!(error, VoiceError::RateLimited { retry_after_secs: 1 });
        let error = gate
            .take_rate(GUILD, USER, start + Duration::from_millis(2_500))
            .unwrap_err();
        assert_eq!(error, VoiceError::RateLimited { retry_after_secs: 8 });
    }

    #[test]
    fn queue_admission_mirrors_api_enqueue_limits() {
        use super::super::remote::{QueueReject, queue_admission};
        let mut settings = crate::remote::RemoteGuildSettings {
            max_queue_per_guild: 0,
            max_queue_per_user: 0,
            ..Default::default()
        };
        let mut player = GuildPlayerState::default();
        let new = track("new", Some(200.0));
        assert_eq!(queue_admission(&new, &player, USER, &settings), Ok(()));
        player
            .upcoming
            .push(QueueItem::new_user(track("new", None), "a".into(), Some(1)));
        assert_eq!(
            queue_admission(&new, &player, USER, &settings),
            Err(QueueReject::Duplicate)
        );
        assert_eq!(queue_error(QueueReject::Duplicate).code(), "duplicate");
        player.upcoming.push(QueueItem::new_user(
            track("mine", None),
            "me".into(),
            Some(USER),
        ));
        let other = track("other", None);
        settings.max_queue_per_user = 1;
        assert_eq!(
            queue_admission(&other, &player, USER, &settings),
            Err(QueueReject::UserFull(1))
        );
        settings.max_queue_per_user = 0;
        settings.max_queue_per_guild = 2;
        let reject = queue_admission(&other, &player, USER, &settings).unwrap_err();
        assert_eq!(queue_error(reject).code(), "queue_full");
    }

    #[test]
    fn body_ids_accept_strings_and_numbers() {
        let request = parse_request(
            br#"{"guild_id":"123456789012345678","user_id":5,"voice_channel_id":"7","query":" q ","request_id":"x","ts":"10"}"#,
        )
        .unwrap();
        assert_eq!(request.guild_id, 123_456_789_012_345_678);
        assert_eq!(request.user_id, 5);
        assert_eq!(request.query, "q");
        assert_eq!(request.ts, 10);
        assert_eq!(
            parse_request(br#"{"guild_id":"0"}"#).unwrap_err().code(),
            "bad_request"
        );
    }

    #[test]
    fn default_port_avoids_the_stt_sidecar() {
        // 8695 는 음성 비서 STT 사이드카 자리다.
        assert_eq!(DEFAULT_PORT, 8696);
    }

    #[test]
    fn debug_never_prints_the_key() {
        let gate = VoiceGate::new(KEY.to_vec(), PathBuf::from("x.json"));
        let text = format!("{gate:?}");
        assert!(!text.contains("0123456789abcdef"));
    }

    /// 음성 비서 경유와 직접 듣기가 같은 사람의 같은 말을 각각 받아써도 한 번만 담긴다.
    #[tokio::test]
    async fn relay_and_direct_share_one_duplicate_guard() {
        let policy = Arc::new(VoicePolicy::default());
        let path =
            std::env::temp_dir().join(format!("mc-voice-shared-{}.json", std::process::id()));
        std::fs::write(&path, allow_me()).unwrap();
        let gate = VoiceGate::with_policy(KEY.to_vec(), path.clone(), policy.clone());
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let now = Instant::now();
        // 직접 듣기가 먼저 담는다(띄어쓰기만 다른 받아쓰기).
        let direct = PlayRequest {
            guild_id: GUILD,
            user_id: USER,
            voice_channel_id: CHANNEL,
            query: "아이유 밤편지".into(),
            request_id: "direct-1".into(),
            ts: NOW,
        };
        let legacy = legacy_users_in(&path, GUILD);
        assert!(
            handle_request(&policy, &host, &legacy, direct.clone(), now)
                .await
                .is_ok()
        );
        // 비서가 1.2초 뒤 같은 말을 보낸다 → duplicate(속도 제한보다 먼저).
        let relay = signed_query(
            &gate,
            &host,
            "relay-1",
            now + Duration::from_millis(1200),
            "아이유밤편지!",
        )
        .await;
        assert_eq!(relay, Err(VoiceError::RecentDuplicate));
        assert_eq!(
            VoiceError::RecentDuplicate.code(),
            "duplicate",
            "비서와의 계약 코드는 그대로"
        );
        assert_eq!(host.commits.load(Ordering::SeqCst), 1);
        // 실패한 요청은 자리를 돌려준다 — 같은 말을 다시 해도 받는다.
        let other = PlayRequest {
            query: "없는 곡".into(),
            request_id: "direct-2".into(),
            user_id: USER + 1,
            ..direct
        };
        assert!(
            handle_request(&policy, &host, &[USER + 1], other.clone(), now)
                .await
                .is_err()
        );
        assert!(policy.claim_recent(GUILD, USER + 1, "없는 곡", now).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn disabled_server_rejects_relay() {
        struct Off(FakeHost);
        impl VoiceHost for Off {
            fn relay_enabled(&self, _: u64) -> bool {
                false
            }
            fn requester_channel(&self, g: u64, u: u64) -> Option<u64> {
                self.0.requester_channel(g, u)
            }
            fn bot_channel(&self, g: u64) -> BoxFuture<'_, Option<u64>> {
                self.0.bot_channel(g)
            }
            fn voice_allowed(&self, g: u64, u: u64, l: &[u64]) -> Result<(), VoiceError> {
                self.0.voice_allowed(g, u, l)
            }
            fn check_access(&self, g: u64, u: u64) -> Result<(), VoiceError> {
                self.0.check_access(g, u)
            }
            fn resolve<'a>(&'a self, q: &'a str) -> BoxFuture<'a, Result<TrackRef, VoiceError>> {
                self.0.resolve(q)
            }
            fn precheck<'a>(
                &'a self,
                g: u64,
                u: u64,
                t: &'a TrackRef,
            ) -> BoxFuture<'a, Result<(), VoiceError>> {
                self.0.precheck(g, u, t)
            }
            fn join(&self, g: u64, c: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
                self.0.join(g, c)
            }
            fn leave(&self, g: u64) -> BoxFuture<'_, ()> {
                self.0.leave(g)
            }
            fn enqueue(
                &self,
                g: u64,
                u: u64,
                t: TrackRef,
            ) -> BoxFuture<'_, Result<Queued, VoiceError>> {
                self.0.enqueue(g, u, t)
            }
            fn after_enqueue(&self, g: u64, u: u64, q: &Queued) {
                self.0.after_enqueue(g, u, q)
            }
        }
        let gate = gate("disabled", &allow_me());
        let host = Off(FakeHost::new(Some(CHANNEL), Some(CHANNEL)));
        let body = make_body("r1", NOW, "밤편지");
        let signature = sign(KEY, &NOW.to_string(), &body);
        let result = handle_play(
            &gate,
            &host,
            Some(&NOW.to_string()),
            Some(&signature),
            &body,
            NOW,
            Instant::now(),
        )
        .await;
        assert_eq!(result, Err(VoiceError::Disabled));
        assert_eq!(VoiceError::Disabled.code(), "disabled");
        assert_eq!(host.0.commits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn config_request_is_signed_and_parsed() {
        let gate = VoiceGate::new(KEY.to_vec(), PathBuf::from("x.json"));
        let body = serde_json::to_vec(&json!({
            "bot_user_id": "777",
            "guild_ids": ["100", 101, "100"],
            "request_id": "cfg-1",
            "ts": NOW,
        }))
        .unwrap();
        let signature = sign(KEY, &NOW.to_string(), &body);
        let now = Instant::now();
        let parsed = handle_config(
            &gate,
            Some(&NOW.to_string()),
            Some(&signature),
            &body,
            NOW,
            now,
        )
        .unwrap();
        assert_eq!(parsed.bot_user_id, 777);
        assert_eq!(parsed.guild_ids, vec![100, 101]);
        // 같은 request_id 재사용·서명 틀림은 막는다.
        assert_eq!(
            handle_config(
                &gate,
                Some(&NOW.to_string()),
                Some(&signature),
                &body,
                NOW,
                now
            ),
            Err(VoiceError::Replayed)
        );
        assert_eq!(
            handle_config(&gate, Some(&NOW.to_string()), Some("00"), &body, NOW, now),
            Err(VoiceError::Unauthorized)
        );
        let bad =
            serde_json::to_vec(&json!({"bot_user_id": "1", "request_id": "cfg-2", "ts": NOW}))
                .unwrap();
        let signature = sign(KEY, &NOW.to_string(), &bad);
        assert!(matches!(
            handle_config(
                &gate,
                Some(&NOW.to_string()),
                Some(&signature),
                &bad,
                NOW,
                now
            ),
            Err(VoiceError::BadRequest(_))
        ));
    }
}
