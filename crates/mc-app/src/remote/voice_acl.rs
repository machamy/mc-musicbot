//! 음성으로 곡 담기 권한 — 「헤이 음악봇 ○○ 틀어줘」를 누가 할 수 있나.
//!
//! 기존 권한 10종(`search` 등)은 규칙 하나 + 지정 역할 묶음이다. 음성 요청은 친구 몇 명만
//! 콕 집어 여는 일이 많아서 **사용자 단위**가 필요하고, 그래서 작은 ACL 하나를 그 위에 얹는다.
//! 음성 요청은 이 판정과 기존 `search` 규칙·승인·정지를 **둘 다** 통과해야 한다.
//!
//! 판정 순서(먼저 걸리는 쪽이 이긴다):
//!
//! 1. 사용자 규칙 — 이 사람을 콕 집은 규칙.
//! 2. 역할 규칙 — 이 사람이 가진 역할 중 하나라도 걸린 규칙.
//! 3. 서버 기본값 — 허용 / 거부 / 「전역 기본값 따름」.
//! 4. 전역 기본값 — 봇 주인이 모든 서버에 거는 값. 처음엔 **허용 안 함**.
//!
//! 같은 단계 안에서 허용과 거부가 같이 걸리면 **거부가 이긴다.**
//! 관리자 우회는 없다 — 음성 요청은 친구 단위로 여는 기능이라 「관리자라 통과」가
//! 화면에 안 보이는 예외가 되면 안 된다. 관리자도 규칙대로 넣는다.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// 규칙 수 상한. 단톡 친구 전원을 넣어도 한참 남는다.
pub const MAX_RULES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VoiceDefault {
    /// 봇 주인의 전역 기본값을 따른다.
    #[default]
    Inherit,
    Allow,
    Deny,
}

