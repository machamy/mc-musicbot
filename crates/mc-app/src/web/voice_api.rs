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
/// 받아쓰기 원문 전체(`transcript`) 길이 상한. 넘으면 자른다(거절하지 않는다).
const MAX_TRANSCRIPT_CHARS: usize = 500;
/// 곡명 다시 받아쓰기(`title_alt`) 길이 상한.
const MAX_TITLE_ALT_CHARS: usize = 200;
/// 되물은 뒤 이 시간 안에 온 같은 사람의 대답은 속도 제한에 안 걸린다(「응」 하고 바로 다시 보냄).
const ANSWER_WINDOW: Duration = Duration::from_secs(60);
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
    /// 그 발화의 받아쓰기 — 호출어 **뒤** 요청 부분(음성 비서가 자른다). 원문 전체가 와도 음악봇이 호출어 앞을 버린다
    /// ([`crate::song_infer::request_only`]). AI 곡 추론 입력. 없으면 `query` 만 쓴다.
    pub transcript: Option<String>,
    /// 곡명 부분을 언어 자동 감지(ja/en)로 다시 받아쓴 것. 확신이 높을 때만 온다.
    pub title_alt: Option<String>,
    /// 다시 받아썼지만 확신이 낮아 버린 곡명(직접 듣기만) — 소리 단서로만 쓴다. 본문으로는 받지 않는다.
    pub title_weak: Option<String>,
    /// 곡을 찾을 마감(말이 끝난 때 기준, 직접 듣기만). 본문으로는 받지 않는다.
    pub deadline: Option<Instant>,
    /// 보낸 쪽이 「○○ 맞아?」 같은 되묻기를 읽어 줄 수 있다(`confirm`·`clarify` 응답을 받는다).
    /// 없으면 확신이 낮아도 가장 그럴듯한 곡을 담고, 대상을 모르면 `not_found` 로 답한다.
    pub can_ask: bool,
    /// 되묻기에 「응」 한 뒤 보내는 확정 요청 — 추론하지 않고 `query`(보통 `suggestedQuery` 주소)를 그대로 찾는다.
    pub exact: bool,
    /// 음악봇 직접 듣기에서 온 요청 — 받아쓴 말을 로그에 남기지 않는다. 본문으로는 받지 않는다.
    pub direct: bool,
    /// 「바로 틀어줘」(직접 듣기만) — 찾은 곡을 지금 곡 자리에 넣는다. 대기열은 그대로. 본문으로는 받지 않는다.
    pub now: bool,
    /// 글로 쓴 요청(봇 멘션) — 잘못 들은 말이 아니니 적힌 곡명을 우선한다. 본문으로는 받지 않는다.
    pub typed: bool,
    /// 「틀어줘」 없이 곡 이름만 불렀다 — 곡 이름이 맞고 찾은 영상과 맞을 때만 담는다. 본문으로는 받지 않는다.
    pub bare: bool,
}

/// 요청이 들어온 길. 판정은 같고, 「기다리는 사이 바뀐 것」을 볼 때만 다르다
/// (직접 듣기는 봇이 이미 그 채널에 있을 때만 생기므로 **절대 합류하지 않는다**).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// 음성 비서 경유(8696).
    Relay,
    /// 음악봇 직접 듣기(`voice_listen`).
    Direct,
    /// 채팅에서 봇을 멘션한 글(`voice_listen::mention`). 듣기가 아니라서 듣기 켜기·끄기와 상관없고,
    /// 봇이 음성에 없으면 `/재생` 처럼 요청자 채널로 들어간다.
    Mention,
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
    /// 비서가 **지금 실제로 듣고 있는** (서버, 음성 채널) — 그 서버에서 「헤이 음악봇」도 켜져 있고,
    /// 주인 부재 등으로 듣기를 멈추지 않은 곳만. 음악봇은 여기 있는 채널에서만 양보한다.
    /// `None` 은 이 칸을 모르는 예전 비서(그때는 봇이 채널에 있는지로 판정).
    pub listening: Option<Vec<(u64, u64)>>,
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
    let listening = match value.get("listening") {
        None | Some(Value::Null) => None,
        Some(Value::Array(entries)) => {
            if entries.len() > MAX_CONFIG_GUILDS {
                return Err(VoiceError::BadRequest(format!(
                    "listening 은 {MAX_CONFIG_GUILDS}개까지예요."
                )));
            }
            let mut out = Vec::with_capacity(entries.len());
            for entry in entries {
                out.push((id_field(entry, "guild_id")?, id_field(entry, "channel_id")?));
            }
            Some(out)
        }
        Some(_) => return Err(VoiceError::BadRequest("listening 은 배열이어야 해요.".into())),
    };
    Ok(ConfigRequest {
        bot_user_id: id_field(&value, "bot_user_id")?,
        guild_ids,
        listening,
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
    let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
    let ts = match value.get("ts") {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| VoiceError::BadRequest("ts 가 없어요.".into()))?;
    // 선택 필드 — 너무 길면 자르고, 비었으면 없는 것으로 본다.
    let optional = |key: &str, limit: usize| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| text.chars().take(limit).collect::<String>())
    };
    Ok(PlayRequest {
        guild_id: id_field(&value, "guild_id")?,
        user_id: id_field(&value, "user_id")?,
        voice_channel_id: id_field(&value, "voice_channel_id")?,
        query,
        request_id,
        ts,
        transcript: optional("transcript", MAX_TRANSCRIPT_CHARS),
        title_alt: optional("title_alt", MAX_TITLE_ALT_CHARS),
        title_weak: None,
        deadline: None,
        can_ask: flag("can_ask"),
        exact: flag("exact"),
        direct: false,
        now: false,
        typed: false,
        bare: false,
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
    /// 곡을 담기 전에 확인을 받는다(「○○ 맞아?」·「긴 모음 영상뿐인데 담을까?」). `can_ask` 일 때만.
    /// 「응」 이면 `suggested_query` 를 `query` 로, `exact: true` 로 다시 보낸다.
    Confirm {
        message: String,
        title: String,
        suggested_query: String,
    },
    /// 무엇을 틀지 알 수 없어 되묻는다(「이거 틀어줘」). `can_ask` 일 때만.
    Clarify(String),
    /// 검색하는 사이 상황이 바뀌었다 — 서버에서 끄기, 권한 철회, 요청자 퇴장, 봇 퇴장(`/나가기`).
    /// 곡을 담지 않고 봇을 다시 데려오지도 않는다.
    Cancelled,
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
            Self::Confirm { .. } => "confirm",
            Self::Clarify(_) => "clarify",
            Self::Cancelled => "cancelled",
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
            // 실패가 아니라 질문이다.
            Self::Confirm { .. } | Self::Clarify(_) => StatusCode::OK,
            Self::Replayed
            | Self::NotInVoice
            | Self::OtherChannel
            | Self::Duplicate
            | Self::RecentDuplicate
            | Self::Cancelled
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
            | Self::JoinFailed(reason)
            | Self::Clarify(reason) => reason.clone(),
            Self::Confirm { message, .. } => message.clone(),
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
            Self::Cancelled => {
                "곡을 찾는 사이 상황이 바뀌어(끄기·권한 변경·퇴장) 담지 않았어요.".into()
            }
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
        if let Self::Confirm {
            title,
            suggested_query,
            ..
        } = &self
        {
            body["title"] = json!(title);
            body["suggestedQuery"] = json!(suggested_query);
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
    /// AI 가 추천으로 골랐을 때 대답에 붙일 말(「신나는 노래로 골랐어」).
    pub note: Option<String>,
    /// 지금 곡 자리에 바로 넣었다(「바로 틀어줘」).
    pub now: bool,
    /// 「바로」였지만 방금 다른 사람이 바로 틀었거나 넘겨서 나온 곡이 있어 끊지 않고 대기열 맨 앞에 두었다.
    pub held: bool,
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
    /// (서버, 사람) → 최근 처리를 시작한 요청들. 두 길이 같은 발화를 각각 받아써도 먼저 온 쪽만
    /// 담고 뒤쪽은 `duplicate` 로 끝난다([`VoicePolicy::claim_recent`]).
    recent: Mutex<HashMap<(u64, u64), Vec<RecentClaim>>>,
    next_claim: std::sync::atomic::AtomicU64,
    /// 방금 되물은 사람과 **되물은 길** — 같은 길로 온 그 대답 한 번만 속도 제한에 안 걸린다.
    asked: Mutex<HashMap<(u64, u64), (Instant, Origin)>>,
}

#[derive(Debug, Clone)]
struct RecentClaim {
    id: u64,
    origin: Origin,
    key: String,
    at: Instant,
}

/// 같은 요청을 같은 것으로 보는 시간. 두 받아쓰기가 끝나는 시각 차이(수 초 — 비서는 판단 모델·곡명
/// 다시 받아쓰기까지 거친다)를 넉넉히 덮는다.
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

    /// 되물었다고 적어 둔다.
    fn note_asked(&self, guild_id: u64, user_id: u64, origin: Origin, now: Instant) {
        let mut asked = self.asked.lock().unwrap();
        asked.retain(|_, (at, _)| now.duration_since(*at) < ANSWER_WINDOW);
        asked.insert((guild_id, user_id), (now, origin));
    }

    fn take_rate(
        &self,
        guild_id: u64,
        user_id: u64,
        origin: Origin,
        now: Instant,
    ) -> Result<(), VoiceError> {
        // 되물은 질문의 대답 한 번은 통과시킨다(「응」 하고 바로 다시 보낸다). **되물은 길로 온 것만** —
        // 같은 발화를 늦게 받아쓴 다른 길(직접 듣기)이 이 예외로 확인보다 먼저 담기지 않게.
        let answered = {
            let mut asked = self.asked.lock().unwrap();
            match asked.get(&(guild_id, user_id)) {
                Some((at, asked_by)) if *asked_by == origin => {
                    let fresh = now.duration_since(*at) < ANSWER_WINDOW;
                    asked.remove(&(guild_id, user_id));
                    fresh
                }
                _ => false,
            }
        };
        let mut last = self.last_request.lock().unwrap();
        if answered {
            last.insert((guild_id, user_id), now);
            return Ok(());
        }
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

    /// 방금 받은 요청과 같은 발화로 보이면 `Duplicate`. 아니면 자리를 잡고 그 번호를 돌려준다.
    ///
    /// - **다른 길**(비서 경유 ↔ 직접 듣기)에서 같은 사람의 요청이 20초 안에 왔으면 **검색어가 달라도**
    ///   같은 발화다. 두 받아쓰기가 곡명을 다르게 적기 때문이다(「보쿠노코토」 ↔ 「僕のこと」).
    /// - **같은 길**에서는 정규화한 검색어가 같을 때만 같다(다시 보낸 요청). 다른 곡은 속도 제한(10초)만 본다.
    pub fn claim_recent(
        &self,
        guild_id: u64,
        user_id: u64,
        origin: Origin,
        query: &str,
        now: Instant,
    ) -> Result<u64, VoiceError> {
        let key = recent_key(query);
        let mut recent = self.recent.lock().unwrap();
        recent.retain(|_, claims| {
            claims.retain(|claim| now.duration_since(claim.at) < RECENT_WINDOW);
            !claims.is_empty()
        });
        let claims = recent.entry((guild_id, user_id)).or_default();
        if claims
            .iter()
            // 글로 쓴 요청은 같은 말을 두 번 받아쓴 것이 아니다 — 같은 곡일 때만 막는다.
            .any(|claim| {
                let two_ears = claim.origin != origin
                    && claim.origin != Origin::Mention
                    && origin != Origin::Mention;
                two_ears || claim.key == key
            })
        {
            return Err(VoiceError::RecentDuplicate);
        }
        let id = self
            .next_claim
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        claims.push(RecentClaim {
            id,
            origin,
            key,
            at: now,
        });
        Ok(id)
    }

    /// 여러 곡 부탁의 자리와 속도 제한을 한 번에. 곡을 찾기 **전에** 부른다.
    pub(super) fn begin(
        &self,
        guild_id: u64,
        user_id: u64,
        origin: Origin,
        words: &str,
        now: Instant,
    ) -> Result<u64, VoiceError> {
        let claim = self.claim_recent(guild_id, user_id, origin, words, now)?;
        self.take_rate(guild_id, user_id, origin, now)
            .inspect_err(|_| self.release_recent(guild_id, user_id, claim))?;
        Ok(claim)
    }

    /// 여러 곡 부탁이 아니어서(곡 이름이었다) 같은 말을 한 곡 찾기로 다시 보낸다 — 자리와 속도 제한을 돌려준다.
    pub(super) fn take_back(&self, guild_id: u64, user_id: u64, claim: u64) {
        self.release_recent(guild_id, user_id, claim);
        self.last_request.lock().unwrap().remove(&(guild_id, user_id));
    }

    /// 곡 이름이 아닌 잡담이었다 — 바로 뒤의 진짜 부탁이 속도 제한에 걸리지 않게 돌려준다.
    pub(super) fn forgive(&self, guild_id: u64, user_id: u64) {
        self.last_request.lock().unwrap().remove(&(guild_id, user_id));
    }

    /// 담기에 실패했으면 자리를 돌려준다(다른 길이 다시 시도할 수 있게).
    pub(super) fn release_recent(&self, guild_id: u64, user_id: u64, claim: u64) {
        if let Some(claims) = self.recent.lock().unwrap().get_mut(&(guild_id, user_id)) {
            claims.retain(|entry| entry.id != claim);
        }
    }

    /// 되물었다 — 자리는 **돌려주지 않는다.** 같은 발화를 늦게 받아쓴 다른 길은 여전히 `duplicate`
    /// 로 끝나야 한다(사용자가 대답하기 전에 그 길이 추측한 곡을 담으면 안 된다). 같은 길의 대답
    /// (「응」 → 주소, 「아니 ○○」 → 새 곡명)은 막지 않게 검색어 칸만 비운다.
    fn hold_for_answer(&self, guild_id: u64, user_id: u64, claim: u64) {
        if let Some(claims) = self.recent.lock().unwrap().get_mut(&(guild_id, user_id))
            && let Some(entry) = claims.iter_mut().find(|entry| entry.id == claim)
        {
            entry.key = ASKED_KEY.into();
        }
    }
}

/// 되물은 자리의 검색어 칸. [`recent_key`] 는 글자·숫자만 남기므로 이 값과 겹칠 수 없다.
const ASKED_KEY: &str = "\u{1}asked";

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
        self.policy.take_rate(guild_id, user_id, Origin::Relay, now)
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
    /// 음악봇이 직접 들은 요청을 받는 서버인가(서버 켜기 + 직접 듣기 + 봇 주인 허용). **매번 새로** 읽는다.
    fn direct_enabled(&self, _guild_id: u64) -> bool {
        true
    }
    /// 요청자가 **지금** 들어가 있는 음성 채널(게이트웨이 캐시).
    fn requester_channel(&self, guild_id: u64, user_id: u64) -> Option<u64>;
    /// 봇이 실제로 연결된 음성 채널(songbird 라이브 연결).
    fn bot_channel(&self, guild_id: u64) -> BoxFuture<'_, Option<u64>>;
    /// 예전 허용 목록 파일을 **지금** 다시 읽은 이 서버 사용자들. 담기 직전 최종 확인에 쓴다
    /// (요청 시작 때 읽은 목록이 그사이 바뀌었을 수 있다). `None` 이면 처음 받은 목록을 쓴다.
    fn fresh_legacy(&self, _guild_id: u64) -> Option<Vec<u64>> {
        None
    }
    /// 음성 곡 담기 권한(`remote::voice_acl`). `legacy` 는 예전 파일의 이 서버 사용자들.
    fn voice_allowed(&self, guild_id: u64, user_id: u64, legacy: &[u64]) -> Result<(), VoiceError>;
    /// 서버 승인·정지·곡 담기 권한 규칙.
    fn check_access(&self, guild_id: u64, user_id: u64) -> Result<(), VoiceError>;
    /// 한 곡 찾기(`song_infer::resolve_spoken` — AI 추론·원곡 우선·긴 모음 빼기).
    /// 재생목록 링크는 이미 [`reject_collection`] 에서 걸렀다.
    fn resolve<'a>(
        &'a self,
        request: &'a PlayRequest,
    ) -> BoxFuture<'a, Result<crate::song_infer::Resolved, VoiceError>>;
    /// 요청 하나가 끝났다 — 담은 곡 제목, 못 찾았으면 `None`.
    fn note_request(&self, _guild_id: u64, _user_id: u64, _heard: &str, _queued: Option<&str>) {}
    /// 서버 곡 길이 상한을 넘나. 「긴 모음뿐인데 담을까?」를 묻기 전에 본다 — 「응」 해도 못 담을 곡은 묻지 않는다.
    fn too_long(&self, _guild_id: u64, _track: &TrackRef) -> bool {
        false
    }
    /// 합류 **전에** 보는 판정 — 차단·길이와, 잠금 없이 읽은 대기열로 본 중복·한도.
    /// 담을 수 없는 곡 때문에 봇이 괜히 들어오는 일을 막는다. 확정은 [`Self::enqueue`] 가 한다.
    /// 「바로 틀어줘」로 지금 곡을 끊어도 되나 — 명령 그룹·넘기기 권한·투표 규칙. 검색 전에 한 번,
    /// 담기 직전에(`enqueue`) 한 번 더 본다.
    fn may_cut(&self, _guild_id: u64, _user_id: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
        Box::pin(async { Ok(()) })
    }
    fn precheck<'a>(
        &'a self,
        guild_id: u64,
        user_id: u64,
        track: &'a TrackRef,
        now: bool,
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
        now: bool,
    ) -> BoxFuture<'_, Result<Queued, VoiceError>>;
    /// 재생 맞추기·대기열 방송·알림. **기다리지 않는다** — 다운로드가 응답을 붙잡지 않게.
    fn after_enqueue(&self, guild_id: u64, user_id: u64, queued: &Queued);
    /// 여러 곡을 담은 뒤처리 — 방송과 재생 맞추기를 한 번만 한다. 무엇을 담았는지는 부른 쪽이 목록으로 알린다.
    fn after_many(&self, guild_id: u64);
}

