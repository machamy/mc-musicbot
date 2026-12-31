//! Discord 게이트웨이 이벤트 핸들러: Ready(명령등록/길드메타/아바타), 상호작용 디스패치,
//! 음성 상태 변화(빈 채널 정책), 길드 입퇴장 메타 동기화.

use crate::app::App;
use crate::commands::handlers;
use crate::models::{EmptyVoiceChannelPolicy, GuildMetadata};
use serenity::all::{
    Context, EventHandler, Guild, GuildId, Interaction, Ready, UnavailableGuild, VoiceState,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Handler {
    pub app: Arc<App>,
    pub ready_once: AtomicBool,
}

/// 명령 등록에 줄 시간. 이걸 넘기면 포기하고 로그를 남긴다.
///
/// 등록이 늦는 것보다 **기동 절차가 통째로 멈추는 것**이 훨씬 나쁘다.
const COMMAND_REGISTER_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

#[serenity::async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        let app = self.app.clone();
        let _ = app.http.set(ctx.http.clone());
        let _ = app.discord_cache.set(ctx.cache.clone());
        if self.ready_once.swap(true, Ordering::SeqCst) {
            app.log.info("Bot", "Gateway resumed.");
            return;
        }
        app.log.info(
            "Bot",
            &format!(
                "Ready handler started (build {}). Registering commands...",
                app.build_id
            ),
        );
        /* **명령 등록을 기다리지 않는다.** 예전에는 여기서 `.await` 했는데, 운영에서
         * 이 호출이 **반환하지 않았다** — 로그에 `Registering commands...` 만 남고
         * `Registered N slash commands.` 도 `connected as` 도 한 번도 안 찍혔다
         * (2026-08-17 운영 로그 전수 확인).
         *
         * 그래서 그 아래에 있던 것이 **전부 안 돌았다**: 길드 메타 동기화, 아바타,
         * 로그 보관 정리, 그리고 **재시작 이어듣기(`resume_after_restart`)까지.**
         * 재시작해도 봇이 음성에 안 들어오던 원인이 §24 의 종료 신호 말고 하나 더
         * 있었던 셈이다. 새 명령(`/부르기` 등)이 디스코드에 안 뜨던 것도 같은 이유다.
         *
         * 등록은 느려도 되는 일이고 이어듣기는 늦으면 안 되는 일이다. 갈라 놓는다.
         * 제한 시간을 두는 것은 "영원히 매달린 태스크" 를 남기지 않기 위해서다 —
         * 원인이 무엇이든 로그에는 반드시 결과가 남아야 한다. */
        {
            let app2 = app.clone();
            let ctx2 = ctx.clone();
            tokio::spawn(async move {
                match tokio::time::timeout(
                    COMMAND_REGISTER_LIMIT,
                    handlers::register_commands(&app2, &ctx2),
                )
                .await
                {
                    Ok(()) => {}
                    Err(_) => app2.log.warn(
                        "Bot",
                        &format!(
                            "명령 등록이 {}초를 넘겨서 이번 기동에서는 포기해요.                              기존에 등록된 명령은 그대로 쓸 수 있고, 새 명령만 아직 안 보여요.",
                            COMMAND_REGISTER_LIMIT.as_secs()
                        ),
                    ),
                }
            });
        }
        app.log.info(
            "Bot",
            &format!(
                "Discord bot connected as {} (engine=serenity+songbird).",
                ready.user.name
            ),
        );

        // 길드 메타 동기화.
        for gid in ctx.cache.guilds() {
            if let Some(g) = ctx.cache.guild(gid) {
                sync_guild_metadata(&app, &g);
            }
        }

        // 아바타 자동 적용 (assets/avatar.png 해시 변경 시 1회).
        apply_pending_avatar(&app, &ctx).await;

        // 봇 소개란에 웹 리모컨 주소를 맞춘다. 기다리지 않는다 — 이어듣기를 늦추면 안 된다.
        tokio::spawn(crate::profile_about::sync(app.clone()));

        // 로그 보관 정리.
        let retention = app.db.load_global_settings().log_retention_days as i64;
        app.log.prune(retention);

        // 업데이트로 껐다면 끊긴 지점부터 잇는다 (§24).
        // **여기여야 한다** — 길드 캐시와 음성 상태가 준비된 뒤라야 다시 들어갈 수 있다.
        crate::shutdown::resume_after_restart(&app).await;
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        match interaction {
            Interaction::Command(cmd) => {
                let app = self.app.clone();
                tokio::spawn(async move {
                    handlers::handle_command(app, ctx, cmd).await;
                });
            }
            Interaction::Component(comp) => {
                let app = self.app.clone();
                tokio::spawn(async move {
                    handlers::handle_button(app, ctx, comp).await;
                });
            }
            _ => {}
        }
    }

    /// 봇을 **직접 멘션한 글**만 받는다. 나머지는 여기서 바로 버린다 — 저장도 기록도 하지 않는다.
    async fn message(&self, ctx: Context, message: serenity::all::Message) {
        let bot = ctx.cache.current_user().id.get();
        if let Some(call) = crate::web::voice_listen::mention::direct_call(&message, bot) {
            let app = self.app.clone();
            tokio::spawn(async move { crate::web::voice_listen::mention::handle(&app, call).await });
        }
    }

    async fn guild_create(&self, _ctx: Context, guild: Guild, _is_new: Option<bool>) {
        sync_guild_metadata(&self.app, &guild);
        // 새 서버는 대기로 들어온다 (§26). 초대 자체는 Discord 쪽이라 막을 수 없으니
        // **쓰는 것을 막는다.** 이미 아는 서버면 상태를 그대로 둔다 —
        // 안 그러면 봇을 내보냈다 다시 부르는 것만으로 차단이 풀린다.
        let status = self
            .app
            .remote
            .register_guild(guild.id.get(), Some(&guild.name));
        if !status.is_usable() {
            self.app.log.info(
                "Bot",
                &format!(
                    "서버 '{}'({})는 {} 상태예요. 운영 패널에서 승인해야 쓸 수 있어요.",
                    guild.name,
                    guild.id.get(),
                    status.label()
                ),
            );
        }
    }

    async fn guild_delete(
        &self,
        _ctx: Context,
        incomplete: UnavailableGuild,
        _full: Option<Guild>,
    ) {
        let gid = incomplete.id.get();
        self.app.db.delete_guild_metadata(gid);
        self.app.forget_announce_channel(gid);
        self.app.last_np_message.lock().unwrap().remove(&gid);
        // **도는 시각표도 멈춘다.** 안 그러면 봇이 쫓겨난 서버에서 가상 재생이 계속
        // 돌면서 "봇이 초대된 서버에서만" 이라는 경계를 넘는다.
        let app = self.app.clone();
        tokio::spawn(async move {
            app.coordinator.silence(gid).await;
        });
    }

    async fn voice_state_update(&self, ctx: Context, _old: Option<VoiceState>, new: VoiceState) {
        let Some(guild_id) = new.guild_id else { return };
        // **봇 자신이 들어오거나 나갔으면 재생을 넘긴다.**
        //
        // 예전에는 여기서 빈 채널 정책만 봤다. 그래서 강제 퇴장을 당하면 Discord 캐시는
        // 미연결인데 코디네이터 세션이 그대로 남아, 시각표가 계속 나가고 화면은 재생 중으로
        // 보였다. 웹 재생기 모드에서는 반대로 봇이 들어와도 가상 시각표가 안 걷혔다.
        //
        // 위치를 잃지 않고 넘기는 것이 `handoff_voice_change` 의 일이다.
        if new.user_id == ctx.cache.current_user().id {
            let app = self.app.clone();
            let coordinator = app.coordinator.clone();
            let gid = guild_id.get();
            tokio::spawn(async move {
                coordinator.handoff_voice_change(&app, gid).await;
            });
        }
        evaluate_auto_leave(self.app.clone(), ctx, guild_id).await;
    }
}