impl VoiceDefault {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "inherit" => Some(Self::Inherit),
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VoiceTarget {
    Role,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRule {
    pub target: VoiceTarget,
    pub id: u64,
    pub allow: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceRequestAcl {
    pub default: VoiceDefault,
    pub rules: Vec<VoiceRule>,
}

/// 판정한 사람.
#[derive(Debug, Clone, Copy)]
pub struct VoiceSubject<'a> {
    pub user_id: u64,
    pub role_ids: &'a [u64],
    /// 역할을 실제로 확인했는가. 모르면 역할 규칙으로 막힐 사람이 기본값으로 새지 않게 막는다.
    pub roles_known: bool,
}

/// 어느 단계에서 결정됐나 — 화면의 「왜」와 거부 문구에 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceSource {
    UserRule,
    RoleRule,
    ServerDefault,
    GlobalDefault,
    /// 화면에서 저장한 적 없는 서버 — 예전 `voice-api-allow.json` 목록.
    LegacyFile,
    /// 역할 규칙이 있는데 역할을 확인하지 못했다.
    RolesUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceVerdict {
    pub allowed: bool,
    pub source: VoiceSource,
}

impl VoiceVerdict {
    fn new(allowed: bool, source: VoiceSource) -> Self {
        Self { allowed, source }
    }
}

/// 한 단계의 결과 — 거부가 하나라도 있으면 거부, 아니면 허용이 있으면 허용, 없으면 다음 단계.
fn stage<'a>(mut rules: impl Iterator<Item = &'a VoiceRule>) -> Option<bool> {
    let mut allowed = None;
    for rule in rules.by_ref() {
        if !rule.allow {
            return Some(false);
        }
        allowed = Some(true);
    }
    allowed
}

/// 판정. `acl` 이 `None` 이면(화면에서 저장한 적 없음) `legacy_users` 를 사용자 허용으로 읽는다.
pub fn decide(
    acl: Option<&VoiceRequestAcl>,
    legacy_users: &[u64],
    global_default: bool,
    subject: VoiceSubject<'_>,
) -> VoiceVerdict {
    let Some(acl) = acl else {
        if legacy_users.contains(&subject.user_id) {
            return VoiceVerdict::new(true, VoiceSource::LegacyFile);
        }
        return VoiceVerdict::new(global_default, VoiceSource::GlobalDefault);
    };
    let users = acl
        .rules
        .iter()
        .filter(|rule| rule.target == VoiceTarget::User && rule.id == subject.user_id);
    if let Some(allowed) = stage(users) {
        return VoiceVerdict::new(allowed, VoiceSource::UserRule);
    }
    let roles = acl
        .rules
        .iter()
        .filter(|rule| rule.target == VoiceTarget::Role && subject.role_ids.contains(&rule.id));
    if let Some(allowed) = stage(roles) {
        return VoiceVerdict::new(allowed, VoiceSource::RoleRule);
    }
    let fallback = match acl.default {
        VoiceDefault::Allow => VoiceVerdict::new(true, VoiceSource::ServerDefault),
        VoiceDefault::Deny => VoiceVerdict::new(false, VoiceSource::ServerDefault),
        VoiceDefault::Inherit => VoiceVerdict::new(global_default, VoiceSource::GlobalDefault),
    };
    // 역할을 몰라서 역할 거부 규칙을 못 봤을 수 있다. 그 상태로 기본값 허용을 주면 안 된다.
    let has_role_rules = acl.rules.iter().any(|rule| rule.target == VoiceTarget::Role);
    if fallback.allowed && has_role_rules && !subject.roles_known {
        return VoiceVerdict::new(false, VoiceSource::RolesUnknown);
    }
    fallback
}

/// 저장본이 없을 때 화면에 미리 채워 보여 줄 값 — 예전 파일 사용자들을 「사용자 허용」으로.
/// 이대로 저장하면 이관이 끝나고, 판정 결과는 저장 전과 같다.
pub fn from_legacy(users: &[u64]) -> VoiceRequestAcl {
    let mut acl = VoiceRequestAcl::default();
    for user in users {
        if !acl.rules.iter().any(|rule| rule.id == *user) {
            acl.rules.push(VoiceRule {
                target: VoiceTarget::User,
                id: *user,
                allow: true,
            });
        }
    }
    acl
}

/// API 모양. ID 는 문자열이다(JS 숫자 정밀도).
pub fn to_json(acl: &VoiceRequestAcl) -> Value {
    json!({
        "default": acl.default.as_str(),
        "rules": acl.rules.iter().map(|rule| json!({
            "target": match rule.target { VoiceTarget::Role => "role", VoiceTarget::User => "user" },
            "id": rule.id.to_string(),
            "allow": rule.allow,
        })).collect::<Vec<_>>(),
    })
}

/// 화면이 보낸 값을 읽는다. 같은 대상이 두 번 오면 **뒤의 것**이 남는다(목록에서 마지막에 고친 것).
pub fn parse(value: &Value) -> Result<VoiceRequestAcl, String> {
    let object = value
        .as_object()
        .ok_or("음성 곡 담기 설정은 객체여야 해요.")?;
    let default = match object.get("default") {
        None | Some(Value::Null) => VoiceDefault::Inherit,
        Some(value) => value
            .as_str()
            .and_then(VoiceDefault::parse)
            .ok_or("음성 곡 담기 기본값을 알 수 없어요.")?,
    };
    let items = match object.get("rules") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => return Err("음성 곡 담기 규칙은 배열이어야 해요.".into()),
    };
    if items.len() > MAX_RULES {
        return Err(format!("음성 곡 담기 규칙은 {MAX_RULES}개까지예요."));
    }
    let mut rules: Vec<VoiceRule> = Vec::with_capacity(items.len());
    for item in items {
        let target = match item.get("target").and_then(Value::as_str) {
            Some("role") => VoiceTarget::Role,
            Some("user") => VoiceTarget::User,
            _ => return Err("규칙 대상은 역할(role)이나 사용자(user)여야 해요.".into()),
        };
        let id = match item.get("id") {
            Some(Value::String(text)) => text.trim().parse::<u64>().ok(),
            Some(Value::Number(number)) => number.as_u64(),
            _ => None,
        }
        .filter(|id| *id > 0)
        .ok_or("규칙의 ID가 올바르지 않아요.")?;
        let allow = item
            .get("allow")
            .and_then(Value::as_bool)
            .ok_or("규칙의 허용/거부 값이 없어요.")?;
        rules.retain(|rule| !(rule.target == target && rule.id == id));
        rules.push(VoiceRule { target, id, allow });
    }
    Ok(VoiceRequestAcl { default, rules })
}

