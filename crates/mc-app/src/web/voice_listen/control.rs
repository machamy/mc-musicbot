//! 음성 재생 조작 — 일시정지·이어 틀기·볼륨·지금 곡/다음 곡 묻기.
//!
//! 같은 이름의 디스코드 명령과 같은 함수를 부르고, 권한은 [`AppVoiceHost::control_access`] 한 곳에서 본다
//! (명령 그룹 끄기 + 리모컨 권한 규칙 + 승인·정지). 답은 음성 요청 알림과 같은 채널에 글로 남긴다.
//! 「멈춰·그만·꺼줘」도 전부 일시정지다 — 대기열을 비우는 정지는 음성으로 하지 않는다.

use super::intent::{Intent, VolumeAsk};
use super::*;
use crate::models::{GuildPlayerState, PlaybackRequestKind, QueueItem, RepeatMode};

impl Hub {
    pub(super) async fn control(self: &Arc<Self>, session: &Arc<Session>, job: &JobMeta, kind: Intent) {
        if !self.still_valid(session, job) {
            session.inner.lock().unwrap().counters.dropped_cancelled += 1;
            job.set("result", json!({ "kind": "dropped", "why": "받아쓰는 사이 끄기·퇴장·채널 이동" }));
            self.answer_chat(job, MOVED).await;
            return;
        }
        let canonical = match kind {
            Intent::Stop => "pause",
            Intent::Resume => "resume",
            Intent::Volume(_) => "volume",
            Intent::NowPlaying => "nowplaying",
            Intent::NextUp => "queue",
            _ => return,
        };
        let host = AppVoiceHost { state: self.state.clone(), mention: job.chat.is_some() };
        if let Err(error) = host.control_access(job.guild_id, job.user_id, canonical) {
            return self.refuse(session, job, &error.message()).await;
        }
        let app = &self.state.app;
        let guild_id = job.guild_id;
        let state = app.player.get_state(guild_id).await;
        let done = |why: &str| json!({ "kind": "done", "why": why });
        let hint = |why: &str| json!({ "kind": "hint", "why": why });
        // (기록, 알림 그림, 알림 글, 활동 기록에 남길 값)
        // 채팅 글이 길면 말은 따로 짧게 한다(`said`). 없으면 채팅 글을 줄여 읽는다.
        let mut said: Option<String> = None;
        let (result, icon, text, after): (Value, &str, String, Option<String>) = match kind {
            Intent::NowPlaying => {
                let position = app.coordinator.current_position(guild_id).await;
                let text = now_text(&state, position);
                said = state.current_item.as_ref().map(|item| said_title("지금 곡은", item));
                (answer(&text, state.current_item.as_ref()), "🎶", text, None)
            }
            Intent::NextUp => {
                let (text, item) = next_text(&state);
                said = item.map(|item| said_title("다음 곡은", item));
                (answer(&text, item), "⏭", text, None)
            }
            Intent::Stop => match &state.current_item {
                None => {
                    let text = "지금 나오는 곡이 없어요.".to_string();
                    (hint(&text), "⏸", text, None)
                }
                Some(_) if state.is_paused => {
                    let text = "이미 멈춰 있어요. 「다시 틀어줘」라고 하면 이어서 틀어요.".to_string();
                    (hint(&text), "⏸", text, None)
                }
                Some(item) => {
                    app.player.pause(guild_id).await;
                    app.coordinator.apply_pause(guild_id, true).await;
                    said = Some("멈췄어요.".into());
                    let text = format!(
                        "일시정지했어요: {} (대기열은 그대로예요. 「다시 틀어줘」로 이어 틀어요)",
                        item.track.display_title()
                    );
                    (done("일시정지했어요"), "⏸", text, Some("paused".into()))
                }
            },
            Intent::Resume => match resume_plan(&state) {
                Err(text) => (hint(text), "▶", text.to_string(), None),
                Ok(()) => {
                    let now = app.player.resume(guild_id).await;
                    app.coordinator.apply_pause(guild_id, false).await;
                    said = Some("이어서 틀게요.".into());
                    // 곡을 다시 받아야 하면 오래 걸릴 수 있다 — 다음 말을 막지 않게 따로 맞춘다.
                    let synced = app.clone();
                    tokio::spawn(async move {
                        synced.coordinator.sync_guild(&synced, guild_id).await;
                    });
                    let title = now
                        .current_item
                        .as_ref()
                        .map(|item| format!(": {}", item.track.display_title()))
                        .unwrap_or_default();
                    (done("이어서 틀어요"), "▶", format!("이어서 틀어요{title}"), Some("resumed".into()))
                }
            },
            Intent::Volume(ask) => {
                let settings = app.remote.load_guild_settings(guild_id);
                match volume_target(ask, state.effective_volume, settings.min_volume, settings.max_volume) {
                    Err(text) => (hint(&text), "🔊", text, None),
                    Ok(target) => {
                        let level = app.player.set_volume(guild_id, target).await.effective_volume;
                        app.coordinator.apply_volume(guild_id, level).await;
                        said = Some(format!("볼륨 {level}퍼센트로 바꿨어요."));
                        let text = format!(
                            "볼륨 {}% → **{level}%** (모두에게 적용돼요)",
                            state.effective_volume
                        );
                        (done(&format!("볼륨 {}% → {level}%", state.effective_volume)), "🔊", text, Some(format!("{level}%")))
                    }
                }
            }
            _ => return,
        };
        if let Some(after) = after {
            crate::web::remote::audit_ok_as(
                &self.state,
                guild_id,
                job.user_id,
                &host.display_name_of(guild_id, job.user_id),
                &format!("playback.{canonical}"),
                None,
                Some(&after),
            );
            crate::web::remote::broadcast_playback(&self.state, guild_id, false).await;
        }
        self.say_to(job, &said.unwrap_or_else(|| text.clone()));
        self.reply(job, result, icon, &text).await;
    }

