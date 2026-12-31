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

pub(super) const NOT_READY: &str = "봇이 아직 준비 중이에요. 잠시 뒤 다시 해 주세요.";
const MANAGERS_ONLY: &str = "서버를 관리하는 사람만 바꿀 수 있어요.";

/// 지금 상태. 관리자가 아니면 보여 주지 않는다. `roles` 는 디스코드가 그 상호작용에 실어 보낸 지금 역할이다.
pub fn panel(guild_id: u64, user_id: u64, roles: &[u64]) -> Result<Panel, String> {
    let hub = HUB.get().ok_or(NOT_READY)?;
    hub.manager(guild_id, user_id, Some(roles))?;
    Ok(hub.panel(guild_id))
}

/// 버튼(`listen:1`·`reply:0`)대로 바꾸고 새 상태를 돌려준다.
pub fn flip(guild_id: u64, user_id: u64, roles: &[u64], ask: &str) -> Result<Panel, String> {
    HUB.get().ok_or(NOT_READY)?.flip(guild_id, user_id, roles, ask)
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
    /// 승인된 서버인지, `/보이스` 가 든 명령 그룹을 끄지 않았는지 — 멘션으로도 돌아갈 수 없게 여기서 본다.
    fn voice_group(&self, guild_id: u64, user_id: u64) -> Result<AppVoiceHost, String> {
        let host = AppVoiceHost { state: self.state.clone(), mention: true };
        host.control_access(guild_id, user_id, "voice").map_err(|error| error.message())?;
        Ok(host)
    }

    /// 설정을 바꿀 수 있는가 — 승인된 서버이고, 서버를 관리하는 사람이다. 승인이 풀리기 전에 띄운 버튼이 남아
    /// 있을 수 있어, 명령(`handle_command`)과 같이 봇 주인이어도 승인을 본다. 버튼·명령은 함께 온 지금 역할(`roles`)로, 글(멘션)은 캐시로 본다.
    fn manager(&self, guild_id: u64, user_id: u64, roles: Option<&[u64]>) -> Result<AppVoiceHost, String> {
        let host = self.voice_group(guild_id, user_id)?;
        host.approved(guild_id).map_err(|error| error.message())?;
        let manager = match roles {
            Some(roles) => host.is_manager_with(guild_id, user_id, roles),
            None => host.is_manager(guild_id, user_id),
        };
        if manager { Ok(host) } else { Err(MANAGERS_ONLY.into()) }
    }

    fn flip(&self, guild_id: u64, user_id: u64, roles: &[u64], ask: &str) -> Result<Panel, String> {
        let switch = parse_button(ask).ok_or("모르는 버튼이에요. `/보이스` 를 다시 불러 주세요.")?;
        self.switch(guild_id, user_id, Some(roles), switch)?;
        Ok(self.panel(guild_id))
    }

    /// 「목소리 대답 켜져 있어?」의 답. 누구나 묻되, 명령 그룹을 끈 서버면 거절한다.
    pub(super) fn reply_status(&self, guild_id: u64, user_id: u64) -> Result<String, String> {
        self.voice_group(guild_id, user_id)?;
        let on = self.state.app.remote.load_guild_settings(guild_id).voice_reply;
        Ok(format!("목소리 대답은 지금 {} 있어요.", if on { "켜져" } else { "꺼져" }))
    }

    /// 바꾼다. 관리자가 아니거나 봇 주인이 잠근 값이면 바꾸지 않는다.
    pub(super) fn switch(
        &self,
        guild_id: u64,
        user_id: u64,
        roles: Option<&[u64]>,
        switch: VoiceSwitch,
    ) -> Result<(), String> {
        let host = self.manager(guild_id, user_id, roles)?;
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
pub(super) mod tests {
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

    pub const GUILD: u64 = 70;
    pub const PERSON: u64 = 5;
    pub const OWNER: u64 = 99;
    const MANAGER_ROLE: u64 = 71;
    pub const CHANNEL: u64 = 72;

    /// 진짜 상태에 승인된 서버 하나와 「관리」 역할 하나. `cached` 는 캐시가 아는 그 사람의 역할이다.
    pub fn hub(cached: &[u64]) -> (Hub, std::path::PathBuf) {
        let (state, root) = crate::web::remote::tests::test_web_state();
        let role = |id: u64, permissions: &str| {
            json!({ "id": id.to_string(), "name": "역할", "color": 0, "colors": { "primary_color": 0 }, "hoist": false, "managed": false,
                "mentionable": false, "permissions": permissions, "position": 1, "tags": {}, "flags": 0 })
        };
        let guild = json!({
            "id": GUILD.to_string(), "name": "시험", "owner_id": "1", "afk_timeout": 300, "verification_level": 0,
            "default_message_notifications": 0, "explicit_content_filter": 0, "roles": [role(GUILD, "0"), role(MANAGER_ROLE, "32")],
            "emojis": [], "features": [], "mfa_level": 0, "system_channel_flags": 0, "premium_tier": 0,
            "premium_subscription_count": 0, "preferred_locale": "ko", "nsfw_level": 0, "stickers": [],
            "premium_progress_bar_enabled": false, "joined_at": "2026-01-01T00:00:00Z", "large": false, "member_count": 1,
            "voice_states": [{
                "user_id": PERSON.to_string(), "channel_id": CHANNEL.to_string(), "session_id": "s", "deaf": false, "mute": false,
                "self_deaf": false, "self_mute": false, "self_video": false, "suppress": false, "request_to_speak_timestamp": null,
            }], "channels": [], "threads": [], "presences": [], "stage_instances": [],
            "guild_scheduled_events": [],
            "members": [{
                "user": { "id": PERSON.to_string(), "username": "사람", "discriminator": "0000", "avatar": null },
                "roles": cached.iter().map(u64::to_string).collect::<Vec<_>>(),
                "joined_at": "2026-01-01T00:00:00Z", "deaf": false, "mute": false, "flags": 0,
            }],
        });
        let cache = Arc::new(serenity::all::Cache::new());
        let mut event: serenity::all::GuildCreateEvent = serde_json::from_value(guild).unwrap();
        cache.update(&mut event);
        assert!(state.app.discord_cache.set(cache).is_ok());
        state.app.remote.register_guild(GUILD, None);
        assert!(state.app.remote.decide_guild(GUILD, crate::remote::GuildApprovalStatus::Approved, 1, None));
        (Hub::new(state, mpsc::channel(1).0), root)
    }

    pub fn done(hub: Hub, root: std::path::PathBuf) {
        drop(hub);
        let _ = std::fs::remove_dir_all(root);
    }

    /// 버튼은 누른 순간의 역할로 본다 — 캐시에 남은 옛 관리 역할로는 못 바꾸고, 방금 받은 역할이면 된다.
    #[tokio::test]
    async fn buttons_use_the_roles_sent_with_the_press() {
        let (demoted, root) = hub(&[MANAGER_ROLE]);
        let before = demoted.panel(GUILD).reply;
        let press = if before { "reply:0" } else { "reply:1" };
        assert_eq!(demoted.flip(GUILD, PERSON, &[], press).err().as_deref(), Some(MANAGERS_ONLY));
        assert_eq!(demoted.panel(GUILD).reply, before);
        done(demoted, root);

        let (promoted, root) = hub(&[]);
        assert_eq!(promoted.flip(GUILD, PERSON, &[MANAGER_ROLE], press).unwrap().reply, !before);
        done(promoted, root);
    }

    /// 서버 승인이 풀리면 전에 띄운 버튼으로는 봇 주인도 바꾸지 못한다. 다시 승인되면 된다.
    #[tokio::test]
    async fn old_buttons_stop_when_the_approval_is_gone() {
        use crate::remote::GuildApprovalStatus;
        let (hub, root) = hub(&[MANAGER_ROLE]);
        let store = hub.state.app.remote.clone();
        hub.state.app.owner_user_ids.write().unwrap().push(OWNER);
        for status in [GuildApprovalStatus::Blocked, GuildApprovalStatus::Pending] {
            assert!(store.decide_guild(GUILD, status, 1, None));
            for user in [OWNER, PERSON] {
                for press in ["reply:0", "reply:1", "listen:0", "listen:1"] {
                    let before = serde_json::to_value(store.load_guild_settings(GUILD)).unwrap();
                    assert_eq!(hub.flip(GUILD, user, &[MANAGER_ROLE], press).err().as_deref(), Some(status.reason()));
                    assert_eq!(serde_json::to_value(store.load_guild_settings(GUILD)).unwrap(), before);
                }
            }
        }
        assert!(store.decide_guild(GUILD, GuildApprovalStatus::Approved, 1, None));
        for user in [OWNER, PERSON] {
            assert!(hub.flip(GUILD, user, &[MANAGER_ROLE], "reply:1").unwrap().reply);
            assert!(!hub.flip(GUILD, user, &[MANAGER_ROLE], "reply:0").unwrap().reply);
        }
        done(hub, root);
    }

    /// 두 사람의 「바로」가 겹치면 뒤의 것은 대기열 맨 앞이고, 답도 그렇게 말한다.
    #[tokio::test]
    async fn a_held_request_is_answered_as_first_in_line() {
        let (hub, root) = hub(&[]);
        let host = AppVoiceHost { state: hub.state.clone(), mention: true };
        let track = |id: &str| crate::models::TrackRef {
            provider: crate::models::ProviderKind::YouTube,
            content_id: id.into(),
            source_url: format!("https://example.test/{id}"),
            title: Some(id.into()),
            artist: None,
            duration: None,
            variant_key: None,
            is_live: false,
        };
        let first = host.enqueue(GUILD, PERSON, track("앞"), true).await.unwrap();
        let second = host.enqueue(GUILD, PERSON + 1, track("뒤"), true).await.unwrap();
        assert_eq!((placed(&first), placed(&second)), (Placed::Now, Placed::First));
        assert_eq!((first.queue_position, second.queue_position), (None, Some(1)));
        assert!(queued_notice(6, "뒤", "뒤", None, placed(&second)).contains("대기열 맨 앞에 담았어요"));
        assert!(queued_line("뒤", placed(&second)).contains("다음에 틀게요"));
        let again = host.enqueue(GUILD, PERSON, track("고침"), true).await.unwrap();
        assert_eq!(placed(&again), Placed::Now);
        done(hub, root);
    }

    /// 음성과 멘션이 거의 동시에 넘겨도 한 곡만 넘어간다 — 넘기기 대기는 듣기 세션이 아니라 서버마다 하나다.
    #[tokio::test]
    async fn voice_and_mention_skips_share_one_wait() {
        use crate::remote::voice_acl::{VoiceDefault, VoiceListenSettings, VoiceRequestAcl};
        for voice_first in [true, false] {
            let (hub, root) = hub(&[MANAGER_ROLE]);
            let (app, hub) = (hub.state.app.clone(), Arc::new(hub));
            let mut global = app.db.load_global_settings();
            global.voice_listen_allowed = true;
            app.db.save_global_settings(&global);
            app.remote
                .update_guild_settings(GUILD, |now| {
                    now.voice_listen = Some(VoiceListenSettings { enabled: true, direct: true, ..Default::default() });
                    now.voice_request = Some(VoiceRequestAcl { default: VoiceDefault::Allow, rules: Vec::new() });
                })
                .unwrap();
            app.player.set_autoplay(GUILD, false).await;
            let host = AppVoiceHost { state: hub.state.clone(), mention: true };
            let mut ids = Vec::new();
            for id in ["하나", "둘", "셋"] {
                let track = crate::models::TrackRef {
                    provider: crate::models::ProviderKind::YouTube,
                    content_id: id.into(),
                    source_url: format!("https://example.test/{id}"),
                    title: Some(id.into()),
                    artist: None,
                    duration: None,
                    variant_key: None,
                    is_live: false,
                };
                ids.push(host.enqueue(GUILD, PERSON, track, false).await.unwrap().item_id);
            }
            let skip = async |voice: bool| {
                let session = Arc::new(Session::new(GUILD, 0));
                session.active.store(voice, Ordering::SeqCst);
                session.channel.store(CHANNEL, Ordering::SeqCst);
                let job = JobMeta {
                    guild_id: GUILD,
                    generation: 0,
                    user_id: PERSON,
                    channel_id: CHANNEL,
                    id: "시험".into(),
                    rec: Arc::default(),
                    chat: (!voice).then_some((1, 2)),
                };
                hub.skip(&session, &job).await;
                app.player.get_state(GUILD).await.current_item.unwrap().id
            };
            assert_eq!(skip(voice_first).await, ids[1], "첫 넘기기 (음성 먼저 {voice_first})");
            assert_eq!(skip(!voice_first).await, ids[1], "곧바로 온 두 번째는 버린다 (음성 먼저 {voice_first})");
            hub.skips.lock().unwrap().insert(GUILD, Instant::now().checked_sub(SKIP_COOLDOWN).unwrap());
            assert_eq!(skip(!voice_first).await, ids[2], "기다린 뒤에는 넘긴다 (음성 먼저 {voice_first})");
            drop((host, app));
            let _ = std::fs::remove_dir_all(root);
        }
    }

    /// 「바로」의 뒤처리가 늦게 돌아도, 이미 나오기 시작한 그 곡을 끊고 처음부터 다시 틀지 않는다.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_follow_up_does_not_restart_the_song() {
        let (hub, root) = hub(&[]);
        let app = hub.state.app.clone();
        app.player.set_autoplay(GUILD, false).await;
        app.player.connect_voice(GUILD, 55).await;
        let host = AppVoiceHost { state: hub.state.clone(), mention: true };
        let track = |id: &str| crate::models::TrackRef {
            provider: crate::models::ProviderKind::YouTube,
            content_id: id.into(),
            source_url: format!("https://example.test/{id}"),
            title: Some(id.into()),
            artist: None,
            duration: None,
            variant_key: None,
            is_live: false,
        };
        host.enqueue(GUILD, PERSON, track("옛 곡"), true).await.unwrap();
        let queued = host.enqueue(GUILD, PERSON, track("새 곡"), true).await.unwrap();
        // 다른 요청의 맞추기가 새 곡을 먼저 틀었다.
        let stage = crate::player::coordinator::speech_tests::Stage::on(app, root.clone(), GUILD, &queued.item_id).await;
        assert!(stage.uninterrupted(GUILD).await);
        host.after_enqueue(GUILD, PERSON, &queued);
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(stage.uninterrupted(GUILD).await, "새 곡이 끊겼다");
        }
        drop(stage);
        done(hub, root);
    }

    /// 「음성 연결」 명령 그룹을 끄면 켜짐을 묻는 것도 막힌다. 켜져 있으면 관리자가 아니어도 묻는다.
    #[tokio::test]
    async fn asking_follows_the_command_group() {
        let (hub, root) = hub(&[]);
        assert!(hub.reply_status(GUILD, PERSON).unwrap().contains("목소리 대답은 지금"));
        hub.state.app.remote.update_guild_settings(GUILD, |now| now.disabled_command_groups = vec!["voice".into()]).unwrap();
        assert!(hub.reply_status(GUILD, PERSON).unwrap_err().contains("꺼 뒀어요"));
        done(hub, root);
    }

    /// 콘솔이 설정을 읽고 확인하는 사이 디스코드에서 바꾼 것이, 콘솔 저장에 지워지지 않는다. 두 스위치를 한꺼번에 바꿔도 둘 다 남는다.
    #[tokio::test]
    async fn switches_and_the_console_keep_each_others_changes() {
        let (hub, root) = hub(&[MANAGER_ROLE]);
        let store = hub.state.app.remote.clone();
        let roles = Some([MANAGER_ROLE].as_slice());
        let seen = store.load_guild_settings(GUILD);
        hub.switch(GUILD, PERSON, roles, VoiceSwitch::Reply(!seen.voice_reply)).unwrap();
        hub.switch(GUILD, PERSON, roles, VoiceSwitch::Listen(true)).unwrap();
        let mut edited = seen.clone();
        edited.max_track_seconds = 1_234;
        edited.voice_listen = Some(crate::remote::voice_acl::VoiceListenSettings {
            wake_words: vec!["디제이".into()],
            ..crate::remote::voice_acl::legacy_listen()
        });
        store.merge_guild_settings(&seen, &edited).unwrap();
        let now = store.load_guild_settings(GUILD);
        assert_eq!((now.voice_reply, now.max_track_seconds), (!seen.voice_reply, 1_234));
        let listen = now.voice_listen.unwrap();
        assert!(listen.enabled && listen.wake_words == ["디제이"], "{listen:?}");

        let last = std::sync::Barrier::new(2);
        for round in 0..30 {
            let on = round % 2 == 0;
            std::thread::scope(|scope| {
                for switch in [VoiceSwitch::Reply(on), VoiceSwitch::Listen(on)] {
                    let (hub, last) = (&hub, &last);
                    scope.spawn(move || {
                        last.wait();
                        hub.switch(GUILD, PERSON, roles, switch).unwrap();
                    });
                }
            });
            let panel = hub.panel(GUILD);
            assert_eq!((panel.reply, panel.listen), (on, on), "{round}번째");
        }
        done(hub, root);
    }
}