fn sync_guild_metadata(app: &Arc<App>, guild: &Guild) {
    let meta = GuildMetadata {
        guild_id: guild.id.get(),
        name: guild.name.clone(),
        icon_url: guild.icon_url(),
        member_count: if guild.member_count > 0 {
            Some(guild.member_count as i32)
        } else {
            None
        },
        last_seen_utc: chrono::Utc::now().to_rfc3339(),
    };
    app.db.upsert_guild_metadata(&meta);
}

/// assets/avatar.png 해시가 마지막 적용분과 다르면 봇 아바타를 갱신한다.
async fn apply_pending_avatar(app: &Arc<App>, ctx: &Context) {
    use sha2::Digest;
    let avatar_path = app.config.portable_root.join("assets").join("avatar.png");
    let Ok(bytes) = std::fs::read(&avatar_path) else {
        return;
    };
    let hash: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let marker = app.config.data_root.join("avatar-applied.txt");
    let applied = std::fs::read_to_string(&marker).unwrap_or_default();
    if applied.trim().eq_ignore_ascii_case(&hash) {
        return;
    }
    let attachment = serenity::builder::CreateAttachment::bytes(bytes, "avatar.png");
    let edit = serenity::builder::EditProfile::new().avatar(&attachment);
    match ctx.http.get_current_user().await {
        Ok(mut user) => {
            if user.edit(&ctx.http, edit).await.is_ok() {
                let _ = std::fs::write(&marker, &hash);
                app.log
                    .info("Bot", "봇 아바타를 assets/avatar.png 로 갱신했습니다.");
            } else {
                app.log
                    .warn("Bot", "봇 아바타 갱신 실패 (다음 시작 시 재시도).");
            }
        }
        Err(_) => {}
    }
}