/// 봇이 어디 있든 요청자 채널과 맞춰 본다. 다른 채널이면 거부, 없으면 합류할 채널.
fn plan_join(bot: Option<u64>, requester: u64) -> Result<Option<u64>, VoiceError> {
    match bot {
        Some(channel) if channel == requester => Ok(None),
        Some(_) => Err(VoiceError::OtherChannel),
        None => Ok(Some(requester)),
    }
}

/// 찾은 결과를 담을 곡 또는 되묻기로. `can_ask` 가 아니면 되묻지 않는다 —
/// 확신이 낮아도 그 곡을 담고, 대상을 모르거나 긴 모음뿐이면 `not_found` 로 답한다.
fn settle(
    resolved: crate::song_infer::Resolved,
    can_ask: bool,
) -> Result<(TrackRef, Option<String>), VoiceError> {
    use crate::song_infer::{LONG_ONLY_QUESTION, Resolved};
    match resolved {
        Resolved::Track {
            track,
            confident,
            note,
            ..
        } => {
            if confident || !can_ask {
                return Ok((track, note));
            }
            let title = track.display_title().to_string();
            Err(VoiceError::Confirm {
                message: format!("「{title}」 맞아?"),
                title,
                suggested_query: track.source_url.clone(),
            })
        }
        Resolved::Unclear { question } if can_ask => Err(VoiceError::Clarify(question)),
        Resolved::Unclear { question } => Err(VoiceError::NotFound(question)),
        Resolved::LongOnly { track } if can_ask => Err(VoiceError::Confirm {
            message: LONG_ONLY_QUESTION.into(),
            title: track.display_title().to_string(),
            suggested_query: track.source_url.clone(),
        }),
        Resolved::LongOnly { .. } => Err(VoiceError::NotFound(
            "찾은 게 긴 모음 영상뿐이에요. 곡 이름을 더 정확히 말해 주세요.".into(),
        )),
        Resolved::NotFound(reason) => Err(VoiceError::NotFound(reason)),
    }
}

/// 긴 모음뿐인데 그마저 서버 길이 상한을 넘을 때.
const LONG_TOO_LONG: &str = "찾은 게 이 서버 길이 제한보다 긴 모음 영상뿐이에요. 곡 이름을 더 정확히 말해 주세요.";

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
    handle_request(&gate.policy, host, &legacy, request, Origin::Relay, now).await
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
    origin: Origin,
    now: Instant,
) -> Result<Queued, VoiceError> {
    handle_request_live(policy, host, legacy, request, origin, now, &|| true).await
}

