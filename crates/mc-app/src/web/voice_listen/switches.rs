//! 디스코드에서 켜고 끄기 — `/보이스` 와 「@음악봇 목소리 꺼줘」.
//!
//! 관리 콘솔 「권한 → 🎙 음성으로 곡 담기」와 **같은 값**을 같은 길로 저장한다
//! ([`crate::web::remote::save_voice_switch`]). 서버를 관리하는 사람만 바꾼다.

use super::*;
use crate::web::remote::{VoiceSwitch, save_voice_switch};

/// `/보이스` 화면.
pub struct Panel {
    pub text: String,
    pub listen: bool,
    pub reply: bool,
}

const NOT_READY: &str = "봇이 아직 준비 중이에요. 잠시 뒤 다시 해 주세요.";
const MANAGERS_ONLY: &str = "서버를 관리하는 사람만 바꿀 수 있어요.";

/// 지금 상태. 관리자가 아니면 보여 주지 않는다.
pub fn panel(guild_id: u64, user_id: u64) -> Result<Panel, String> {
    let hub = HUB.get().ok_or(NOT_READY)?;
    hub.manager(guild_id, user_id)?;
    Ok(hub.panel(guild_id))
}

/// 버튼(`listen:1`·`reply:0`)대로 바꾸고 새 상태를 돌려준다.
pub fn flip(guild_id: u64, user_id: u64, ask: &str) -> Result<Panel, String> {
    let hub = HUB.get().ok_or(NOT_READY)?;
    let switch = parse_button(ask).ok_or("모르는 버튼이에요. `/보이스` 를 다시 불러 주세요.")?;
    hub.switch(guild_id, user_id, switch)?;
    Ok(hub.panel(guild_id))
}

fn parse_button(ask: &str) -> Option<VoiceSwitch> {
    Some(match ask {
        "listen:1" => VoiceSwitch::Listen(true),
        "listen:0" => VoiceSwitch::Listen(false),
        "reply:1" => VoiceSwitch::Reply(true),
        "reply:0" => VoiceSwitch::Reply(false),
        _ => return None,
    })
}

impl Hub {
    fn manager(&self, guild_id: u64, user_id: u64) -> Result<AppVoiceHost, String> {
        let host = AppVoiceHost { state: self.state.clone(), mention: true };
        // 승인된 서버인지, `/보이스` 가 든 명령 그룹을 끄지 않았는지 — 멘션으로도 돌아갈 수 없게 여기서 본다.
        host.control_access(guild_id, user_id, "voice").map_err(|error| error.message())?;
        if host.is_manager(guild_id, user_id) { Ok(host) } else { Err(MANAGERS_ONLY.into()) }
    }

    /// 바꾼다. 관리자가 아니거나 봇 주인이 잠근 값이면 바꾸지 않는다.
    pub(super) fn switch(&self, guild_id: u64, user_id: u64, switch: VoiceSwitch) -> Result<(), String> {
        let host = self.manager(guild_id, user_id)?;
        save_voice_switch(&self.state, guild_id, user_id, &host.display_name_of(guild_id, user_id), switch)
    }

    fn panel(&self, guild_id: u64) -> Panel {
        let app = &self.state.app;
        let settings = app.remote.load_guild_settings(guild_id);
        let global = app.db.load_global_settings().voice_listen_allowed;
        let health = self.health.lock().unwrap().0.clone();
        let (live, _) = self.live_for(guild_id, &settings, global, &health);
        let listen = crate::remote::voice_acl::direct_enabled(settings.voice_listen.as_ref(), true);
        Panel { text: panel_text(listen, settings.voice_reply, global, live), listen, reply: settings.voice_reply }
    }
}

fn panel_text(listen: bool, reply: bool, global: bool, live: Live) -> String {
    let word = |on: bool| if on { "켜짐" } else { "꺼짐" };
    let now = match live {
        _ if !listen => "",
        _ if !global => " · 봇 주인이 듣기를 막아 두어서 지금은 듣지 않아요",
        Live::Listening => " · 지금 듣는 중",
        Live::NotConnected => " · 봇이 음성 채널에 들어오면 들어요",
        Live::NextJoin => " · 봇이 다음에 음성 채널에 들어올 때부터 들어요",
        Live::Yielding => " · 같은 채널의 음성 비서가 대신 듣고 있어요",
        Live::SttDown => " · 받아쓰기 서버가 응답하지 않아요",
        Live::Off | Live::GlobalOff => "",
    };
    format!(
        "🎙 **「헤이 음악봇」 듣기**: {}{now}\n🔊 **목소리로 대답**: {}\n\
         누가 쓸 수 있는지는 서버 관리 콘솔 → 권한 → 🎙 음성으로 곡 담기에서 정해요.",
        word(listen),
        word(reply)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_and_panel() {
        assert_eq!(parse_button("listen:1"), Some(VoiceSwitch::Listen(true)));
        assert_eq!(parse_button("reply:0"), Some(VoiceSwitch::Reply(false)));
        assert_eq!(parse_button("reply:2"), None);
        let text = panel_text(true, false, true, Live::Listening);
        assert!(text.contains("듣기**: 켜짐 · 지금 듣는 중") && text.contains("대답**: 꺼짐"), "{text}");
        assert!(panel_text(true, true, false, Live::GlobalOff).contains("봇 주인이"));
        assert!(!panel_text(false, true, false, Live::Off).contains("봇 주인이"));
    }
}