    /// 답 한 줄 — 음성 요청 알림과 같은 채널. 물은 것마다 답하므로 30초 제한이 없다(사람당 분당 12번 제한은 있다).
    pub(super) async fn reply(&self, job: &JobMeta, result: Value, icon: &str, text: &str) {
        job.set("result", result);
        if job.chat.is_some() {
            return self.answer_chat(job, &format!("{icon} {text}")).await;
        }
        let sent = notice(
            &self.state.app,
            job.guild_id,
            job.channel_id,
            &format!("{icon} <@{}> {text}", job.user_id),
        )
        .await;
        job.note_notice(sent);
    }

    /// 권한·명령 그룹·정지에 막혔다.
    pub(super) async fn refuse(&self, session: &Arc<Session>, job: &JobMeta, why: &str) {
        self.state.app.log.info(
            "VoiceListen",
            &format!("Direct voice control refused in guild {}.", job.guild_id),
        );
        job.set("result", json!({ "kind": "denied", "why": why }));
        self.notice_user(session, job, why).await;
    }
}

fn answer(text: &str, item: Option<&QueueItem>) -> Value {
    let mut value = match item {
        Some(item) => track_result("answer", &item.track),
        None => json!({ "kind": "answer" }),
    };
    value["why"] = json!(text.replace("**", ""));
    value
}

/// 물은 곡을 말로 — 「지금 곡은, 밤편지.」
fn said_title(lead: &str, item: &QueueItem) -> String {
    format!("{lead}, {}.", speak::spoken_title(item.track.display_title()))
}

/// 「이어 틀기」를 해도 되나. 이미 나오고 있으면 아무것도 바꾸지 않는다.
fn resume_plan(state: &GuildPlayerState) -> Result<(), &'static str> {
    if state.current_item.is_none() && state.upcoming.is_empty() {
        return Err("이어서 틀 곡이 없어요. 「아이유 밤편지 틀어줘」처럼 곡 이름을 말해 주세요.");
    }
    if state.current_item.is_some() && !state.is_paused {
        return Err("이미 재생 중이에요. 다른 곡은 「아이유 밤편지 틀어줘」처럼 곡 이름을 말해 주세요.");
    }
    Ok(())
}