// ───────────────────────── 「헤이 음악봇」 켜기·호출어 ─────────────────────────

/// 서버별 「헤이 음악봇」 설정 — **이 서버의 음성 곡 담기 설정은 여기 한 곳이다.**
///
/// 음성 비서(클짱·아짱)도 내부 API(`/internal/voice/config`)로 이 값을 읽어 간다. 그래서 켜기·끄기,
/// 호출어를 음성 비서 쪽에서 따로 정하지 않는다. 누가 쓸 수 있는지는 위의 [`VoiceRequestAcl`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceListenSettings {
    /// 이 서버에서 「헤이 음악봇 ○○ 틀어줘」를 받는가. **기본은 꺼짐.**
    pub enabled: bool,
    /// 음악봇이 채널에 있을 때 **직접** 듣는가. 끄면 음성 비서 경유만 받는다.
    /// 같은 채널에 음성 비서가 있으면 켜져 있어도 음악봇은 양보한다(받아쓰기를 두 번 하지 않게).
    pub direct: bool,
    /// 호출어(「헤이」 뒤에 오는 이름). 비우면 기본 「음악봇」.
    pub wake_words: Vec<String>,
    /// 받아쓰기 디버그 기록 — **기본 꺼짐.** 켜면 직접 들은 말(받아쓴 글·판정)을 최근 50건·24시간만
    /// 봇 PC 에 남긴다(`voice_listen::debug_log`). 끄면 지운다. 음성 곡 요청 디버깅용(오너 승인 2026-12-17).
    pub debug_transcripts: bool,
}

impl Default for VoiceListenSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            direct: true,
            wake_words: Vec::new(),
            debug_transcripts: false,
        }
    }
}

/// 저장한 적 없는 서버가 **지금 실제로** 하는 일 — 음성 비서 경유는 예전처럼 받고, 음악봇 직접 듣기는 안 한다.
/// 콘솔은 이 값을 보여 준다(「꺼짐」으로 보이는데 비서 경유가 되는 일이 없게, 「끄기」가 저장할 변경이 되게).
pub fn legacy_listen() -> VoiceListenSettings {
    VoiceListenSettings {
        enabled: true,
        direct: false,
        wake_words: Vec::new(),
        debug_transcripts: false,
    }
}

/// 음성 비서 경유 요청을 받는가. **저장한 적 없는 서버(`None`)는 예전처럼 받는다** — 업그레이드만으로
/// 이미 쓰던 서버가 갑자기 막히지 않게. 한 번 저장하면 그 값을 따른다.
pub fn relay_enabled(listen: Option<&VoiceListenSettings>) -> bool {
    listen.is_none_or(|listen| listen.enabled)
}

/// 음악봇이 직접 들을 서버인가 — 봇 주인의 전역 허용도 함께 본다.
pub fn direct_enabled(listen: Option<&VoiceListenSettings>, global_allowed: bool) -> bool {
    global_allowed && listen.is_some_and(|listen| listen.enabled && listen.direct)
}

pub fn listen_to_json(listen: &VoiceListenSettings) -> Value {
    json!({
        "enabled": listen.enabled,
        "direct": listen.direct,
        "wakeWords": listen.wake_words,
        "debugTranscripts": listen.debug_transcripts,
    })
}

