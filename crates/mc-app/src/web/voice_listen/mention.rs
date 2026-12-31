//! 채팅에서 봇을 멘션해 부리기 — 「@음악봇 리제 멜트 틀어줘」.
//!
//! 뜻은 음성과 같은 판정([`intent::decide_typed`]), 곡 고르기·권한·담기도 음성과 같은 함수
//! ([`Hub::play`]·[`Hub::control`]·[`Hub::skip`])를 지난다. 다른 것은 셋뿐이다: 글이라 잘못 들은 말로 보지 않고,
//! 답은 그 글에 답장으로만 하고(말하지 않는다), 듣기를 켜고 끈 것과 상관없이 받는다.
//!
//! **봇을 직접 멘션한 글만 본다**([`direct_call`]). 다른 채팅은 읽자마자 버리고, 멘션한 글도 저장하지 않는다.

use super::intent::{Intent, Typed};
use super::*;
use crate::web::remote::VoiceSwitch;
use serenity::all::{ChannelId, Message, MessageId, MessageType};

/// 이보다 오래된 글은 답하지 않는다(끊겼다 다시 붙으면 지난 글이 몰려온다).
const FRESH: i64 = 120;
/// 읽을 글자 수.
const MAX_TEXT: usize = 400;
pub(super) const HOW: &str = "이렇게 불러 주세요: 「@음악봇 아이유 밤편지」 · 「신나는 노래 추천해줘」 · 「미쿠 노래 3곡 담아줘」 · 유튜브 링크 · 「지금 노래 뭐야」 · 「멈춰」 · 「볼륨 40」";

/// 봇을 부른 글 하나.
pub struct Call {
    guild_id: u64,
    channel: u64,
    message: u64,
    user_id: u64,
    text: String,
    /// 멘션이 글 맨 앞인가 — 아니면 대화 중에 봇 이야기를 한 것일 수 있다.
    first: bool,
}

impl Call {
    /// 대화 중에 봇 이야기를 한 것 — 끼어들지 않는다.
    fn is_chatter(&self) -> bool {
        !self.first && intent::decide_typed(&self.text) == Typed::Command(Intent::NotCommand)
    }
}

/// 사람이 봇을 직접 멘션한 글이면 꺼낸다.
///
/// 답장을 달면 저절로 붙는 멘션은 글 안에 `<@봇>` 이 없어서 걸러진다. @everyone·@here·역할 멘션, 봇·웹훅·
/// 시스템 글, DM 도 받지 않는다.
pub fn direct_call(message: &Message, bot: u64) -> Option<Call> {
    let guild_id = message.guild_id?.get();
    if message.author.bot
        || message.author.system
        || message.webhook_id.is_some()
        || message.mention_everyone
        || !message.mention_roles.is_empty()
        || !matches!(message.kind, MessageType::Regular | MessageType::InlineReply)
        || !message.mentions.iter().any(|user| user.id.get() == bot)
        || chrono::Utc::now().timestamp() - message.timestamp.unix_timestamp() > FRESH
    {
        return None;
    }
    let (text, first) = called(&message.content, bot)?;
    Some(Call {
        guild_id,
        channel: message.channel_id.get(),
        message: message.id.get(),
        user_id: message.author.id.get(),
        text,
        first,
    })
}

/// 글 안의 `<@봇>` 뒤 말(비었으면 앞 말)과, 멘션이 맨 앞이었나. 다른 멘션·이모지는 뺀다.
fn called(content: &str, bot: u64) -> Option<(String, bool)> {
    let (before, after) = [format!("<@{bot}>"), format!("<@!{bot}>")]
        .iter()
        .filter_map(|token| content.find(token.as_str()).map(|at| (at, token.len())))
        .min()
        .map(|(at, len)| (&content[..at], &content[at + len..]))?;
    let (before, after) = (plain(before), plain(after));
    let first = before.is_empty();
    Some((if after.is_empty() { before } else { after }, first))
}