/// 바꿀 볼륨. 말한 값이 서버 범위(`/볼륨` 은 0~200) 밖이면 바꾸지 않고, 상대 조절은 범위 끝에서 멈춘다.
fn volume_target(ask: VolumeAsk, current: i32, min: i32, max: i32) -> Result<i32, String> {
    let (min, max) = (min.max(0), max.min(200));
    match ask {
        VolumeAsk::Set(level) if level < min || level > max => {
            Err(format!("볼륨은 {min}~{max} 사이로 말해 주세요. 지금은 {current}%예요."))
        }
        VolumeAsk::Set(level) if level == current => Err(format!("볼륨이 이미 {current}%예요.")),
        VolumeAsk::Set(level) => Ok(level),
        VolumeAsk::By(step) => {
            // 관리자가 범위를 좁힌 뒤라 지금 값이 밖일 수도 있다 — 말한 쪽과 반대로 움직이지는 않는다.
            let target = current.saturating_add(step).max(min).min(max);
            if (step > 0 && target <= current) || (step < 0 && target >= current) || step == 0 {
                return Err(format!(
                    "볼륨이 {current}%라 더 {} 수 없어요(이 서버는 {min}~{max}%).",
                    if step > 0 { "키울" } else { "줄일" }
                ));
            }
            Ok(target)
        }
    }
}