/// 음성 비서에게 주는 한 서버의 설정. `configured: false` 면 아직 이 화면에서 저장한 적이 없으니
/// 음성 비서는 예전 자기 설정(호출어)을 그대로 쓴다.
pub fn listen_config_json(listen: Option<&VoiceListenSettings>) -> Value {
    match listen {
        None => json!({ "configured": false, "enabled": true, "wakeWords": Value::Null }),
        Some(listen) => json!({
            "configured": true,
            "enabled": listen.enabled,
            "wakeWords": crate::web::voice_listen::intent::effective_wake(&listen.wake_words),
        }),
    }
}

/// 화면이 보낸 값 검증. 호출어는 음성 비서와 같은 규칙(`intent::check_wake`)으로 정리한다.
pub fn parse_listen(value: &Value) -> Result<VoiceListenSettings, String> {
    let object = value
        .as_object()
        .ok_or("「헤이 음악봇」 설정은 객체여야 해요.")?;
    let flag = |key: &str, fallback: bool| match object.get(key) {
        None | Some(Value::Null) => Ok(fallback),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{key} 는 참/거짓이어야 해요.")),
    };
    let words = match object.get("wakeWords") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > 20 {
                return Err("호출어가 너무 많아요.".into());
            }
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "호출어는 글자여야 해요.".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        Some(_) => return Err("호출어는 배열이어야 해요.".into()),
    };
    Ok(VoiceListenSettings {
        enabled: flag("enabled", false)?,
        direct: flag("direct", true)?,
        wake_words: crate::web::voice_listen::intent::check_wake(&words)?,
        debug_transcripts: flag("debugTranscripts", false)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 저장 전 서버: 화면에 보이는 값과 실제 동작이 같다(비서 경유 켜짐, 직접 듣기 꺼짐).
    #[test]
    fn unsaved_server_shows_what_it_does() {
        let shown = legacy_listen();
        assert_eq!(relay_enabled(None), relay_enabled(Some(&shown)));
        assert_eq!(direct_enabled(None, true), direct_enabled(Some(&shown), true));
        let off = VoiceListenSettings { enabled: false, ..legacy_listen() };
        assert!(!relay_enabled(Some(&off)), "끄기로 저장하면 비서 경유도 막힌다");
    }

    const ME: u64 = 10;
    const FRIEND_ROLE: u64 = 500;
    const MUTED_ROLE: u64 = 600;

    fn user(id: u64, allow: bool) -> VoiceRule {
        VoiceRule { target: VoiceTarget::User, id, allow }
    }
    fn role(id: u64, allow: bool) -> VoiceRule {
        VoiceRule { target: VoiceTarget::Role, id, allow }
    }
    fn acl(default: VoiceDefault, rules: Vec<VoiceRule>) -> VoiceRequestAcl {
        VoiceRequestAcl { default, rules }
    }
    fn who(roles: &[u64]) -> VoiceSubject<'_> {
        VoiceSubject { user_id: ME, role_ids: roles, roles_known: true }
    }

    #[test]
    fn nothing_configured_means_not_allowed() {
        let verdict = decide(None, &[], false, who(&[]));
        assert_eq!(verdict, VoiceVerdict::new(false, VoiceSource::GlobalDefault));
        let empty = VoiceRequestAcl::default();
        assert!(!decide(Some(&empty), &[], false, who(&[])).allowed);
    }

    #[test]
    fn global_default_applies_only_when_server_inherits() {
        let inherit = acl(VoiceDefault::Inherit, vec![]);
        assert_eq!(
            decide(Some(&inherit), &[], true, who(&[])),
            VoiceVerdict::new(true, VoiceSource::GlobalDefault)
        );
        let deny = acl(VoiceDefault::Deny, vec![]);
        assert_eq!(
            decide(Some(&deny), &[], true, who(&[])),
            VoiceVerdict::new(false, VoiceSource::ServerDefault)
        );
        let allow = acl(VoiceDefault::Allow, vec![]);
        assert_eq!(
            decide(Some(&allow), &[], false, who(&[])),
            VoiceVerdict::new(true, VoiceSource::ServerDefault)
        );
    }

    #[test]
    fn user_rule_beats_role_rule_beats_default() {
        // 역할로 막혀도 사용자로 열어 두면 열린다.
        let opened = acl(VoiceDefault::Deny, vec![role(MUTED_ROLE, false), user(ME, true)]);
        assert_eq!(
            decide(Some(&opened), &[], false, who(&[MUTED_ROLE])),
            VoiceVerdict::new(true, VoiceSource::UserRule)
        );
        // 역할로 열려도 사용자로 막으면 막힌다.
        let closed = acl(VoiceDefault::Allow, vec![role(FRIEND_ROLE, true), user(ME, false)]);
        assert_eq!(
            decide(Some(&closed), &[], true, who(&[FRIEND_ROLE])),
            VoiceVerdict::new(false, VoiceSource::UserRule)
        );
        // 역할 규칙이 서버 기본값보다 먼저다.
        let by_role = acl(VoiceDefault::Deny, vec![role(FRIEND_ROLE, true)]);
        assert_eq!(
            decide(Some(&by_role), &[], false, who(&[FRIEND_ROLE])),
            VoiceVerdict::new(true, VoiceSource::RoleRule)
        );
        assert!(!decide(Some(&by_role), &[], false, who(&[])).allowed);
    }

    #[test]
    fn deny_wins_within_the_same_stage() {
        let roles = acl(
            VoiceDefault::Allow,
            vec![role(FRIEND_ROLE, true), role(MUTED_ROLE, false)],
        );
        assert_eq!(
            decide(Some(&roles), &[], true, who(&[FRIEND_ROLE, MUTED_ROLE])),
            VoiceVerdict::new(false, VoiceSource::RoleRule)
        );
        // 순서를 바꿔도 같다.
        let reversed = acl(
            VoiceDefault::Allow,
            vec![role(MUTED_ROLE, false), role(FRIEND_ROLE, true)],
        );
        assert!(!decide(Some(&reversed), &[], true, who(&[FRIEND_ROLE, MUTED_ROLE])).allowed);
    }

    #[test]
    fn unknown_roles_never_fall_through_to_an_allowing_default() {
        let rules = acl(VoiceDefault::Allow, vec![role(MUTED_ROLE, false)]);
        let unknown = VoiceSubject { user_id: ME, role_ids: &[], roles_known: false };
        assert_eq!(
            decide(Some(&rules), &[], false, unknown),
            VoiceVerdict::new(false, VoiceSource::RolesUnknown)
        );
        // 사용자 규칙은 역할과 무관하게 먹는다.
        let mine = acl(VoiceDefault::Allow, vec![role(MUTED_ROLE, false), user(ME, true)]);
        assert!(decide(Some(&mine), &[], false, unknown).allowed);
        // 역할 규칙이 없으면 역할을 몰라도 기본값 그대로다.
        let plain = acl(VoiceDefault::Allow, vec![]);
        assert!(decide(Some(&plain), &[], false, unknown).allowed);
    }

    #[test]
    fn legacy_file_counts_only_until_the_server_saves() {
        assert_eq!(
            decide(None, &[ME], false, who(&[])),
            VoiceVerdict::new(true, VoiceSource::LegacyFile)
        );
        assert!(!decide(None, &[99], false, who(&[])).allowed);
        assert!(decide(None, &[99], true, who(&[])).allowed);
        // 저장된 규칙이 있으면 파일은 안 본다.
        let saved = acl(VoiceDefault::Inherit, vec![]);
        assert!(!decide(Some(&saved), &[ME], false, who(&[])).allowed);
        // 미리 채워 보여 준 값을 그대로 저장해도 결과는 같다.
        let migrated = from_legacy(&[ME, ME, 99]);
        assert_eq!(migrated.rules.len(), 2);
        assert_eq!(
            decide(Some(&migrated), &[], false, who(&[])),
            VoiceVerdict::new(true, VoiceSource::UserRule)
        );
    }

    #[test]
    fn parse_round_trips_and_rejects_garbage() {
        let original = acl(VoiceDefault::Deny, vec![user(u64::MAX, true), role(FRIEND_ROLE, false)]);
        assert_eq!(parse(&to_json(&original)).unwrap(), original);
        let duplicate = serde_json::json!({
            "default": "allow",
            "rules": [
                { "target": "user", "id": "10", "allow": true },
                { "target": "user", "id": 10, "allow": false },
            ],
        });
        let parsed = parse(&duplicate).unwrap();
        assert_eq!(parsed.rules, vec![user(ME, false)]);
        assert!(parse(&serde_json::json!({ "default": "maybe" })).is_err());
        assert!(parse(&serde_json::json!({ "rules": [{ "target": "everyone", "id": "1", "allow": true }] })).is_err());
        assert!(parse(&serde_json::json!({ "rules": [{ "target": "user", "id": "abc", "allow": true }] })).is_err());
        assert!(parse(&serde_json::json!({ "rules": [{ "target": "user", "id": "1" }] })).is_err());
        assert_eq!(parse(&serde_json::json!({})).unwrap(), VoiceRequestAcl::default());
    }

    #[test]
    fn old_saved_settings_without_the_field_read_as_unconfigured() {
        let settings: super::super::RemoteGuildSettings =
            serde_json::from_str(r#"{"guildId": 1}"#).unwrap();
        assert!(settings.voice_request.is_none());
    }

    #[test]
    fn listen_defaults_and_relay_compat() {
        let fresh = VoiceListenSettings::default();
        assert!(!fresh.enabled, "기본은 꺼짐");
        assert!(fresh.direct);
        // 저장한 적 없는 서버는 예전처럼 비서 경유를 받는다. 직접 듣기는 안 한다.
        assert!(relay_enabled(None));
        assert!(!direct_enabled(None, true));
        assert!(!relay_enabled(Some(&fresh)));
        let on = VoiceListenSettings {
            enabled: true,
            ..Default::default()
        };
        assert!(relay_enabled(Some(&on)));
        assert!(direct_enabled(Some(&on), true));
        assert!(
            !direct_enabled(Some(&on), false),
            "봇 주인이 막으면 직접 듣기 없음"
        );
        let relay_only = VoiceListenSettings {
            enabled: true,
            direct: false,
            ..Default::default()
        };
        assert!(relay_enabled(Some(&relay_only)));
        assert!(!direct_enabled(Some(&relay_only), true));
    }

    #[test]
    fn listen_parse_validates_wake_words() {
        let parsed = parse_listen(
            &json!({"enabled": true, "wakeWords": [" 뮤직  봇 ", "뮤직봇", "음악봇"]}),
        )
        .unwrap();
        assert!(parsed.enabled && parsed.direct);
        assert_eq!(parsed.wake_words, vec!["뮤직 봇", "음악봇"]);
        assert!(parse_listen(&json!({"wakeWords": ["헤이 음악봇"]})).is_err());
        assert!(parse_listen(&json!({"wakeWords": ["봇"]})).is_err());
        assert!(parse_listen(&json!({"enabled": "yes"})).is_err());
        assert!(parse_listen(&json!([])).is_err());
        let round = listen_to_json(&parsed);
        assert_eq!(parse_listen(&round).unwrap(), parsed);
    }

    #[test]
    fn listen_config_for_the_assistant() {
        let legacy = listen_config_json(None);
        assert_eq!(legacy["configured"], json!(false));
        assert_eq!(legacy["wakeWords"], Value::Null);
        let saved = listen_config_json(Some(&VoiceListenSettings::default()));
        assert_eq!(saved["configured"], json!(true));
        assert_eq!(saved["enabled"], json!(false));
        assert_eq!(saved["wakeWords"], json!(["음악봇"]), "비우면 기본 호출어");
    }
}