/// [`handle_request`] 에 「이 요청이 아직 유효한가」를 더 묻는 판. 직접 듣기는 듣기 세션의
/// 세대·켜짐·채널을 여기로 넘긴다 — 검색·합류를 기다리는 사이 끄기·권한 저장·채널 이동이
/// 있었으면 **담기 직전**에 걸러진다.
pub async fn handle_request_live(
    policy: &VoicePolicy,
    host: &dyn VoiceHost,
    legacy: &[u64],
    request: PlayRequest,
    origin: Origin,
    now: Instant,
    live: &(dyn Fn() -> bool + Send + Sync),
) -> Result<Queued, VoiceError> {
    let (guild_id, user_id) = (request.guild_id, request.user_id);
    still_wanted(host, legacy, &request, origin)?;
    if !live() {
        return Err(VoiceError::Cancelled);
    }
    // 다른 길이 방금 같은 말을 받았으면 여기서 끝(속도 제한보다 먼저 — 이쪽이 더 정확한 답이다).
    // 「밤편지 틀어줘」 뒤의 「밤편지 바로 틀어줘」는 다시 보낸 요청이 아니라 다른 부탁이다.
    let claimed = if request.now { format!("바로 {}", request.query) } else { request.query.clone() };
    let claim = policy.claim_recent(guild_id, user_id, origin, &claimed, now)?;
    let result = admit(policy, host, legacy, &request, origin, now, live).await;
    match &result {
        Ok(_) => {}
        // 되물었다 — 대답을 기다리는 동안 다른 길이 같은 발화로 먼저 담지 못하게 자리를 쥔다.
        Err(VoiceError::Confirm { .. } | VoiceError::Clarify(_)) => {
            policy.hold_for_answer(guild_id, user_id, claim)
        }
        Err(_) => policy.release_recent(guild_id, user_id, claim),
    }
    // 다음 요청의 추론에 줄 흐름 — 담은 곡과 못 찾은 말만(권한·속도 제한 같은 거절은 곡 이야기가 아니다).
    match &result {
        Ok(queued) => host.note_request(guild_id, user_id, &request.query, Some(&queued.title)),
        // 곡 이름만 부른 말은 잡담이었을 수 있다 — 못 찾았으면 남기지 않는다.
        Err(VoiceError::NotFound(_)) if !request.bare => host.note_request(guild_id, user_id, &request.query, None),
        Err(_) => {}
    }
    result
}

/// 이 요청을 **지금** 받아도 되나 — 서버 켜기(길마다), 음성 곡 담기 권한, 요청자가 그 채널에 있는지.
/// 처음에 한 번, 느린 검색이 끝나고 길드 잠금 안에서 한 번 더 본다(그사이 끄기·철회·퇴장).
fn still_wanted(
    host: &dyn VoiceHost,
    legacy: &[u64],
    request: &PlayRequest,
    origin: Origin,
) -> Result<(), VoiceError> {
    let enabled = match origin {
        Origin::Relay => host.relay_enabled(request.guild_id),
        Origin::Direct => host.direct_enabled(request.guild_id),
        Origin::Mention => true,
    };
    if !enabled {
        return Err(VoiceError::Disabled);
    }
    host.voice_allowed(request.guild_id, request.user_id, legacy)
}

/// 길드 잠금 안의 확인 — 기다리는 사이(검색·합류) 바뀐 것이 있으면 `Cancelled`.
///
/// 켜짐(길마다)·음성 곡 담기 권한(예전 파일은 **다시 읽어서**)·승인/정지/곡 담기 규칙·요청자 채널·
/// 호출부의 유효성(직접 듣기 세대). `bot_here` 면 봇도 요청 채널에 있어야 한다.
async fn recheck(
    host: &dyn VoiceHost,
    legacy: &[u64],
    request: &PlayRequest,
    origin: Origin,
    live: &(dyn Fn() -> bool + Send + Sync),
    bot_here: bool,
) -> Result<(), VoiceError> {
    let (guild_id, user_id) = (request.guild_id, request.user_id);
    let fresh = host.fresh_legacy(guild_id);
    let legacy = fresh.as_deref().unwrap_or(legacy);
    match still_wanted(host, legacy, request, origin) {
        Ok(()) => {}
        Err(VoiceError::Disabled | VoiceError::NotAllowed) => {
            return Err(VoiceError::Cancelled);
        }
        Err(error) => return Err(error),
    }
    host.check_access(guild_id, user_id)
        .map_err(|_| VoiceError::Cancelled)?;
    if host.requester_channel(guild_id, user_id) != Some(request.voice_channel_id) {
        return Err(VoiceError::Cancelled);
    }
    if !live() {
        return Err(VoiceError::Cancelled);
    }
    if bot_here && host.bot_channel(guild_id).await != Some(request.voice_channel_id) {
        return Err(VoiceError::Cancelled);
    }
    Ok(())
}

async fn admit(
    policy: &VoicePolicy,
    host: &dyn VoiceHost,
    legacy: &[u64],
    request: &PlayRequest,
    origin: Origin,
    now: Instant,
    live: &(dyn Fn() -> bool + Send + Sync),
) -> Result<Queued, VoiceError> {
    let (guild_id, user_id) = (request.guild_id, request.user_id);
    policy.take_rate(guild_id, user_id, origin, now)?;
    // 음성이 들린 채널과 디스코드가 아는 채널이 다르면 받지 않는다.
    if host.requester_channel(guild_id, user_id) != Some(request.voice_channel_id) {
        return Err(VoiceError::NotInVoice);
    }
    // 느린 검색 전에 한 번 거른다. 확정은 아래 잠금 안에서 다시 본다.
    let bot_before = host.bot_channel(guild_id).await;
    if origin == Origin::Direct && bot_before != Some(request.voice_channel_id) {
        // 직접 듣기는 봇이 그 채널에 있어야 생긴다 — 그새 나갔으면 데려오지 않는다.
        return Err(VoiceError::Cancelled);
    }
    plan_join(bot_before, request.voice_channel_id)?;
    host.check_access(guild_id, user_id)?;
    if request.now {
        host.may_cut(guild_id, user_id).await?;
    }
    reject_collection(&request.query)?;
    let resolved = match host.resolve(request).await? {
        crate::song_infer::Resolved::LongOnly { track } if host.too_long(guild_id, &track) => {
            crate::song_infer::Resolved::NotFound(LONG_TOO_LONG.into())
        }
        other => other,
    };
    let settled = settle(resolved, request.can_ask);
    if matches!(
        settled,
        Err(VoiceError::Confirm { .. } | VoiceError::Clarify(_))
    ) {
        // 되묻기 전에도 그사이 끄기·철회가 있었으면 묻지 않는다.
        recheck(host, legacy, request, origin, live, false).await?;
        policy.note_asked(guild_id, user_id, origin, now);
    }
    let (track, note) = settled?;
    host.precheck(guild_id, user_id, &track, request.now).await?;

    let lock = policy.guild_lock(guild_id);
    let held = lock.lock().await;
    // 검색하는 사이 바뀐 것 — 끄기·권한 철회·요청자 퇴장·세대 변화면 담지 않는다.
    recheck(host, legacy, request, origin, live, false).await?;
    let join = plan_join(host.bot_channel(guild_id).await, request.voice_channel_id)?;
    // 처음엔 봇이 있었는데 지금 없다 = 그사이 `/나가기`·퇴장. 옛 요청으로 다시 끌고 오지 않는다.
    if join.is_some() && (origin == Origin::Direct || bot_before.is_some()) {
        return Err(VoiceError::Cancelled);
    }
    if let Some(channel) = join {
        host.join(guild_id, channel).await?;
    }
    // **최종 확인 — 대기열에 넣기 직전, 잠금 안.** 합류는 최대 15+5초 걸린다. 그사이의 끄기·
    // 권한 철회·예전 파일 변경·요청자 퇴장·봇 퇴장·직접 듣기 세대 변화면 담지 않고, 방금 들어왔으면 나간다.
    if let Err(error) = recheck(host, legacy, request, origin, live, true).await {
        if join.is_some() {
            host.leave(guild_id).await;
        }
        return Err(error);
    }
    let mut queued = match host.enqueue(guild_id, user_id, track, request.now).await {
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
    queued.note = note;
    host.after_enqueue(guild_id, user_id, &queued);
    Ok(queued)
}

/// 한 번에 담을 곡들. 이미 찾아서 사람에게 보여 준(또는 고른) 바로 그 영상이다.
pub struct Batch<'a> {
    pub guild_id: u64,
    pub user_id: u64,
    pub channel: u64,
    pub tracks: &'a [TrackRef],
    pub origin: Origin,
    /// 봇이 음성에 없으면 들어가도 되나. 곡을 고르는 사이 봇이 나갔으면 다시 끌고 오지 않는다.
    pub may_join: bool,
}

/// 여러 곡 담기의 결과. 번호는 [`Batch::tracks`] 의 자리.
#[derive(Debug, Default)]
pub struct Many {
    pub queued: Vec<(usize, Queued)>,
    pub missed: Vec<(usize, VoiceError)>,
}

/// 여러 곡을 한 잠금 안에서 담는다 — 한 곡 담기([`admit`])와 같은 확인을 지난다. 곡마다 차단·길이·중복·한도를
/// 보고, 못 담은 곡은 까닭과 함께 돌려준다. `Err` 면 아무것도 담지 않은 것이다.
pub async fn admit_many(
    policy: &VoicePolicy,
    host: &dyn VoiceHost,
    legacy: &[u64],
    batch: Batch<'_>,
    live: &(dyn Fn() -> bool + Send + Sync),
) -> Result<Many, VoiceError> {
    let Batch { guild_id, user_id, channel, tracks, origin, may_join } = batch;
    let request = PlayRequest {
        guild_id,
        user_id,
        voice_channel_id: channel,
        query: String::new(),
        request_id: String::new(),
        ts: 0,
        transcript: None,
        title_alt: None,
        title_weak: None,
        deadline: None,
        can_ask: false,
        exact: true,
        direct: true,
        now: false,
        typed: false,
        bare: false,
    };
    // 까닭을 사람에게 말할 수 있는 확인은 여기서. 잠금 안에서는 「그사이 바뀌었다」로만 답한다.
    let fresh = host.fresh_legacy(guild_id);
    still_wanted(host, fresh.as_deref().unwrap_or(legacy), &request, origin)?;
    host.check_access(guild_id, user_id)?;
    if host.requester_channel(guild_id, user_id) != Some(channel) {
        return Err(VoiceError::NotInVoice);
    }
    if plan_join(host.bot_channel(guild_id).await, channel)?.is_some() && !may_join {
        return Err(VoiceError::Cancelled);
    }
    let mut many = Many::default();
    let mut wanted: Vec<usize> = Vec::new();
    for (place, track) in tracks.iter().enumerate() {
        match host.precheck(guild_id, user_id, track, false).await {
            Ok(()) => wanted.push(place),
            Err(full @ VoiceError::QueueFull(_)) => {
                // 꽉 찼으면 뒤의 곡도 못 담는다 — 곡마다 물어 기록을 채우지 않는다.
                many.missed.extend((place..tracks.len()).map(|place| (place, full.clone())));
                break;
            }
            Err(error) => many.missed.push((place, error)),
        }
    }
    if wanted.is_empty() {
        return Ok(many);
    }
    let lock = policy.guild_lock(guild_id);
    let held = lock.lock().await;
    recheck(host, legacy, &request, origin, live, false).await?;
    let join = plan_join(host.bot_channel(guild_id).await, channel)?;
    if join.is_some() && !may_join {
        return Err(VoiceError::Cancelled);
    }
    if let Some(channel) = join {
        host.join(guild_id, channel).await?;
    }
    if let Err(error) = recheck(host, legacy, &request, origin, live, true).await {
        if join.is_some() {
            host.leave(guild_id).await;
        }
        return Err(error);
    }
    let mut left = wanted.into_iter();
    while let Some(place) = left.next() {
        match host.enqueue(guild_id, user_id, tracks[place].clone(), false).await {
            Ok(queued) => many.queued.push((place, queued)),
            Err(full @ VoiceError::QueueFull(_)) => {
                many.missed.push((place, full.clone()));
                many.missed.extend(left.by_ref().map(|place| (place, full.clone())));
            }
            Err(error) => many.missed.push((place, error)),
        }
    }
    if many.queued.is_empty() {
        if join.is_some() {
            host.leave(guild_id).await;
        }
        return Ok(many);
    }
    drop(held);
    host.after_many(guild_id);
    Ok(many)
}