fn clock(duration: Duration) -> String {
    let total = duration.as_secs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// 「**제목** · 가수」. 가수 이름이 제목에 이미 있으면 되풀이하지 않는다.
fn song(item: &QueueItem) -> String {
    let title = item.track.display_title();
    match item.track.artist.as_deref().map(str::trim) {
        Some(artist) if !artist.is_empty() && !title.to_lowercase().contains(&artist.to_lowercase()) => {
            format!("**{title}** · {artist}")
        }
        _ => format!("**{title}**"),
    }
}

fn now_text(state: &GuildPlayerState, position: Option<Duration>) -> String {
    let Some(item) = &state.current_item else {
        return "지금 나오는 곡이 없어요.".into();
    };
    let mut extra = Vec::new();
    match (position, item.track.duration) {
        (Some(at), Some(all)) => extra.push(format!("{} / {}", clock(at), clock(all.0))),
        (None, Some(all)) => extra.push(clock(all.0)),
        _ => {}
    }
    extra.push(requester(item));
    if state.is_paused {
        extra.push("일시정지 중".into());
    }
    format!("지금 곡: {} ({})", song(item), extra.join(" · "))
}

fn requester(item: &QueueItem) -> String {
    if item.request_kind == PlaybackRequestKind::Autoplay {
        "자동추천".into()
    } else {
        format!("신청 {}", item.requested_by_display)
    }
}

/// 다음 곡 안내 — 반복 설정까지 따라 **정말 다음에 나올 것**을 말한다.
fn next_text(state: &GuildPlayerState) -> (String, Option<&QueueItem>) {
    if let (RepeatMode::Track, Some(item)) = (state.repeat_mode, &state.current_item) {
        return (format!("한 곡 반복 중이라 지금 곡이 다시 나와요: {}", song(item)), Some(item));
    }
    if let Some(item) = state.upcoming.first() {
        return (format!("다음 곡: {} ({})", song(item), requester(item)), Some(item));
    }
    if state.repeat_mode == RepeatMode::Queue
        && let Some(first) = state.cycle_history.first().or(state.current_item.as_ref())
    {
        if state.shuffle_enabled && !state.cycle_history.is_empty() {
            return ("전체 반복 중이라 튼 곡들을 다시 섞어서 틀어요. 무엇이 먼저일지는 아직 몰라요.".into(), None);
        }
        return (format!("전체 반복 중이라 처음 곡으로 돌아가요: {}", song(first)), Some(first));
    }
    if state.autoplay_enabled && state.repeat_mode == RepeatMode::Off {
        return match &state.autoplay_preview {
            Some(item) => (format!("다음 곡: {} (자동추천 예정)", song(item)), Some(item)),
            None => ("대기열이 비어 있어요. 이 곡이 끝나면 자동추천이 골라서 틀 예정이에요.".into(), None),
        };
    }
    ("다음 곡이 없어요. 대기열이 비어 있어요.".into(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TrackRef;

    fn item(title: &str) -> QueueItem {
        QueueItem::new_user(
            TrackRef {
                provider: crate::models::ProviderKind::YouTube,
                content_id: title.into(),
                source_url: String::new(),
                title: Some(title.into()),
                artist: Some("아이유".into()),
                duration: Some(crate::models::CsTimeSpan::from_secs_f64(253.0)),
                variant_key: None,
                is_live: false,
            },
            "민수".into(),
            Some(1),
        )
    }

    #[test]
    fn now_playing_answer() {
        let mut state = GuildPlayerState::default();
        assert_eq!(now_text(&state, None), "지금 나오는 곡이 없어요.");
        state.current_item = Some(item("밤편지"));
        assert_eq!(
            now_text(&state, Some(Duration::from_secs(65))),
            "지금 곡: **밤편지** · 아이유 (1:05 / 4:13 · 신청 민수)"
        );
        state.is_paused = true;
        state.current_item = Some(item("아이유 - 밤편지"));
        assert_eq!(now_text(&state, None), "지금 곡: **아이유 - 밤편지** (4:13 · 신청 민수 · 일시정지 중)");
        assert_eq!(clock(Duration::from_secs(3_725)), "1:02:05");
    }

    #[test]
    fn next_song_answer() {
        let mut state = GuildPlayerState { current_item: Some(item("지금")), ..Default::default() };
        assert_eq!(next_text(&state).0, "다음 곡이 없어요. 대기열이 비어 있어요.");
        state.autoplay_enabled = true;
        assert!(next_text(&state).0.contains("자동추천이 골라서"));
        state.autoplay_preview = Some(QueueItem::new_autoplay(item("추천").track));
        assert_eq!(next_text(&state).0, "다음 곡: **추천** · 아이유 (자동추천 예정)");
        state.upcoming.push(item("대기"));
        assert_eq!(next_text(&state).0, "다음 곡: **대기** · 아이유 (신청 민수)");
        state.repeat_mode = RepeatMode::Track;
        assert!(next_text(&state).0.contains("다시 나와요: **지금**"));
        state.repeat_mode = RepeatMode::Queue;
        state.upcoming.clear();
        assert!(next_text(&state).0.contains("**지금**"), "한 곡뿐이면 그 곡이 다시");
        state.cycle_history.push(item("처음"));
        assert!(next_text(&state).0.contains("**처음**"), "반복 중에는 자동추천이 쉰다");
        state.shuffle_enabled = true;
        assert!(next_text(&state).1.is_none());
    }

    #[test]
    fn resume_only_when_something_waits() {
        let mut state = GuildPlayerState::default();
        assert!(resume_plan(&state).is_err());
        state.current_item = Some(item("지금"));
        assert!(resume_plan(&state).unwrap_err().contains("이미 재생 중"));
        state.is_paused = true;
        assert!(resume_plan(&state).is_ok());
        state.current_item = None;
        state.upcoming.push(item("대기"));
        assert!(resume_plan(&state).is_ok(), "`/계속` 처럼 대기열 첫 곡부터");
    }

    #[test]
    fn volume_stays_in_the_server_range() {
        use VolumeAsk::{By, Set};
        assert_eq!(volume_target(Set(50), 100, 0, 200), Ok(50));
        assert!(volume_target(Set(201), 100, 0, 200).is_err());
        assert!(volume_target(Set(120), 80, 10, 100).unwrap_err().contains("10~100"));
        assert!(volume_target(Set(50), 50, 0, 200).is_err());
        assert_eq!(volume_target(By(10), 95, 0, 100), Ok(100));
        assert_eq!(volume_target(By(-10), 5, 0, 200), Ok(0));
        assert!(volume_target(By(10), 100, 0, 100).is_err());
        assert!(volume_target(By(-10), 10, 10, 100).is_err());
        // 관리자가 상한을 낮춘 뒤 — 「키워줘」로 소리가 줄지 않는다
        assert!(volume_target(By(10), 150, 0, 100).is_err());
        assert_eq!(volume_target(By(-10), 150, 0, 100), Ok(100));
    }
}