/// 빈 음성 채널 정책 — C# EvaluateAutoLeaveAsync 포팅 (디바운스 + 3정책).
async fn evaluate_auto_leave(app: Arc<App>, ctx: Context, guild_id: GuildId) {
    let gid = guild_id.get();

    // 봇이 있는 채널에 사람(봇 제외)이 남아 있는지 검사.
    let (bot_in_channel, humans_present) = {
        let Some(guild) = ctx.cache.guild(guild_id) else {
            return;
        };
        let bot_id = ctx.cache.current_user().id;
        let Some(bot_vc) = guild.voice_states.get(&bot_id).and_then(|vs| vs.channel_id) else {
            // 봇이 어느 채널에도 없음 — 타이머 취소.
            app.pending_leaves.lock().unwrap().remove(&gid);
            return;
        };
        let humans = guild
            .voice_states
            .iter()
            .filter(|(uid, vs)| vs.channel_id == Some(bot_vc) && **uid != bot_id)
            .filter(|(uid, _)| {
                guild.members.get(*uid).map(|m| !m.user.bot).unwrap_or(true) // 캐시에 없으면 사람으로 간주 (보수적).
            })
            .count();
        (true, humans > 0)
    };

    if !bot_in_channel || humans_present {
        app.pending_leaves.lock().unwrap().remove(&gid);
        return;
    }

    // 서버마다 다르다 (§27). 봇 주인이 강제로 걸었으면 그 값이 이긴다.
    // 판정은 `app::empty_voice_rule` 한 곳에서만 한다 — 화면과 실제가 갈라지면 안 된다.
    let rule = crate::app::empty_voice_rule(&app, gid);
    if rule.policy == EmptyVoiceChannelPolicy::DoNothing {
        return;
    }

    // 디바운스: 세대 카운터로 최신 타이머만 발화.
    let generation = {
        let mut map = app.pending_leaves.lock().unwrap();
        let next_gen = map.get(&gid).copied().unwrap_or(0) + 1;
        map.insert(gid, next_gen);
        next_gen
    };
    let delay = rule.delay_seconds as u64;
    let policy = rule.policy;
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
        // 아직 같은 세대인지 + 여전히 비어 있는지 재확인.
        {
            let map = app.pending_leaves.lock().unwrap();
            if map.get(&gid).copied() != Some(generation) {
                return;
            }
        }
        let still_empty = {
            let Some(guild) = ctx.cache.guild(guild_id) else {
                return;
            };
            let bot_id = ctx.cache.current_user().id;
            match guild.voice_states.get(&bot_id).and_then(|vs| vs.channel_id) {
                None => return,
                Some(bot_vc) => !guild.voice_states.iter().any(|(uid, vs)| {
                    vs.channel_id == Some(bot_vc)
                        && *uid != bot_id
                        && guild.members.get(uid).map(|m| !m.user.bot).unwrap_or(true)
                }),
            }
        };
        if !still_empty {
            return;
        }
        match policy {
            EmptyVoiceChannelPolicy::StopPlayback => {
                app.coordinator.swap(&app, gid, app.player.stop(gid)).await;
                app.log.info("Voice", &format!("Empty voice policy = StopPlayback; stopped playback but kept voice connection alive in guild {gid}."));
            }
            _ => {
                let stop = async {
                    app.player.stop(gid).await;
                    app.player.disconnect_voice(gid).await;
                };
                app.coordinator.swap(&app, gid, stop).await;
                app.coordinator.leave_voice(&app, gid).await;
                app.log.info("Voice", &format!("Empty voice policy = AutoLeave; auto-left empty voice channel in guild {gid}."));
            }
        }
        app.pending_leaves.lock().unwrap().remove(&gid);
    });
}