/// 담기 한도 판정. 「바로」면 이미 대기열에 있는 곡도 된다 — 새로 담지 않고 그 항목을 올린다.
fn admission(
    track: &TrackRef,
    player: &crate::models::GuildPlayerState,
    user_id: u64,
    settings: &crate::remote::RemoteGuildSettings,
    now: bool,
) -> Result<(), VoiceError> {
    let key = track.cache_key();
    if now && player.upcoming.iter().any(|item| item.track.cache_key() == key) {
        return Ok(());
    }
    super::remote::queue_admission(track, player, user_id, settings).map_err(queue_error)
}

/// 음성 조작 하나에 걸리는 서버 규칙 — 디스코드 명령 그룹(껐으면 그만)과 리모컨 권한 규칙.
/// `rule` 이 `None` 이면 그룹만 본다(보여 주기만 하는 명령).
fn control_rule(
    settings: &crate::remote::RemoteGuildSettings,
    member: &super::remote::MemberContext,
    canonical: &str,
    rule: Option<(&str, crate::remote::PermissionRule)>,
) -> Result<(), String> {
    if let Some(group) = crate::commands::handlers::command_group_block(settings, canonical) {
        return Err(format!(
            "이 서버는 「{}」 명령을 꺼 뒀어요. 음성이나 멘션으로도 할 수 없어요.",
            group.label
        ));
    }
    match rule {
        Some((key, rule)) if !super::remote::permission_allowed(key, rule, settings, member) => {
            Err("이 서버에서 그걸 할 권한이 없어요.".into())
        }
        _ => Ok(()),
    }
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
pub(super) fn queue_error(reject: super::remote::QueueReject) -> VoiceError {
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
    /// 채팅 멘션으로 온 요청인가 — 활동 기록에 그렇게 남기고, 답은 부른 글에 다니 알림 채널에는 따로 알리지 않는다.
    pub mention: bool,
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

    /// 음성 조작(멈추기·이어 틀기·볼륨·넘기기·묻기) 권한 — 같은 이름의 디스코드 명령 `canonical` 을 끈 서버,
    /// 리모컨 권한 규칙, 승인·정지를 모두 본다. 설정은 부를 때마다 새로 읽는다.
    pub(super) fn control_access(
        &self,
        guild_id: u64,
        user_id: u64,
        canonical: &str,
    ) -> Result<(), VoiceError> {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        let rule = match canonical {
            "pause" | "resume" => Some(("playback", settings.playback_rule)),
            "skip" => Some(("skip", settings.skip_rule)),
            "volume" => Some(("volume", settings.volume_rule)),
            _ => None,
        };
        self.check_approved(guild_id, user_id)?;
        if rule.is_some() {
            self.check_not_suspended(guild_id, user_id)?;
        }
        let (member, _) = self.member_context(guild_id, user_id, &settings);
        control_rule(&settings, &member, canonical, rule).map_err(VoiceError::Forbidden)
    }

    /// 관리자·봇 주인인가(투표 없이 넘긴다).
    pub(super) fn is_manager(&self, guild_id: u64, user_id: u64) -> bool {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        self.member_context(guild_id, user_id, &settings).0.is_admin
    }

    /// [`Self::is_manager`] 와 같되, 캐시가 아니라 디스코드가 이번 상호작용에 실어 보낸 **지금 역할**로 본다.
    pub(super) fn is_manager_with(&self, guild_id: u64, user_id: u64, roles: &[u64]) -> bool {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        self.context_of(guild_id, user_id, &settings, roles.to_vec()).is_admin
    }

    /// 「바로 틀어줘」로 `player` 의 지금 곡을 끊어도 되나. `held` 면 끊지 않고 맨 앞에 두는 것이라 이 곡을 두고
    /// 투표할 일은 없지만, 넘기기 권한은 똑같이 있어야 한다(끊을 자격은 찾기 전에 [`VoiceHost::may_cut`] 으로도 봤다).
    fn cut_check(
        &self,
        guild_id: u64,
        user_id: u64,
        player: &crate::models::GuildPlayerState,
        held: bool,
    ) -> Result<(), VoiceError> {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        let (member, _) = self.member_context(guild_id, user_id, &settings);
        control_rule(&settings, &member, "playnow", None).map_err(VoiceError::Forbidden)?;
        let Some(current) = player.current_item.as_ref() else {
            return Ok(());
        };
        let denied = |_| {
            VoiceError::Forbidden(
                "지금 곡을 끊을 권한이 없어요. 「○○ 틀어줘」라고 하면 대기열에 담아요.".into(),
            )
        };
        // 그룹은 위에서 `/바로재생` 으로 봤다. 여기서는 넘기기 규칙만(멈춰 둔 곡이면 재생 규칙도).
        control_rule(&settings, &member, "playnow", Some(("skip", settings.skip_rule)))
            .map_err(denied)?;
        if held {
            return Ok(());
        }
        if player.is_paused {
            control_rule(&settings, &member, "playnow", Some(("playback", settings.playback_rule)))
                .map_err(denied)?;
        }
        if !super::remote::may_cut_alone(
            &self.state,
            guild_id,
            user_id,
            member.is_admin,
            &settings,
            Some(current),
        ) {
            return Err(VoiceError::Forbidden(
                "이 서버는 투표로 곡을 넘겨서 지금 곡을 바로 끊을 수 없어요. 「○○ 틀어줘」라고 하면 대기열에 담아요."
                    .into(),
            ));
        }
        Ok(())
    }

    pub(super) fn check_approved(&self, guild_id: u64, user_id: u64) -> Result<(), VoiceError> {
        if !super::remote::bot_in_guild(&self.state, guild_id) {
            return Err(VoiceError::GuildUnavailable("봇이 이 Discord 서버에 없어요.".into()));
        }
        if super::remote::is_owner_user(&self.state, user_id) { Ok(()) } else { self.approved(guild_id) }
    }

    /// 봇을 쓰기로 승인된 서버인가. 봇 주인이어도 예외가 없다.
    pub(super) fn approved(&self, guild_id: u64) -> Result<(), VoiceError> {
        let approval = self
            .state
            .app
            .remote
            .guild_approval(guild_id)
            .map(|row| row.status)
            .unwrap_or_default();
        if approval.is_usable() { Ok(()) } else { Err(VoiceError::GuildUnavailable(approval.reason().into())) }
    }

    fn check_not_suspended(&self, guild_id: u64, user_id: u64) -> Result<(), VoiceError> {
        use crate::remote::SuspensionScope;
        match self
            .state
            .app
            .remote
            .active_suspensions(guild_id, user_id)
            .into_iter()
            .find(|item| matches!(item.scope, SuspensionScope::Queue | SuspensionScope::All))
        {
            Some(hit) => Err(VoiceError::Suspended(format!(
                "{} 정지 중이에요.{}",
                hit.scope.label(),
                hit.reason
                    .as_deref()
                    .map(|reason| format!(" 사유: {reason}"))
                    .unwrap_or_default()
            ))),
            None => Ok(()),
        }
    }

    pub(super) fn display_name_of(&self, guild_id: u64, user_id: u64) -> String {
        self.display_name(guild_id, user_id)
    }

    /// 서버 관리자 판정 — 리모컨 멤버 목록과 같은 식(소유자·ADMINISTRATOR·MANAGE_GUILD·관리자 역할).
    fn member_context(
        &self,
        guild_id: u64,
        user_id: u64,
        settings: &crate::remote::RemoteGuildSettings,
    ) -> (super::remote::MemberContext, bool) {
        let member = self.member(guild_id, user_id);
        let roles_known = member.is_some();
        let role_ids: Vec<u64> = member
            .as_ref()
            .map(|member| member.roles.iter().map(|role| role.get()).collect())
            .unwrap_or_default();
        (self.context_of(guild_id, user_id, settings, role_ids), roles_known)
    }

    fn context_of(
        &self,
        guild_id: u64,
        user_id: u64,
        settings: &crate::remote::RemoteGuildSettings,
        role_ids: Vec<u64>,
    ) -> super::remote::MemberContext {
        use serenity::all::{GuildId, Permissions, RoleId};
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
        super::remote::MemberContext {
            is_admin,
            // 요청자 채널 = 봇 채널(또는 봇이 곧 그 채널로 들어간다)은 위에서 이미 확인했다.
            same_voice_channel: true,
            bot_in_voice: true,
            role_ids,
        }
    }
}

impl VoiceHost for AppVoiceHost {
    fn relay_enabled(&self, guild_id: u64) -> bool {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        crate::remote::voice_acl::relay_enabled(settings.voice_listen.as_ref())
    }

    fn direct_enabled(&self, guild_id: u64) -> bool {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        let global = self.state.app.db.load_global_settings().voice_listen_allowed;
        crate::remote::voice_acl::direct_enabled(settings.voice_listen.as_ref(), global)
    }

    fn note_request(&self, guild_id: u64, user_id: u64, heard: &str, queued: Option<&str>) {
        let app = &self.state.app;
        let requests = app.song_infer.requests();
        if !app.song_infer.is_enabled() || !app.remote.load_guild_settings(guild_id).voice_smart_search {
            return requests.forget(guild_id);
        }
        // 주소로 담은 것은 들은 말이 없다 — 곡 제목이 곧 부탁한 말이다.
        let link = crate::media::resolver::can_resolve(heard);
        let heard = if link { queued.unwrap_or("") } else { heard };
        if !heard.is_empty() {
            requests.note(guild_id, user_id, heard, queued, Instant::now());
        }
    }

    fn too_long(&self, guild_id: u64, track: &TrackRef) -> bool {
        let settings = self.state.app.remote.load_guild_settings(guild_id);
        super::remote::track_too_long(settings.max_track_seconds, track)
    }

    fn fresh_legacy(&self, guild_id: u64) -> Option<Vec<u64>> {
        Some(legacy_users_in(
            &legacy_allow_path(&self.state.app.config.data_root),
            guild_id,
        ))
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
        self.check_approved(guild_id, user_id)?;
        self.check_not_suspended(guild_id, user_id)?;
        let app = &self.state.app;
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

    fn may_cut(&self, guild_id: u64, user_id: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
        Box::pin(async move {
            let player = self.state.app.player.get_state(guild_id).await;
            self.cut_check(guild_id, user_id, &player, false)
        })
    }

    fn resolve<'a>(
        &'a self,
        request: &'a PlayRequest,
    ) -> BoxFuture<'a, Result<crate::song_infer::Resolved, VoiceError>> {
        use crate::song_infer::{Spoken, resolve_spoken};
        Box::pin(async move {
            let spoken = Spoken {
                query: request.query.clone(),
                user_id: request.user_id,
                transcript: request.transcript.clone(),
                title_alt: request.title_alt.clone(),
                title_weak: request.title_weak.clone(),
                deadline: request.deadline,
                exact: request.exact,
                typed: request.typed,
                bare: request.bare,
                quiet: request.direct,
                trace_id: request.direct.then(|| request.request_id.clone()),
            };
            Ok(resolve_spoken(&self.state.app, request.guild_id, &spoken).await)
        })
    }

    fn precheck<'a>(
        &'a self,
        guild_id: u64,
        user_id: u64,
        track: &'a TrackRef,
        now: bool,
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
                admission(track, &player, user_id, &settings, now)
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
        now: bool,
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
            let queued = if now {
                let cut_in = app.player.cut_in(guild_id, item, |player, _, held| {
                        // 검색하는 사이 곡이 바뀌었을 수 있다 — 지금 나오는 곡으로 다시 판정한다.
                        self.cut_check(guild_id, user_id, player, held)?;
                        admission(&track, player, user_id, &settings, true)
                    });
                app.coordinator.swap(app, guild_id, cut_in).await
            } else {
                app.player
                    .enqueue_checked(guild_id, item, |player| {
                        super::remote::queue_admission(&track, player, user_id, &settings)
                    })
                    .await
                    .map(|state| (state, item_id))
                    .map_err(queue_error)
            };
            let (queued, item_id) = match queued {
                Ok(queued) => queued,
                Err(error) => {
                    self.audit_reject(guild_id, user_id, &track, &error);
                    return Err(error);
                }
            };
            let held = now && queued.current_item.as_ref().is_none_or(|current| current.id != item_id);
            let now = now && !held;
            super::remote::audit_ok_as(
                &self.state,
                guild_id,
                user_id,
                &name,
                if now { "playback.now" } else { "queue.add" },
                Some(&title),
                Some(if self.mention { "mention" } else { "voice" }),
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
                note: None,
                now,
                held,
            })
        })
    }

    fn after_enqueue(&self, guild_id: u64, user_id: u64, queued: &Queued) {
        let state = self.state.clone();
        let title = queued.title.clone();
        let now = queued.now;
        let mention = self.mention;
        tokio::spawn(async move {
            let app = state.app.clone();
            if now {
                // 넘기기와 같은 뒤처리 — 옛 곡 소리는 곡을 바꿀 때 이미 끊었다. 무엇을 틀었는지는 직접 듣기가 알린다.
                crate::commands::handlers::settle_manual_skip(&app, guild_id).await;
                super::remote::broadcast_playback(&state, guild_id, true).await;
                return;
            }
            super::remote::broadcast_queue(&state, guild_id).await;
            if !mention {
                announce(&app, guild_id, user_id, &title).await;
            }
            // 곡을 받는 동안(최대 수 분) 걸릴 수 있다. 응답은 이미 나갔다.
            app.coordinator.sync_guild(&app, guild_id).await;
        });
    }

    fn after_many(&self, guild_id: u64) {
        let state = self.state.clone();
        tokio::spawn(async move {
            super::remote::broadcast_queue(&state, guild_id).await;
            state.app.coordinator.sync_guild(&state.app, guild_id).await;
        });
    }
}