fn plain(text: &str) -> String {
    static MARKS: OnceLock<regex::Regex> = OnceLock::new();
    let marks = MARKS.get_or_init(|| {
        regex::Regex::new(r"<@[!&]?\d+>|<#\d+>|<a?:\w+:\d+>|</[^>]*:\d+>|@everyone|@here").expect("멘션 정규식")
    });
    let text = marks.replace_all(text, " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.trim_start_matches([',', '.', ':', '~', '!', ' ']).chars().take(MAX_TEXT).collect()
}

/// 답장 글. 아무도 다시 부르지 않는다.
pub(super) fn reply_to(channel: ChannelId, message: u64, text: &str) -> serenity::builder::CreateMessage {
    use serenity::builder::{CreateAllowedMentions, CreateMessage};
    use serenity::model::channel::{MessageReference, MessageReferenceKind};
    CreateMessage::new()
        .content(text.chars().take(1900).collect::<String>())
        .reference_message(
            MessageReference::new(MessageReferenceKind::Default, channel)
                .message_id(MessageId::new(message))
                .fail_if_not_exists(false),
        )
        .allowed_mentions(CreateAllowedMentions::new().replied_user(false))
}

pub(super) async fn answer(app: &Arc<crate::app::App>, channel: u64, message: u64, text: &str) {
    let Some(http) = app.http.get() else { return };
    let to = ChannelId::new(channel);
    if let Err(error) = to.send_message(http, reply_to(to, message, text)).await {
        app.log.warn("Mention", &format!("Could not answer a mention in channel {channel} ({error})."));
    }
}

/// 거절 까닭 — 음성 기준 문구를 글로 부른 사람에게 맞게.
pub(super) fn reason(error: &VoiceError) -> String {
    match error {
        VoiceError::NotAllowed => {
            "이 서버에서 음성·멘션으로 음악봇을 쓰도록 허용되지 않았어요. 서버 관리자가 관리 콘솔 → 권한 → 🎙 음성으로 곡 담기에서 정해요. `/재생` 은 그대로 쓸 수 있어요.".into()
        }
        VoiceError::Unsupported => "재생목록은 멘션으로 담을 수 없어요. 한 곡 링크나 곡 이름을 적어 주세요.".into(),
        VoiceError::Cancelled => "곡을 찾는 사이 음성 채널이나 권한이 바뀌어 담지 않았어요.".into(),
        VoiceError::NotFound(why) => format!("🔎 {}", why.replace("말해 주세요", "적어 주세요")),
        other => other.message(),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Rate {
    Ok,
    /// 처음 넘었다 — 한 번만 알린다.
    Tell,
    Quiet,
}

/// 한 사람이 1분에 [`PER_USER_PER_MINUTE`] 번까지(음성과 같다).
fn rate(hits: &mut VecDeque<Instant>, now: Instant) -> Rate {
    while hits.front().is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60)) {
        hits.pop_front();
    }
    if hits.len() > PER_USER_PER_MINUTE {
        return Rate::Quiet;
    }
    hits.push_back(now);
    if hits.len() > PER_USER_PER_MINUTE { Rate::Tell } else { Rate::Ok }
}

/// 멘션 한 건.
pub async fn handle(app: &Arc<crate::app::App>, call: Call) {
    match HUB.get() {
        Some(hub) => hub.answer_mention(call).await,
        // 봇이 막 켜지는 중이다.
        None if !call.is_chatter() => answer(app, call.channel, call.message, switches::NOT_READY).await,
        None => {}
    }
}

impl Hub {
    async fn answer_mention(self: &Arc<Self>, call: Call) {
        let app = &self.state.app;
        let (guild_id, user_id) = (call.guild_id, call.user_id);
        let typed = intent::decide_typed(&call.text);
        // 보여 준 추천 목록이 있으면 「1번 3번만」, 「취소」가 그 대답인지부터 본다.
        let key = (guild_id, user_id);
        let picked_again = matches!(typed, Typed::Command(Intent::Pick(_)));
        let reply = picking::answer(&call.text)
            // 「역시 @음악봇 좋아」는 봇 이야기다. 앞에서 부르지 않았으면 담으라는 말이나 번호가 있어야 대답이다.
            .filter(|answer| call.first || picking::firm(&call.text, answer))
            .filter(|answer| self.desk.waiting(key) || (call.first && !picked_again && self.desk.too_late(key, answer)));
        if reply.is_none() && call.is_chatter() {
            return;
        }
        let turn = {
            let mut all = self.mentions.lock().unwrap();
            if all.len() > 500 {
                all.retain(|_, hits| hits.back().is_some_and(|at| at.elapsed() < Duration::from_secs(60)));
            }
            rate(all.entry((guild_id, user_id)).or_default(), Instant::now())
        };
        let say = |text: String| async move { answer(app, call.channel, call.message, &text).await };
        match turn {
            Rate::Ok => {}
            Rate::Tell => return say("너무 자주 불렀어요. 1분쯤 뒤에 다시 불러 주세요.".into()).await,
            Rate::Quiet => return,
        }
        let host = AppVoiceHost { state: self.state.clone(), mention: true };
        if let Err(error) = host.check_approved(guild_id, user_id) {
            return say(error.message()).await;
        }
        if let Some(answer) = reply {
            let job = JobMeta {
                guild_id,
                generation: 0,
                user_id,
                channel_id: user_voice_channel(app, guild_id, user_id).unwrap_or(0),
                id: format!("mn-{:x}", rand::random::<u64>()),
                rec: Arc::default(),
                chat: Some((call.channel, call.message)),
            };
            return self.answer_list(&Arc::new(Session::new(guild_id, 0)), &job, answer).await;
        }
        // 규칙이 뜻을 못 찾은 말은 곡 이름만 적은 것일 수 있다. 대화 중에 봇 이야기를 한 글은 위에서 걸렀다.
        let mut bare = false;
        let kind = match typed {
            Typed::VoiceReply(on) => {
                let text = match self.switch(guild_id, user_id, None, VoiceSwitch::Reply(on)) {
                    Ok(()) if on => "🔊 목소리 대답을 켰어요. 음성으로 부르면 말로도 답할게요.".to_string(),
                    Ok(()) => "🔇 목소리 대답을 껐어요. 이제 글로만 답할게요.".to_string(),
                    Err(why) => why,
                };
                return say(text).await;
            }
            Typed::VoiceReplyStatus => {
                return say(self.reply_status(guild_id, user_id).unwrap_or_else(|why| why)).await;
            }
            Typed::BadLink => return say("유튜브나 사운드클라우드 링크만 담을 수 있어요.".into()).await,
            Typed::Command(Intent::NotCommand) => match naming::read(&call.text, true) {
                Some(named) => {
                    bare = true;
                    match named {
                        naming::Named::Song(title) => Intent::Play(title),
                        naming::Named::Several(pick) => Intent::Pick(pick),
                    }
                }
                None => return say(HOW.into()).await,
            },
            Typed::Command(Intent::AskTitle) => return say(HOW.into()).await,
            Typed::Command(kind) => kind,
        };
        let asking = matches!(kind, Intent::NowPlaying | Intent::NextUp);
        let mut channel = 0;
        if !asking {
            // 담기·조작은 음성과 같은 권한, 같은 채널 조건.
            let legacy = super::super::voice_api::legacy_users_in(
                &super::super::voice_api::legacy_allow_path(&app.config.data_root),
                guild_id,
            );
            let playing = matches!(kind, Intent::Play(_) | Intent::PlayNow(_) | Intent::Pick(_));
            let allowed = host
                .voice_allowed(guild_id, user_id, &legacy)
                .and_then(|()| host.check_access(guild_id, user_id))
                .and_then(|()| if playing { host.control_access(guild_id, user_id, "play") } else { Ok(()) });
            if let Err(error) = allowed {
                return say(reason(&error)).await;
            }
            let Some(mine) = user_voice_channel(app, guild_id, user_id) else {
                return say(VoiceError::NotInVoice.message()).await;
            };
            match host.bot_channel(guild_id).await {
                Some(bot) if bot != mine => return say(VoiceError::OtherChannel.message()).await,
                None if !playing => return say("봇이 음성 채널에 없어요. 곡을 먼저 틀어 주세요.".into()).await,
                _ => channel = mine,
            }
        }
        // 재생 안내가 갈 곳을 아직 모르는 서버면 여기로 한다. 정해져 있으면 바꾸지 않는다.
        if !asking && app.announce_channel(guild_id).is_none() {
            app.set_announce_channel(guild_id, call.channel);
        }
        app.log.info("Mention", &format!("Mention command in guild {guild_id}."));
        let job = JobMeta {
            guild_id,
            generation: 0,
            user_id,
            channel_id: channel,
            id: format!("mn-{:x}", rand::random::<u64>()),
            rec: Arc::default(),
            chat: Some((call.channel, call.message)),
        };
        // 듣기 세션이 아니다 — 세는 것만 받아 주고 버린다.
        let session = Arc::new(Session::new(guild_id, 0));
        let now = matches!(kind, Intent::PlayNow(_));
        match kind {
            Intent::Pick(pick) => {
                let Some(_seat) = self.finding.seat(guild_id) else {
                    return say("먼저 부탁한 곡들을 아직 찾고 있어요. 잠시 뒤에 다시 불러 주세요.".into()).await;
                };
                let _typing = app.http.get().map(|http| ChannelId::new(call.channel).start_typing(http));
                self.pick(&session, &job, picks::PickAsk { pick, heard: call.text.clone(), title: None, bare, began: Instant::now() }).await;
            }
            Intent::Play(query) | Intent::PlayNow(query) => {
                let Some(_seat) = self.finding.seat(guild_id) else {
                    return say("먼저 부탁한 곡들을 아직 찾고 있어요. 잠시 뒤에 다시 불러 주세요.".into()).await;
                };
                let _typing = app.http.get().map(|http| ChannelId::new(call.channel).start_typing(http));
                let began = Instant::now();
                let ask = PlayAsk {
                    heard: if crate::media::resolver::can_resolve(&query) { String::new() } else { call.text.clone() },
                    query,
                    title: None,
                    now,
                    bare,
                    began,
                    deadline: began + crate::song_infer::WHOLE_LIMIT,
                };
                self.play(&session, &job, ask).await;
            }
            Intent::Skip => self.skip(&session, &job).await,
            other => self.control(&session, &job, other).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOT: u64 = 999;

    fn message(content: &str, change: impl Fn(&mut Value)) -> Message {
        let user = |id: u64, bot: bool| {
            json!({ "id": id.to_string(), "username": "사람", "discriminator": "0000", "avatar": null, "bot": bot })
        };
        let mut raw = json!({
            "id": "10", "channel_id": "20", "guild_id": "30", "author": user(40, false), "content": content,
            "timestamp": chrono::Utc::now().to_rfc3339(), "edited_timestamp": null, "tts": false,
            "mention_everyone": false, "mentions": [user(BOT, true)], "mention_roles": [], "attachments": [],
            "embeds": [], "pinned": false, "type": 0,
        });
        change(&mut raw);
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn only_direct_mentions_by_people() {
        let call = direct_call(&message("<@999> 리제 멜트 틀어줘", |_| {}), BOT).unwrap();
        assert_eq!((call.text.as_str(), call.first), ("리제 멜트 틀어줘", true));
        assert_eq!((call.guild_id, call.channel, call.message, call.user_id), (30, 20, 10, 40));

        // 봇 글에 단 답장의 자동 멘션 — `mentions` 에는 있지만 글에는 없다.
        assert!(direct_call(&message("ㅋㅋㅋ", |m| m["type"] = json!(19)), BOT).is_none());
        // 답장이라도 직접 불렀으면 받는다.
        assert!(direct_call(&message("<@999> 멈춰", |m| m["type"] = json!(19)), BOT).is_some());
        for (why, ignored) in [
            ("@everyone", message("@everyone <@999> 틀어줘", |m| m["mention_everyone"] = json!(true))),
            ("역할 멘션", message("<@&999> 틀어줘", |m| m["mentions"] = json!([]))),
            ("역할과 함께", message("<@&5> <@999> 틀어줘", |m| m["mention_roles"] = json!(["5"]))),
            ("다른 사람", message("<@41> 틀어줘", |_| {})),
            ("봇", message("<@999> 멈춰", |m| m["author"]["bot"] = json!(true))),
            ("웹훅", message("<@999> 멈춰", |m| m["webhook_id"] = json!("77"))),
            ("DM", message("<@999> 멈춰", |m| m["guild_id"] = Value::Null)),
            ("고정 알림", message("<@999> 멈춰", |m| m["type"] = json!(6))),
            ("지난 글", message("<@999> 멈춰", |m| m["timestamp"] = json!("2026-01-01T00:00:00Z"))),
            ("평범한 채팅", message("오늘 뭐 하지", |m| m["mentions"] = json!([]))),
        ] {
            assert!(direct_call(&ignored, BOT).is_none(), "{why}");
        }
    }

    /// 곡 제목이나 사람이 쓴 글에 멘션이 있어도, 답장은 누구도 다시 울리지 않는다.
    #[test]
    fn replies_ping_nobody() {
        let sent = serde_json::to_value(reply_to(ChannelId::new(20), 10, "@everyone <@41> <@&5>")).unwrap();
        assert_eq!(sent["allowed_mentions"]["parse"], json!([]));
        assert_eq!(sent["allowed_mentions"]["replied_user"], json!(false));
        for who in ["users", "roles"] {
            assert!(sent["allowed_mentions"][who].as_array().is_none_or(Vec::is_empty), "{sent}");
        }
        assert_eq!(sent["message_reference"]["message_id"], json!("10"));
    }

    /// 봇이 막 켜지는 동안에도 부른 글에는 답하고, 잡담에는 끼어들지 않는다.
    #[test]
    fn chatter_is_told_from_calls() {
        let call = |text: &str| direct_call(&message(text, |_| {}), BOT).unwrap();
        assert!(!call("<@999> 멈춰").is_chatter() && !call("멜트 틀어줘 <@999>").is_chatter());
        assert!(!call("<@999> 안녕").is_chatter());
        assert!(call("어제 <@999> 재밌더라").is_chatter());
    }

    #[test]
    fn the_words_around_the_mention() {
        let at = |text: &str| called(text, BOT).unwrap();
        assert_eq!(at("<@!999>, 멈춰"), ("멈춰".into(), true));
        assert_eq!(at("멜트 틀어줘 <@999>"), ("멜트 틀어줘".into(), false));
        assert_eq!(at("<@999>"), (String::new(), true));
        assert_eq!(at("<@&5> <@999> <:hi:12> 멜트\n틀어줘 <#3>"), ("멜트 틀어줘".into(), true));
        assert_eq!(at("<@999> <https://youtu.be/abcdefghijk>").0, "<https://youtu.be/abcdefghijk>");
        assert!(called("<@9990> 멈춰", BOT).is_none());
    }

    #[test]
    fn too_many_calls_are_told_once() {
        let mut hits = VecDeque::new();
        let start = Instant::now();
        for _ in 0..PER_USER_PER_MINUTE {
            assert_eq!(rate(&mut hits, start), Rate::Ok);
        }
        assert_eq!(rate(&mut hits, start), Rate::Tell);
        assert_eq!(rate(&mut hits, start), Rate::Quiet);
        assert_eq!(rate(&mut hits, start + Duration::from_secs(61)), Rate::Ok);
    }

    #[test]
    fn refusals_are_written_for_chat() {
        assert!(reason(&VoiceError::NotAllowed).contains("/재생"));
        assert!(!reason(&VoiceError::NotFound("곡 이름을 다시 말해 주세요.".into())).contains("말해"));
        assert!(reason(&VoiceError::Unsupported).contains("멘션"));
    }
}