/// 알림 채널이 기록돼 있으면 한 줄 남긴다. 멘션은 보이되 알림(핑)은 울리지 않게 한다.
async fn announce(app: &Arc<crate::app::App>, guild_id: u64, user_id: u64, title: &str) {
    let Some(http) = app.http.get() else { return };
    let Some(channel) = app.announce_channel(guild_id) else {
        return;
    };
    let message = serenity::builder::CreateMessage::new()
        .content(format!("🎵 <@{user_id}> 음성 요청: {title}"))
        .allowed_mentions(serenity::builder::CreateAllowedMentions::new());
    if let Err(error) = serenity::model::id::ChannelId::new(channel)
        .send_message(http, message)
        .await
    {
        app.log.warn(
            "VoiceApi",
            &format!("Chat notice in guild {guild_id} not sent (channel {channel}: {error})."),
        );
    }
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
        host: Arc::new(AppVoiceHost { state, mention: false }),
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
                    // AI 가 추천으로 골랐을 때만 — 「○○ 담았어(신나는 노래로 골랐어)」.
                    "note": queued.note,
                })),
            )
                .into_response()
        }
        Err(error) => {
            log.info(
                "VoiceApi",
                &format!("Voice request answered without queueing: {}.", error.code()),
            );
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
    super::voice_listen::note_assistant(request.bot_user_id, request.listening.as_deref());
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

    /// 검색하는 사이 일어나는 일(시험용).
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum DuringSearch {
        Nothing,
        /// 관리자가 콘솔에서 껐다.
        Disable,
        /// 이 사람의 권한을 철회했다.
        Revoke,
        /// 요청자가 채널을 나갔다.
        RequesterLeaves,
        /// 봇이 `/나가기` 로 나갔다.
        BotLeaves,
    }

    struct FakeHost {
        requester: Mutex<Option<u64>>,
        enabled: std::sync::atomic::AtomicBool,
        revoked: std::sync::atomic::AtomicBool,
        during_search: Mutex<DuringSearch>,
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
        /// 합류하는 동안(최대 15+5초) 일어나는 일.
        during_join: Mutex<DuringSearch>,
        /// 지금 다시 읽은 예전 파일(`None` = 처음 받은 목록 그대로).
        fresh: Mutex<Option<Vec<u64>>>,
        /// 「바로 틀어줘」를 이 말로 거절한다(명령 그룹·권한·투표).
        no_cut: Option<String>,
        /// 추론에 줄 흐름으로 넘어온 것 — (사람, 들은 말, 담은 곡).
        noted: Mutex<Vec<(u64, String, Option<String>)>>,
        /// 이만큼 담으면 대기열이 찬다.
        room: usize,
        /// 이 id 의 곡은 이미 대기열에 있다.
        known: Vec<&'static str>,
    }

    impl FakeHost {
        fn new(requester: Option<u64>, bot: Option<u64>) -> Self {
            Self {
                requester: Mutex::new(requester),
                enabled: std::sync::atomic::AtomicBool::new(true),
                revoked: std::sync::atomic::AtomicBool::new(false),
                during_search: Mutex::new(DuringSearch::Nothing),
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
                during_join: Mutex::new(DuringSearch::Nothing),
                fresh: Mutex::new(None),
                no_cut: None,
                noted: Mutex::new(Vec::new()),
                room: usize::MAX,
                known: Vec::new(),
            }
        }
    }

    impl VoiceHost for FakeHost {
        fn note_request(&self, _: u64, user_id: u64, heard: &str, queued: Option<&str>) {
            self.noted.lock().unwrap().push((user_id, heard.into(), queued.map(str::to_string)));
        }
        fn relay_enabled(&self, _: u64) -> bool {
            self.enabled.load(Ordering::SeqCst)
        }
        fn direct_enabled(&self, _: u64) -> bool {
            self.enabled.load(Ordering::SeqCst)
        }
        fn requester_channel(&self, _: u64, _: u64) -> Option<u64> {
            *self.requester.lock().unwrap()
        }
        fn bot_channel(&self, _: u64) -> BoxFuture<'_, Option<u64>> {
            Box::pin(async move { *self.bot.lock().unwrap() })
        }
        fn fresh_legacy(&self, _: u64) -> Option<Vec<u64>> {
            self.fresh.lock().unwrap().clone()
        }
        fn voice_allowed(&self, _: u64, user_id: u64, legacy: &[u64]) -> Result<(), VoiceError> {
            use crate::remote::voice_acl::{VoiceSubject, decide};
            if self.revoked.load(Ordering::SeqCst) {
                return Err(VoiceError::NotAllowed);
            }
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
        fn may_cut(&self, _: u64, _: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
            Box::pin(async move {
                match &self.no_cut {
                    Some(why) => Err(VoiceError::Forbidden(why.clone())),
                    None => Ok(()),
                }
            })
        }
        fn resolve<'a>(
            &'a self,
            request: &'a PlayRequest,
        ) -> BoxFuture<'a, Result<crate::song_infer::Resolved, VoiceError>> {
            use crate::song_infer::Resolved;
            Box::pin(async move {
                match *self.during_search.lock().unwrap() {
                    DuringSearch::Nothing => {}
                    DuringSearch::Disable => self.enabled.store(false, Ordering::SeqCst),
                    DuringSearch::Revoke => self.revoked.store(true, Ordering::SeqCst),
                    DuringSearch::RequesterLeaves => *self.requester.lock().unwrap() = None,
                    DuringSearch::BotLeaves => *self.bot.lock().unwrap() = None,
                }
                let sure = |confident: bool, note: Option<&str>| Resolved::Track {
                    track: track("abc", Some(200.0)),
                    confident,
                    reason: String::new(),
                    note: note.map(str::to_string),
                };
                Ok(match request.query.as_str() {
                    "없는 곡" => Resolved::NotFound("찾은 곡이 없어요.".into()),
                    // song_infer 가 고르기 pick=0 을 받으면 이렇게 돌려준다(Outcome::NoMatch)
                    "맞는 후보 없음" => {
                        Resolved::NotFound(crate::song_infer::NO_MATCH.into())
                    }
                    "애매한 곡" => sure(false, None),
                    "이거" => Resolved::Unclear {
                        question: "어떤 곡 말이야?".into(),
                    },
                    "긴 모음" => Resolved::LongOnly {
                        track: track("long", Some(3600.0)),
                    },
                    "신나는 노래" => sure(true, Some("신나는 노래로 골랐어")),
                    _ => sure(true, None),
                })
            })
        }
        fn precheck<'a>(
            &'a self,
            _: u64,
            _: u64,
            track: &'a TrackRef,
            _: bool,
        ) -> BoxFuture<'a, Result<(), VoiceError>> {
            Box::pin(async move {
                if self.known.contains(&track.content_id.as_str()) {
                    return Err(VoiceError::Duplicate);
                }
                Ok(())
            })
        }
        fn join(&self, _: u64, channel_id: u64) -> BoxFuture<'_, Result<(), VoiceError>> {
            Box::pin(async move {
                self.joins.fetch_add(1, Ordering::SeqCst);
                if self.join_fails {
                    return Err(VoiceError::JoinFailed("시간 초과".into()));
                }
                *self.bot.lock().unwrap() = Some(channel_id);
                match *self.during_join.lock().unwrap() {
                    DuringSearch::Nothing => {}
                    DuringSearch::Disable => self.enabled.store(false, Ordering::SeqCst),
                    DuringSearch::Revoke => self.revoked.store(true, Ordering::SeqCst),
                    DuringSearch::RequesterLeaves => *self.requester.lock().unwrap() = None,
                    DuringSearch::BotLeaves => *self.bot.lock().unwrap() = None,
                }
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
            now: bool,
        ) -> BoxFuture<'_, Result<Queued, VoiceError>> {
            Box::pin(async move {
                if let Some(error) = &self.enqueue_fails {
                    return Err(error.clone());
                }
                if self.commits.load(Ordering::SeqCst) >= self.room {
                    return Err(VoiceError::QueueFull("꽉 찼어요.".into()));
                }
                self.commits.fetch_add(1, Ordering::SeqCst);
                *self.last_join.lock().unwrap() = Some(*self.bot.lock().unwrap());
                Ok(Queued {
                    item_id: "item-1".into(),
                    title: track.display_title().to_string(),
                    duration_seconds: track.duration.map(|d| d.as_secs_f64() as u64),
                    queue_position: Some(1),
                    joined: false,
                    note: None,
                    now,
                    held: false,
                })
            })
        }
        fn after_enqueue(&self, _: u64, _: u64, _: &Queued) {
            self.after.fetch_add(1, Ordering::SeqCst);
        }
        fn after_many(&self, _: u64) {
            self.after.fetch_add(1, Ordering::SeqCst);
        }
    }

    async fn put(host: &FakeHost, ids: &[&str], origin: Origin, may_join: bool) -> Result<Many, VoiceError> {
        let tracks: Vec<TrackRef> = ids.iter().map(|id| track(id, Some(200.0))).collect();
        let batch = Batch { guild_id: GUILD, user_id: USER, channel: CHANNEL, tracks: &tracks, origin, may_join };
        admit_many(&VoicePolicy::default(), host, &[USER], batch, &|| true).await
    }

    fn places<T>(list: &[(usize, T)]) -> Vec<usize> {
        list.iter().map(|(place, _)| *place).collect()
    }

    /// 여러 곡 — 담을 수 있는 것만 담고 나머지는 까닭을 돌려준다. 합류와 뒤처리는 한 번씩.
    #[tokio::test]
    async fn many_songs_at_once() {
        let mut host = FakeHost::new(Some(CHANNEL), None);
        host.known = vec!["b"];
        host.room = 2;
        let many = put(&host, &["a", "b", "c", "d", "e"], Origin::Mention, true).await.unwrap();
        assert_eq!((places(&many.queued), places(&many.missed)), (vec![0, 2], vec![1, 3, 4]));
        assert_eq!(many.missed[0].1, VoiceError::Duplicate);
        assert!(many.missed[1..].iter().all(|(_, why)| matches!(why, VoiceError::QueueFull(_))));
        assert_eq!((host.joins.load(Ordering::SeqCst), host.after.load(Ordering::SeqCst)), (1, 1));
        assert_eq!(host.leaves.load(Ordering::SeqCst), 0);
    }

    /// 담기 직전에 다시 본다 — 권한·채널이 바뀌었으면 한 곡도 담지 않고, 빈손이면 들어간 채널에서 나온다.
    #[tokio::test]
    async fn many_songs_are_checked_again() {
        let away = FakeHost::new(None, Some(CHANNEL));
        assert_eq!(put(&away, &["a"], Origin::Mention, true).await.unwrap_err(), VoiceError::NotInVoice);
        let elsewhere = FakeHost::new(Some(CHANNEL), Some(CHANNEL + 1));
        assert_eq!(put(&elsewhere, &["a"], Origin::Mention, true).await.unwrap_err(), VoiceError::OtherChannel);
        let revoked = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        revoked.revoked.store(true, Ordering::SeqCst);
        assert_eq!(put(&revoked, &["a"], Origin::Mention, true).await.unwrap_err(), VoiceError::NotAllowed);
        // 직접 듣기를 끄면 말로 부탁한 목록은 버튼으로 골라도 담지 않는다. 멘션은 그대로다.
        let off = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        off.enabled.store(false, Ordering::SeqCst);
        assert_eq!(put(&off, &["a"], Origin::Direct, true).await.unwrap_err(), VoiceError::Disabled);
        assert_eq!(off.commits.load(Ordering::SeqCst), 0);
        assert_eq!(put(&off, &["a"], Origin::Mention, true).await.unwrap().queued.len(), 1);
        // 직접 들은 말로는, 또 고르는 사이 봇이 나갔으면 다시 데려오지 않는다.
        let gone = FakeHost::new(Some(CHANNEL), None);
        assert_eq!(put(&gone, &["a"], Origin::Direct, false).await.unwrap_err(), VoiceError::Cancelled);
        assert_eq!(gone.joins.load(Ordering::SeqCst), 0);
        for host in [&away, &elsewhere, &revoked, &gone] {
            assert_eq!(host.commits.load(Ordering::SeqCst), 0);
        }
        let left = FakeHost::new(Some(CHANNEL), None);
        *left.during_join.lock().unwrap() = DuringSearch::RequesterLeaves;
        assert_eq!(put(&left, &["a"], Origin::Mention, true).await.unwrap_err(), VoiceError::Cancelled);
        let mut full = FakeHost::new(Some(CHANNEL), None);
        full.room = 0;
        assert!(put(&full, &["a", "b"], Origin::Mention, true).await.unwrap().queued.is_empty());
        for host in [&left, &full] {
            assert_eq!((host.joins.load(Ordering::SeqCst), host.leaves.load(Ordering::SeqCst)), (1, 1));
            assert_eq!(host.after.load(Ordering::SeqCst), 0);
        }
    }

    /// 곡 이름이어서 한 곡 찾기로 넘길 때는 같은 말이 「방금 받은 요청」에 걸리지 않는다.
    #[test]
    fn a_title_goes_back_to_the_single_song_path() {
        let policy = VoicePolicy::default();
        let now = Instant::now();
        let begin = || policy.begin(GUILD, USER, Origin::Mention, "별 다섯 개", now);
        let claim = begin().unwrap();
        assert_eq!(begin().unwrap_err(), VoiceError::RecentDuplicate);
        policy.take_back(GUILD, USER, claim);
        assert!(begin().is_ok());
        // 속도 제한에 걸리면 자리도 남지 않는다.
        assert!(matches!(
            policy.begin(GUILD, USER, Origin::Mention, "다른 말", now),
            Err(VoiceError::RateLimited { .. })
        ));
        assert!(policy.claim_recent(GUILD, USER, Origin::Mention, "다른 말", now).is_ok());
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
    fn transcript_and_title_alt_are_optional_and_capped() {
        let request = parse_request(
            br#"{"guild_id":"1","user_id":"2","voice_channel_id":"3","query":"q","request_id":"x","ts":1}"#,
        )
        .unwrap();
        assert_eq!(request.transcript, None);
        assert_eq!(request.title_alt, None);
        assert!(!request.can_ask && !request.exact);
        let long = "가".repeat(700);
        let body = json!({
            "guild_id": "1", "user_id": "2", "voice_channel_id": "3", "query": "보쿠노코토",
            "request_id": "x", "ts": 1,
            "transcript": format!("헤이 음악볶 {long}"), "title_alt": " 僕のこと ",
            "can_ask": true, "exact": false,
        })
        .to_string();
        let request = parse_request(body.as_bytes()).unwrap();
        assert_eq!(
            request.transcript.as_deref().map(|t| t.chars().count()),
            Some(MAX_TRANSCRIPT_CHARS)
        );
        assert_eq!(request.title_alt.as_deref(), Some("僕のこと"));
        assert!(request.can_ask);
        // 빈 문자열은 없는 것으로.
        let request = parse_request(
            br#"{"guild_id":"1","user_id":"2","voice_channel_id":"3","query":"q","request_id":"x","ts":1,"transcript":"  "}"#,
        )
        .unwrap();
        assert_eq!(request.transcript, None);
    }

    fn body_with(request_id: &str, query: &str, extra: Value) -> Vec<u8> {
        let mut body: Value = serde_json::from_slice(&make_body(request_id, NOW, query)).unwrap();
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        body.to_string().into_bytes()
    }

    async fn send(
        gate: &VoiceGate,
        host: &FakeHost,
        body: &[u8],
        now: Instant,
    ) -> Result<Queued, VoiceError> {
        let signature = sign(KEY, &NOW.to_string(), body);
        call(gate, host, body, NOW, Some(signature), NOW, now).await
    }

    #[tokio::test]
    async fn low_confidence_asks_only_when_the_assistant_can_ask() {
        // 되물을 수 있으면 「○○ 맞아?」 — 곡은 안 담고 봇도 안 들어온다.
        let gate = gate("confirm", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = body_with("r1", "애매한 곡", json!({ "can_ask": true }));
        let error = send(&gate, &host, &body, Instant::now()).await.unwrap_err();
        assert_eq!(error.code(), "confirm");
        assert_eq!(error.status(), StatusCode::OK);
        assert_eq!(error.message(), "「곡 abc」 맞아?");
        let VoiceError::Confirm {
            suggested_query, ..
        } = &error
        else {
            unreachable!()
        };
        assert_eq!(suggested_query, "https://www.youtube.com/watch?v=abc");
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
        assert_eq!(host.joins.load(Ordering::SeqCst), 0);
        // 못 물으면(예전 음성 비서) 가장 그럴듯한 곡을 그대로 담는다.
        let gate = gate_named_ok("confirm-old");
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = body_with("r1", "애매한 곡", json!({}));
        assert!(send(&gate, &host, &body, Instant::now()).await.is_ok());
    }

    #[tokio::test]
    async fn answer_to_a_question_skips_the_rate_limit_once() {
        let gate = gate("answer", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let start = Instant::now();
        let body = body_with("r1", "애매한 곡", json!({ "can_ask": true }));
        assert_eq!(
            send(&gate, &host, &body, start).await.unwrap_err().code(),
            "confirm"
        );
        // 「응」 — 3초 뒤 제안 주소로 확정 요청. 10초 제한에 걸리지 않는다.
        let body = body_with(
            "r2",
            "https://www.youtube.com/watch?v=abc",
            json!({ "can_ask": true, "exact": true }),
        );
        assert!(
            send(&gate, &host, &body, start + Duration::from_secs(3))
                .await
                .is_ok()
        );
        // 그다음 새 요청은 다시 제한된다.
        let body = body_with("r3", "밤편지", json!({}));
        assert_eq!(
            send(&gate, &host, &body, start + Duration::from_secs(5))
                .await
                .unwrap_err()
                .code(),
            "rate_limited"
        );
    }

    #[tokio::test]
    async fn unclear_and_long_only_answers() {
        for (query, can_ask, code) in [
            ("이거", true, "clarify"),
            ("이거", false, "not_found"),
            ("긴 모음", true, "confirm"),
            ("긴 모음", false, "not_found"),
        ] {
            let gate = gate(&format!("unclear-{code}-{can_ask}"), &allow_me());
            let host = FakeHost::new(Some(CHANNEL), None);
            let body = body_with("r1", query, json!({ "can_ask": can_ask }));
            let error = send(&gate, &host, &body, Instant::now()).await.unwrap_err();
            assert_eq!(error.code(), code, "{query} {can_ask}");
            if query == "긴 모음" && can_ask {
                assert_eq!(error.message(), crate::song_infer::LONG_ONLY_QUESTION);
            }
            if query == "이거" {
                assert_eq!(error.message(), "어떤 곡 말이야?");
            }
            assert_eq!(host.commits.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn recommendation_note_comes_back_with_the_queued_song() {
        let gate = gate("note", &allow_me());
        let host = FakeHost::new(Some(CHANNEL), None);
        let body = body_with("r1", "신나는 노래", json!({ "can_ask": true }));
        let queued = send(&gate, &host, &body, Instant::now()).await.unwrap();
        assert_eq!(queued.note.as_deref(), Some("신나는 노래로 골랐어"));
    }

    #[test]
    fn confirm_response_carries_title_and_suggested_query() {
        let response = VoiceError::Confirm {
            message: "「A」 맞아?".into(),
            title: "A".into(),
            suggested_query: "https://www.youtube.com/watch?v=a".into(),
        }
        .into_response();
        assert_eq!(response.status(), StatusCode::OK);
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
            transcript: None,
            title_alt: None,
            title_weak: None,
            deadline: None,
            can_ask: false,
            exact: false,
            direct: true,
            now: false,
            typed: false,
            bare: false,
        };
        let legacy = legacy_users_in(&path, GUILD);
        assert!(
            handle_request(&policy, &host, &legacy, direct.clone(), Origin::Direct, now)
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
            handle_request(&policy, &host, &[USER + 1], other.clone(), Origin::Direct, now)
                .await
                .is_err()
        );
        assert!(
            policy
                .claim_recent(GUILD, USER + 1, Origin::Direct, "없는 곡", now)
                .is_ok()
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Astra 차단 4: 직접 듣기(되묻기 못 함)에서 Claude 가 「맞는 후보 없음」이라 하면 1위를 담지 않고 못 찾음.
    #[tokio::test]
    async fn direct_no_match_enqueues_nothing() {
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let result = handle_request(
            &VoicePolicy::default(),
            &host,
            &[USER],
            direct_request("맞는 후보 없음", "nm1"),
            Origin::Direct,
            Instant::now(),
        )
        .await;
        assert_eq!(
            result,
            Err(VoiceError::NotFound(crate::song_infer::NO_MATCH.into()))
        );
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
    }

    /// 추론에 줄 흐름에는 담은 곡과 못 찾은 말만 남는다 — 권한 거절 같은 것은 곡 이야기가 아니다.
    #[tokio::test]
    async fn only_found_and_missed_songs_are_noted() {
        let start = Instant::now();
        let mut noted = Vec::new();
        for (query, revoked) in [("밤편지", false), ("없는 곡", false), ("밤편지", true)] {
            let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
            host.revoked.store(revoked, Ordering::SeqCst);
            let request = direct_request(query, "nt");
            let _ = handle_request(&VoicePolicy::default(), &host, &[USER], request, Origin::Direct, start).await;
            noted.push(host.noted.into_inner().unwrap());
        }
        assert_eq!(noted[0].len(), 1);
        assert!(noted[0][0].0 == USER && noted[0][0].1 == "밤편지" && noted[0][0].2.is_some(), "{noted:?}");
        assert_eq!(noted[1], [(USER, "없는 곡".to_string(), None)]);
        assert!(noted[2].is_empty(), "{noted:?}");
    }

    /// 「바로 틀어줘」 — 찾은 곡만 지금 곡을 밀어낸다. 못 찾거나 막히면 아무것도 바꾸지 않는다.
    #[tokio::test]
    async fn play_now_cuts_in_only_with_a_found_song() {
        let send = async |policy: &VoicePolicy, host: &FakeHost, query: &str, now: bool, at: Instant| {
            let request = PlayRequest { now, ..direct_request(query, "pn") };
            handle_request(policy, host, &[USER], request, Origin::Direct, at).await
        };
        let start = Instant::now();
        let policy = VoicePolicy::default();
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        assert!(!send(&policy, &host, "밤편지", false, start).await.unwrap().now);
        // 방금 담은 곡을 「바로」 틀어 달라는 말은 중복이 아니다
        let later = start + Duration::from_secs(11);
        assert!(send(&policy, &host, "밤편지", true, later).await.unwrap().now);

        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let missed = send(&VoicePolicy::default(), &host, "없는 곡", true, start).await;
        assert!(matches!(missed, Err(VoiceError::NotFound(_))));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);

        let mut host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        host.no_cut = Some("투표".into());
        let denied = send(&VoicePolicy::default(), &host, "밤편지", true, start).await;
        assert_eq!(denied, Err(VoiceError::Forbidden("투표".into())));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
        assert!(send(&VoicePolicy::default(), &host, "밤편지", false, start).await.is_ok(), "그냥 담기는 된다");
    }

    #[test]
    fn body_cannot_ask_for_play_now() {
        let body = body_with("r", "밤편지", json!({ "now": true }));
        assert!(!parse_request(&body).unwrap().now);
    }

    #[test]
    fn play_now_lifts_a_waiting_song() {
        let settings = crate::remote::RemoteGuildSettings { max_queue_per_user: 1, ..Default::default() };
        let item = |id: &str| QueueItem::new_user(track(id, None), "me".into(), Some(USER));
        let player = GuildPlayerState {
            current_item: Some(item("now")),
            upcoming: vec![item("wait")],
            ..Default::default()
        };
        let ask = |id: &str, now: bool| admission(&track(id, None), &player, USER, &settings, now);
        assert_eq!(ask("wait", true), Ok(()));
        assert_eq!(ask("wait", false), Err(VoiceError::Duplicate));
        assert_eq!(ask("now", true), Err(VoiceError::Duplicate), "지금 나오는 곡");
        assert_eq!(ask("new", true).unwrap_err().code(), "queue_full", "한도는 담기와 같다");
    }

    /// 음성 조작은 디스코드 명령 그룹과 리모컨 권한 규칙을 우회하지 못한다.
    #[test]
    fn controls_follow_command_groups_and_rules() {
        use super::super::remote::MemberContext;
        use crate::remote::PermissionRule;
        let member = |is_admin: bool| MemberContext {
            is_admin,
            same_voice_channel: true,
            bot_in_voice: true,
            role_ids: vec![],
        };
        let mut settings = crate::remote::RemoteGuildSettings::default();
        let playback = |s: &crate::remote::RemoteGuildSettings| Some(("playback", s.playback_rule));
        assert!(control_rule(&settings, &member(false), "pause", playback(&settings)).is_ok());
        for (group, commands) in [
            ("playback", vec!["pause", "resume", "skip", "volume"]),
            ("enqueue", vec!["playnow"]),
            ("info", vec!["nowplaying", "queue"]),
            ("voice", vec!["voice"]),
        ] {
            settings.disabled_command_groups = vec![group.into()];
            for command in commands {
                // 디스코드와 같이 관리자도 막힌다
                assert!(control_rule(&settings, &member(true), command, None).is_err(), "{command}");
            }
        }
        settings.disabled_command_groups.clear();
        for (rule, normal, admin) in [
            (PermissionRule::SameVoiceChannel, true, true),
            (PermissionRule::ConfiguredRole, false, true),
            (PermissionRule::Administrator, false, true),
            (PermissionRule::Disabled, false, false),
        ] {
            let check = |who| control_rule(&settings, &member(who), "skip", Some(("skip", rule))).is_ok();
            assert_eq!((check(false), check(true)), (normal, admin), "{rule:?}");
        }
    }

    fn direct_request(query: &str, id: &str) -> PlayRequest {
        PlayRequest {
            guild_id: GUILD,
            user_id: USER,
            voice_channel_id: CHANNEL,
            query: query.into(),
            request_id: id.into(),
            ts: NOW,
            transcript: None,
            title_alt: None,
            title_weak: None,
            deadline: None,
            can_ask: false,
            exact: false,
            direct: true,
            now: false,
            typed: false,
            bare: false,
        }
    }

    /// 합류(최대 15+5초)하는 사이 끄기·철회·요청자 퇴장·봇 퇴장 → 담기 직전 최종 확인에서 걸러지고,
    /// 방금 들어온 봇은 나간다.
    #[tokio::test]
    async fn changes_while_joining_cancel_right_before_enqueue() {
        for during in [
            DuringSearch::Disable,
            DuringSearch::Revoke,
            DuringSearch::RequesterLeaves,
            DuringSearch::BotLeaves,
        ] {
            let policy = VoicePolicy::default();
            let host = FakeHost::new(Some(CHANNEL), None);
            *host.during_join.lock().unwrap() = during;
            let request = PlayRequest {
                direct: false,
        now: false,
                typed: false,
                bare: false,
                ..direct_request("아이유 밤편지", "j1")
            };
            let result =
                handle_request(&policy, &host, &[USER], request, Origin::Relay, Instant::now())
                    .await;
            assert_eq!(result, Err(VoiceError::Cancelled), "{during:?}");
            assert_eq!(host.joins.load(Ordering::SeqCst), 1, "{during:?}");
            assert_eq!(host.commits.load(Ordering::SeqCst), 0, "{during:?}");
            assert_eq!(host.leaves.load(Ordering::SeqCst), 1, "{during:?}: 들어온 봇은 나간다");
        }
    }

    /// 예전 허용 파일에서 그 사람이 빠졌으면(요청 시작 때 읽은 목록은 허용) 담지 않는다.
    #[tokio::test]
    async fn stale_legacy_file_is_reread_before_enqueue() {
        let policy = VoicePolicy::default();
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        *host.fresh.lock().unwrap() = Some(Vec::new());
        let result = handle_request(
            &policy,
            &host,
            &[USER],
            direct_request("아이유 밤편지", "f1"),
            Origin::Direct,
            Instant::now(),
        )
        .await;
        assert_eq!(result, Err(VoiceError::Cancelled));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
    }

    /// 멘션: 봇이 없으면 요청자 채널로 들어가 담고, 다른 채널에 있으면 옮기지 않고, 권한 없는 사람은 막는다.
    #[tokio::test]
    async fn mention_follows_the_same_gates() {
        let typed = || PlayRequest { typed: true, ..direct_request("아이유 밤편지", "m1") };
        let run = async |host: &FakeHost, legacy: &[u64]| {
            handle_request(&VoicePolicy::default(), host, legacy, typed(), Origin::Mention, Instant::now()).await
        };
        let host = FakeHost::new(Some(CHANNEL), None);
        assert!(run(&host, &[USER]).await.unwrap().joined);
        assert_eq!(run(&FakeHost::new(Some(CHANNEL), Some(CHANNEL + 1)), &[USER]).await, Err(VoiceError::OtherChannel));
        assert_eq!(run(&FakeHost::new(None, None), &[USER]).await, Err(VoiceError::NotInVoice));
        assert_eq!(run(&FakeHost::new(Some(CHANNEL), None), &[]).await, Err(VoiceError::NotAllowed));
    }

    /// 말로 부르고 곧이어 글로 다른 곡을 부탁하면 둘 다 받는다. 같은 곡이면 한 번만.
    #[test]
    fn a_mention_is_not_a_second_transcription() {
        let policy = VoicePolicy::default();
        let now = Instant::now();
        policy.claim_recent(GUILD, USER, Origin::Direct, "밤편지", now).unwrap();
        assert!(policy.claim_recent(GUILD, USER, Origin::Mention, "밤편지", now).is_err());
        assert!(policy.claim_recent(GUILD, USER, Origin::Mention, "멜트", now).is_ok());
    }

    /// 직접 듣기 세대가 검색 중에 바뀌면(콘솔 저장·채널 이동) 담기 직전에 걸러진다.
    #[tokio::test]
    async fn direct_generation_change_during_search_cancels() {
        let policy = VoicePolicy::default();
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let checks = AtomicUsize::new(0);
        // 처음 확인은 통과, 그 뒤(검색 뒤)는 세대가 바뀌었다.
        let live = || checks.fetch_add(1, Ordering::SeqCst) == 0;
        let result = handle_request_live(
            &policy,
            &host,
            &[USER],
            direct_request("아이유 밤편지", "g1"),
            Origin::Direct,
            Instant::now(),
            &live,
        )
        .await;
        assert_eq!(result, Err(VoiceError::Cancelled));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
    }

    /// 비서가 「맞아?」로 되묻는 동안, 같은 발화를 늦게 받아쓴 직접 듣기 요청이 먼저 담기면 안 된다
    /// (되묻기 때 자리를 돌려주고 속도 예외까지 겹쳐 생기던 일). 비서 쪽 대답은 그대로 받는다.
    #[tokio::test]
    async fn late_direct_request_cannot_beat_the_confirmation() {
        let policy = VoicePolicy::default();
        let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
        let now = Instant::now();
        let relay = PlayRequest {
            direct: false,
        now: false,
            typed: false,
            bare: false,
            can_ask: true,
            ..direct_request("애매한 곡", "a1")
        };
        let asked =
            handle_request(&policy, &host, &[USER], relay.clone(), Origin::Relay, now).await;
        assert!(matches!(asked, Err(VoiceError::Confirm { .. })), "{asked:?}");
        let late = handle_request(
            &policy,
            &host,
            &[USER],
            direct_request("애매한곡", "a2"),
            Origin::Direct,
            now + Duration::from_secs(2),
        )
        .await;
        assert_eq!(late, Err(VoiceError::RecentDuplicate));
        assert_eq!(host.commits.load(Ordering::SeqCst), 0);
        // 사용자의 「응」 — 비서가 주소로 다시 보낸다(속도 제한 예외, 같은 길).
        let answer = PlayRequest {
            query: "https://www.youtube.com/watch?v=abc".into(),
            request_id: "a3".into(),
            exact: true,
            ..relay
        };
        assert!(
            handle_request(&policy, &host, &[USER], answer, Origin::Relay, now + Duration::from_secs(5))
                .await
                .is_ok()
        );
        assert_eq!(host.commits.load(Ordering::SeqCst), 1);
    }

    /// 속도 제한 예외는 되물은 길에만.
    #[test]
    fn answer_exception_is_only_for_the_asking_path() {
        let policy = VoicePolicy::default();
        let now = Instant::now();
        assert!(policy.take_rate(GUILD, USER, Origin::Relay, now).is_ok());
        policy.note_asked(GUILD, USER, Origin::Relay, now);
        assert!(matches!(
            policy.take_rate(GUILD, USER, Origin::Direct, now + Duration::from_secs(1)),
            Err(VoiceError::RateLimited { .. })
        ));
        assert!(policy.take_rate(GUILD, USER, Origin::Relay, now + Duration::from_secs(2)).is_ok());
    }

    /// 두 길이 같은 발화를 **다르게** 받아써도(재인식 곡명) 한 번만 — 요청자·시각으로 합친다.
    /// 같은 길의 다른 곡은 합치지 않는다(속도 제한만 본다).
    #[test]
    fn cross_path_requests_merge_by_requester_and_time() {
        let policy = VoicePolicy::default();
        let now = Instant::now();
        assert!(policy.claim_recent(GUILD, USER, Origin::Direct, "복구노코토", now).is_ok());
        assert_eq!(
            policy.claim_recent(
                GUILD,
                USER,
                Origin::Relay,
                "僕のこと",
                now + Duration::from_secs(6)
            ),
            Err(VoiceError::RecentDuplicate),
            "다른 길·다른 받아쓰기라도 같은 사람이 20초 안이면 같은 발화"
        );
        assert!(
            policy
                .claim_recent(GUILD, USER, Origin::Direct, "밤편지", now + Duration::from_secs(11))
                .is_ok(),
            "같은 길의 다른 곡은 받는다"
        );
        assert_eq!(
            policy.claim_recent(GUILD, USER, Origin::Direct, "밤 편지!", now + Duration::from_secs(12)),
            Err(VoiceError::RecentDuplicate),
            "같은 길·같은 곡은 다시 보낸 것"
        );
        assert!(
            policy
                .claim_recent(GUILD, USER + 1, Origin::Relay, "밤편지", now + Duration::from_secs(12))
                .is_ok(),
            "다른 사람은 합치지 않는다"
        );
        assert!(
            policy
                .claim_recent(GUILD, USER, Origin::Relay, "아무거나", now + Duration::from_secs(40))
                .is_ok(),
            "20초가 지나면 새 요청"
        );
    }

    /// 느린 검색 사이 끄기·권한 철회·요청자 퇴장·봇 퇴장 → 담지 않고, 봇을 다시 데려오지 않는다.
    #[tokio::test]
    async fn changes_during_search_cancel_the_request() {
        for (origin, change) in [
            (Origin::Relay, DuringSearch::Disable),
            (Origin::Direct, DuringSearch::Disable),
            (Origin::Relay, DuringSearch::Revoke),
            (Origin::Direct, DuringSearch::Revoke),
            (Origin::Relay, DuringSearch::RequesterLeaves),
            (Origin::Direct, DuringSearch::RequesterLeaves),
            (Origin::Relay, DuringSearch::BotLeaves),
            (Origin::Direct, DuringSearch::BotLeaves),
        ] {
            let policy = VoicePolicy::default();
            let host = FakeHost::new(Some(CHANNEL), Some(CHANNEL));
            *host.during_search.lock().unwrap() = change;
            let request = PlayRequest {
                guild_id: GUILD,
                user_id: USER,
                voice_channel_id: CHANNEL,
                query: "밤편지".into(),
                request_id: "r".into(),
                ts: NOW,
                transcript: None,
                title_alt: None,
                title_weak: None,
                deadline: None,
                can_ask: false,
                exact: false,
                direct: origin == Origin::Direct,
                typed: false,
                bare: false,
                now: false,
            };
            let result =
                handle_request(&policy, &host, &[USER], request, origin, Instant::now()).await;
            assert_eq!(result, Err(VoiceError::Cancelled), "{origin:?} {change:?}");
            assert_eq!(host.commits.load(Ordering::SeqCst), 0, "{origin:?} {change:?}");
            assert_eq!(host.joins.load(Ordering::SeqCst), 0, "{origin:?} {change:?}: 다시 합류 금지");
        }
    }

    /// 직접 듣기는 봇이 채널에 없으면 처음부터 받지 않는다(합류하지 않는다). 비서 경유는 예전처럼 합류.
    #[tokio::test]
    async fn direct_requests_never_join() {
        let request = PlayRequest {
            guild_id: GUILD,
            user_id: USER,
            voice_channel_id: CHANNEL,
            query: "밤편지".into(),
            request_id: "r".into(),
            ts: NOW,
            transcript: None,
            title_alt: None,
            title_weak: None,
            deadline: None,
            can_ask: false,
            exact: false,
            direct: false,
        now: false,
            typed: false,
            bare: false,
        };
        let host = FakeHost::new(Some(CHANNEL), None);
        let direct = handle_request(
            &VoicePolicy::default(),
            &host,
            &[USER],
            request.clone(),
            Origin::Direct,
            Instant::now(),
        )
        .await;
        assert_eq!(direct, Err(VoiceError::Cancelled));
        assert_eq!(host.joins.load(Ordering::SeqCst), 0);
        let relay = handle_request(
            &VoicePolicy::default(),
            &host,
            &[USER],
            request,
            Origin::Relay,
            Instant::now(),
        )
        .await;
        assert!(relay.is_ok_and(|queued| queued.joined));
        assert_eq!(VoiceError::Cancelled.code(), "cancelled");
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
            fn resolve<'a>(
                &'a self,
                q: &'a PlayRequest,
            ) -> BoxFuture<'a, Result<crate::song_infer::Resolved, VoiceError>> {
                self.0.resolve(q)
            }
            fn precheck<'a>(
                &'a self,
                g: u64,
                u: u64,
                t: &'a TrackRef,
                now: bool,
            ) -> BoxFuture<'a, Result<(), VoiceError>> {
                self.0.precheck(g, u, t, now)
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
                now: bool,
            ) -> BoxFuture<'_, Result<Queued, VoiceError>> {
                self.0.enqueue(g, u, t, now)
            }
            fn after_enqueue(&self, g: u64, u: u64, q: &Queued) {
                self.0.after_enqueue(g, u, q)
            }
            fn after_many(&self, g: u64) {
                self.0.after_many(g)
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
        assert_eq!(parsed.listening, None, "예전 비서는 listening 을 안 보낸다");
        let with_listening = serde_json::to_vec(&json!({
            "bot_user_id": "777", "guild_ids": ["100"], "request_id": "cfg-9", "ts": NOW,
            "listening": [{ "guild_id": "100", "channel_id": "55" }],
        }))
        .unwrap();
        assert_eq!(
            parse_config_request(&with_listening).unwrap().listening,
            Some(vec![(100, 55)])
        );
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
