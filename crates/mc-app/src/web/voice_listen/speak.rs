//! 목소리로 대답하기 — 「헤이 음악봇」 요청의 답을 짧게 말한다. 채팅 글은 그대로 남고, 말은 덤이다.
//!
//! - 소리는 음성 비서의 말하기 서버(사이드카 `POST /tts`, 받아쓰기와 같은 주소)가 만든다. 모델을 따로 띄우지 않는다.
//! - 목소리는 음성 비서가 음악봇 대답에 쓰는 것을 그대로 따라간다([`voice_chain`] — 그쪽 설정 파일을 읽기만 한다).
//!   그쪽이 목소리를 바꾸면 다음 대답부터 바뀐다. 돈이 드는 공급자는 쓰지 않는다.
//! - 노래는 끊지 않고 말하는 동안만 낮춘다([`crate::player::coordinator::Coordinator::speak_over`]).
//! - 서버마다 한 줄로 차례차례 말하고, 늦은 답은 버린다. 실패하면 채팅 글로 끝난다.
//!
//! 말한 글은 로그에 남기지 않는다(공급자·시간·글자 수만).

use super::*;
use crate::player::coordinator::Spoken;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// 음성 비서 폴더(설정·상태 파일이 있는 곳). 비우면 `%USERPROFILE%\voicebot`.
pub const ENV_VOICEBOT_DIR: &str = "MUSICBOT_VOICEBOT_DIR";
/// 답이 정해진 뒤 이보다 늦으면 말하지 않는다.
const STALE_AFTER: Duration = Duration::from_secs(10);
/// 말소리 만들기를 기다리는 시간.
const SYNTH_TIMEOUT: Duration = Duration::from_secs(8);
/// 서버마다 밀릴 수 있는 답 수.
const WAITING: usize = 3;
/// 말할 글자 수 상한.
const MAX_CHARS: usize = 120;
/// 말할 곡 제목 글자 수 상한.
const TITLE_CHARS: usize = 45;
/// 말소리 길이 상한 — 이보다 길면 잘못 만든 것으로 본다.
const MAX_SPEECH: Duration = Duration::from_secs(20);
/// 말이 끝난 뒤에도 스피커에서 되돌아온 소리가 늦게 받아써질 수 있는 시간.
const ECHO_TAIL: Duration = Duration::from_secs(12);
/// 말하기 서버의 출력(48 kHz).
const RATE: u32 = 48_000;

/// 쓸 수 있는 목소리 공급자. 유료(azure·typecast·elevenlabs·openai)는 뺀다. melotts 는 처음 부를 때 모델을
/// 올리느라 몇 분 걸려 제때 답할 수 없고, rvc(테토)는 목소리 변환이 느려 쓰지 않는다.
const USABLE: &[&str] = &["supertonic", "edge-tts"];

/// 말할 답 하나.
struct Line {
    text: String,
    channel: u64,
    made: Instant,
}

#[derive(Default)]
pub(super) struct Speaker {
    lines: Mutex<HashMap<u64, mpsc::Sender<Line>>>,
    /// 서버마다 방금 말한 글과, 되돌아온 소리로 볼 마감.
    said: Mutex<HashMap<u64, (String, Instant)>>,
}

impl Speaker {
    /// 이 받아쓰기가 방금 봇이 한 말의 되울림인가(누군가의 스피커 소리가 마이크로 들어온 것).
    pub(super) fn is_echo(&self, guild_id: u64, heard: &str) -> bool {
        self.said
            .lock()
            .unwrap()
            .get(&guild_id)
            .is_some_and(|(said, until)| Instant::now() < *until && echoes(said, heard))
    }
}

/// 들은 말이 말한 글의 한 토막인가. 짧은 말은 우연히 겹치니 보지 않는다.
fn echoes(said: &str, heard: &str) -> bool {
    let plain = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let heard = plain(heard);
    heard.chars().count() >= 5 && plain(said).contains(&heard)
}

impl Hub {
    /// 답을 말한다. **기다리지 않는다** — 줄에 넣고 바로 돌아온다. 말할 수 없으면 조용히 그만둔다(글은 이미 남았다).
    pub(super) fn say(self: &Arc<Self>, guild_id: u64, channel: u64, text: &str) {
        let wake = self
            .session(guild_id)
            .map(|session| session.inner.lock().unwrap().wake_words.clone())
            .unwrap_or_default();
        let text = clean_line(text, &wake);
        if text.is_empty() || !self.may_speak(guild_id, channel) {
            return;
        }
        let line = Line { text, channel, made: Instant::now() };
        let mut lines = self.speaker.lines.lock().unwrap();
        let sender = lines.entry(guild_id).or_insert_with(|| {
            let (tx, rx) = mpsc::channel(WAITING);
            tokio::spawn(speak_in_turn(self.clone(), guild_id, rx));
            tx
        });
        // 줄이 꽉 찼으면 버린다 — 차례가 와도 이미 늦은 답이다.
        let _ = sender.try_send(line);
    }

    /// 지금 이 채널에서 말해도 되나 — 서버 설정, 듣는 중, 같은 채널, 음성 비서가 듣는 채널이 아님.
    fn may_speak(&self, guild_id: u64, channel: u64) -> bool {
        let app = &self.state.app;
        app.remote.load_guild_settings(guild_id).voice_reply
            && self.session(guild_id).is_some_and(|session| {
                session.active.load(Ordering::SeqCst) && session.channel.load(Ordering::SeqCst) == channel
            })
            && !assistant_in_channel(app, guild_id, channel)
    }

    async fn speak(&self, guild_id: u64, line: Line) -> Result<Option<(String, u64, Spoken)>, String> {
        let left = STALE_AFTER.saturating_sub(line.made.elapsed());
        if left.is_zero() || !self.may_speak(guild_id, line.channel) {
            return Ok(None);
        }
        let app = &self.state.app;
        let chain = voice_chain(&voicebot_dir(), guild_id);
        let started = Instant::now();
        let (wav, provider) = tokio::time::timeout(left.min(SYNTH_TIMEOUT), self.synthesize(&line.text, &chain))
            .await
            .map_err(|_| "시간 초과".to_string())??;
        let took = started.elapsed().as_millis() as u64;
        let (pcm, length) = to_stereo_f32(&wav)?;
        if length > MAX_SPEECH {
            return Err("말소리가 너무 김".into());
        }
        // 만드는 사이 나갔거나 채널을 옮겼거나 끈 것.
        if line.made.elapsed() > STALE_AFTER || !self.may_speak(guild_id, line.channel) {
            return Ok(None);
        }
        let call = std::num::NonZeroU64::new(guild_id)
            .and_then(|id| app.songbird.get()?.get(songbird::id::GuildId(id)))
            .ok_or("음성 연결 없음")?;
        self.speaker
            .said
            .lock()
            .unwrap()
            .insert(guild_id, (line.text, Instant::now() + length + ECHO_TAIL));
        let spoken = app.coordinator.speak_over(app, guild_id, call, pcm, length).await?;
        Ok(Some((provider, took, spoken)))
    }

    /// 말하기 서버에 맡긴다. (WAV, 실제로 쓴 공급자).
    async fn synthesize(&self, text: &str, chain: &[Voice]) -> Result<(Vec<u8>, String), String> {
        let response = self
            .http
            .post(format!("{}/tts", self.stt_base))
            .json(&json!({ "text": text, "chain": chain }))
            .send()
            .await
            .map_err(|_| "요청 실패".to_string())?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status().as_u16()));
        }
        let provider = response
            .headers()
            .get("x-provider")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("?")
            .to_string();
        let wav = response.bytes().await.map_err(|_| "응답을 못 읽음".to_string())?;
        Ok((wav.to_vec(), provider))
    }
}

/// 한 서버의 답을 차례대로.
async fn speak_in_turn(hub: Arc<Hub>, guild_id: u64, mut lines: mpsc::Receiver<Line>) {
    while let Some(line) = lines.recv().await {
        let chars = line.text.chars().count();
        let log = &hub.state.app.log;
        match hub.speak(guild_id, line).await {
            // 실제로 섞어 보낸 길이와 크기 — 「말했다」는데 안 들렸다면 여기서 드러난다.
            Ok(Some((provider, ms, spoken))) => log.info(
                "VoiceReply",
                &format!(
                    "Spoke a reply in guild {guild_id} ({provider}, synth {ms} ms, {chars} chars, played {:.1}/{:.1} s, speech {:.1} dBFS as made; calculated, not measured from the mix: speech {:.1} dBFS, song {} at {:.0}%).",
                    spoken.played.as_secs_f32(),
                    spoken.length.as_secs_f32(),
                    spoken.made_db,
                    spoken.sent_db,
                    spoken.song_db.map_or("none".into(), |level| format!("{level:.1} dBFS")),
                    spoken.song_gain * 100.0,
                ),
            ),
            Ok(None) => {}
            Err(reason) => log.warn("VoiceReply", &format!("Voice reply skipped in guild {guild_id} ({reason}).")),
        }
    }
}

// ───────────────────────── 목소리 고르기 ─────────────────────────

/// 사이드카 `TtsVoice` 와 같은 꼴.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Voice {
    provider: String,
    voice: String,
    rate: String,
    pitch: String,
}

fn voicebot_dir() -> PathBuf {
    std::env::var_os(ENV_VOICEBOT_DIR)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("voicebot")))
        .unwrap_or_default()
}

/// 음성 비서가 이 서버에서 음악봇 대답을 읽는 목소리. 설정을 못 읽으면 그쪽 기본 목소리(edge-tts 선희).
/// 파일은 답할 때마다 다시 읽는다 — 그쪽이 목소리를 바꾸면 재시작 없이 따라간다.
fn voice_chain(dir: &Path, guild_id: u64) -> Vec<Voice> {
    let config: Value = std::fs::read_to_string(dir.join("config.toml"))
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default();
    let state: Value = std::fs::read(dir.join("data").join("state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    chain_from(&config, &state, guild_id)
}

/// 음성 비서의 `sidecar::chain_for`·`App::character`·`music_reply` 와 같은 규칙에서 제때 답할 수 있는 무료 공급자만 남긴 것.
fn chain_from(config: &Value, state: &Value, guild_id: u64) -> Vec<Voice> {
    let characters = config["characters"].as_object();
    let wanted = config["music"]["voice"].as_str().unwrap_or("");
    let character = characters.and_then(|all| {
        // 정하지 않았으면 이름순 첫 캐릭터(그쪽은 BTreeMap). 목소리 변환(rvc) 캐릭터는 건너뛴다.
        let quick = |name: &String| all[name]["voice"]["rvc"]["voice"].as_str().is_none_or(str::is_empty);
        let mut names: Vec<&String> = all.keys().filter(|name| quick(name)).collect();
        names.sort();
        names.iter().find(|name| name.as_str() == wanted).or(names.first()).map(|name| name.to_string())
    });
    let mut voices = Value::Null;
    if let Some(name) = &character {
        voices = config["characters"][name]["voice"].clone();
        let own = &state["guilds"][guild_id.to_string()]["characters"][name]["voice"];
        if own.is_object() {
            let base = std::mem::replace(&mut voices, own.clone());
            // 서버가 따로 고른 목소리에 supertonic 칸이 없으면 원래 것을 물려받는다 — edge 목소리를 바꿔 둔 서버는 그 선택대로.
            let edge = |all: &Value| all["edge-tts"]["voice"].as_str().filter(|v| !v.is_empty()).map(str::to_string);
            let same_edge = edge(own).is_none() || edge(own) == edge(&base);
            if own["supertonic"].is_null() && same_edge && base["supertonic"].is_object() {
                voices["supertonic"] = base["supertonic"].clone();
            }
        }
    }
    let named = |provider: &str| voices[provider]["voice"].as_str().is_some_and(|voice| !voice.is_empty());
    let list = |value: &Value| -> Option<Vec<String>> {
        value.as_array().map(|all| all.iter().filter_map(Value::as_str).map(str::to_string).collect())
    };
    let mut order = list(&state["tts_chain"]).or_else(|| list(&config["tts"]["chain"])).unwrap_or_default();
    order.retain(|seen| seen != "supertonic");
    if named("supertonic") && config["sidecar"]["supertonic"].as_bool() == Some(true) {
        order.insert(0, "supertonic".into());
    }
    let mut chain: Vec<Voice> = order
        .into_iter()
        .filter(|provider| USABLE.contains(&provider.as_str()))
        .map(|provider| {
            let text = |key: &str, default: &str| {
                voices[&provider][key].as_str().filter(|value| !value.is_empty()).unwrap_or(default).to_string()
            };
            Voice { voice: text("voice", ""), rate: text("rate", "+0%"), pitch: text("pitch", "+0Hz"), provider }
        })
        .collect();
    if chain.is_empty() {
        chain.push(Voice {
            provider: "edge-tts".into(),
            voice: "ko-KR-SunHiNeural".into(),
            rate: "+5%".into(),
            pitch: "+0Hz".into(),
        });
    }
    chain
}

// ───────────────────────── 말할 글 ─────────────────────────

/// 말로 읽을 곡 제목 — 대괄호 꼬리표·해시태그·그림 글자를 빼고 짧게.
pub(super) fn spoken_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u32;
    for c in title.chars() {
        match c {
            '[' | '【' => depth += 1,
            ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            c if c.is_alphanumeric() || "-&'.,!?()ー".contains(c) => out.push(c),
            // 「#일본노래」는 통째로 뺀다.
            '#' => out.push('#'),
            _ => out.push(' '),
        }
    }
    let words: Vec<&str> = out.split_whitespace().filter(|word| !word.contains('#')).collect();
    let mut short = String::new();
    for word in words {
        if !short.is_empty() && short.chars().count() + word.chars().count() >= TITLE_CHARS {
            break;
        }
        if !short.is_empty() {
            short.push(' ');
        }
        short.push_str(word);
    }
    let short: String = short.trim_matches(|c: char| !c.is_alphanumeric() && c != ')').chars().take(TITLE_CHARS).collect();
    if short.is_empty() { "그 곡".into() } else { short }
}

/// 채팅 글 표시(굵게)를 빼고 한두 문장·상한 글자 수로. 호출어는 말하지 않는다 — 다른 사람 스피커에서 되돌아와
/// 명령으로 들리지 않게.
fn clean_line(text: &str, wake: &[String]) -> String {
    let mut text = text.replace("**", "").replace(['「', '」', '\n'], " ");
    for word in wake.iter().map(String::as_str).chain([intent::DEFAULT_WAKE]) {
        text = text.replace(word, " ");
    }
    let mut out = String::new();
    let mut sentences = 0;
    for c in text.chars() {
        out.push(c);
        if matches!(c, '.' | '?' | '!') && out.ends_with(['요', '.', '?', '!']) {
            sentences += usize::from(out.trim_end_matches(['.', '?', '!']).ends_with('요'));
            if sentences == 2 {
                break;
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_CHARS).collect()
}

// ───────────────────────── 소리 ─────────────────────────

/// 16비트 PCM WAV(1·2채널, 48 kHz) → songbird 가 받는 f32 스테레오 바이트와 길이.
fn to_stereo_f32(wav: &[u8]) -> Result<(Vec<u8>, Duration), String> {
    let u16_at = |at: usize| wav.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: usize| wav.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if wav.get(..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return Err("WAV 아님".into());
    }
    let (mut at, mut format) = (12, None);
    while let (Some(name), Some(size)) = (wav.get(at..at + 4), u32_at(at + 4)) {
        let body = at + 8;
        let end = body.saturating_add(size as usize).min(wav.len());
        if name == b"fmt " {
            format = Some((u16_at(body), u16_at(body + 2), u32_at(body + 4), u16_at(body + 14)));
        } else if name == b"data" {
            let Some((Some(1), Some(channels @ 1..=2), Some(RATE), Some(16))) = format else {
                return Err("모르는 소리 형식".into());
            };
            let channels = usize::from(channels);
            let samples: Vec<f32> = wav[body..end]
                .chunks_exact(2)
                .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0)
                .collect();
            let mut out = Vec::with_capacity(samples.len() / channels * 8);
            for frame in samples.chunks_exact(channels) {
                out.extend_from_slice(&frame[0].to_le_bytes());
                out.extend_from_slice(&frame[channels - 1].to_le_bytes());
            }
            let frames = (out.len() / 8) as u64;
            if frames == 0 {
                return Err("빈 소리".into());
            }
            return Ok((out, Duration::from_millis(frames * 1000 / u64::from(RATE))));
        }
        at = end + (size as usize & 1);
    }
    Err("소리 자료 없음".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Value {
        toml::from_str(text).unwrap()
    }

    const TODAY: &str = r#"
        [tts]
        chain = ["edge-tts", "azure-tts", "melotts"]
        [sidecar]
        port = 8695
        [characters."클짱".voice.edge-tts]
        voice = "ko-KR-SunHiNeural"
        rate = "+5%"
        [characters."아짱".voice.edge-tts]
        voice = "ko-KR-SunHiNeural"
        rate = "+12%"
        pitch = "+18Hz"
        [characters."아짱".voice.azure-tts]
        voice = "ko-KR-SunHiNeural"
        [characters."테토".voice.rvc]
        voice = "teto"
        [characters."테토".voice.supertonic]
        voice = "F2"
    "#;

    fn providers(chain: &[Voice]) -> Vec<&str> {
        chain.iter().map(|voice| voice.provider.as_str()).collect()
    }

    /// 음성 비서가 쓰는 목소리를 그대로 — 지금 설정, Supertonic 으로 바꾼 설정, 캐릭터를 정한 설정, 서버별 덮어쓰기.
    #[test]
    fn the_voice_follows_the_assistant() {
        let now = chain_from(&config(TODAY), &Value::Null, 1);
        assert_eq!(providers(&now), ["edge-tts"], "유료·느린 공급자는 뺀다");
        assert_eq!((now[0].rate.as_str(), now[0].pitch.as_str()), ("+12%", "+18Hz"), "이름순 첫 캐릭터");

        let swapped = format!("{TODAY}\n[characters.\"아짱\".voice.supertonic]\nvoice = \"F4\"\n");
        let off = config(&swapped);
        assert_eq!(providers(&chain_from(&off, &Value::Null, 1)), ["edge-tts"], "켜기 전에는 쓰지 않는다");
        let on = config(&swapped.replace("port = 8695", "port = 8695\nsupertonic = true"));
        let chain = chain_from(&on, &Value::Null, 1);
        assert_eq!(providers(&chain), ["supertonic", "edge-tts"]);
        assert_eq!(chain[0].voice, "F4");

        let teto = config(&format!("{TODAY}\n[music]\nvoice = \"테토\"\n"));
        assert_eq!(chain_from(&teto, &Value::Null, 1), now, "느린 테토 대신 첫 캐릭터");
        let other = config(&format!("{TODAY}\n[music]\nvoice = \"클짱\"\n"));
        assert_eq!(chain_from(&other, &Value::Null, 1)[0].rate, "+5%");

        let state = json!({ "tts_chain": ["melotts", "edge-tts"], "guilds": { "7": { "characters": { "아짱": {
            "voice": { "edge-tts": { "voice": "ko-KR-InJoonNeural" } } } } } } });
        let own = chain_from(&on, &state, 7);
        assert_eq!(providers(&own), ["edge-tts"], "서버가 고른 목소리가 이긴다");
        assert_eq!(own[0].voice, "ko-KR-InJoonNeural");
        assert_eq!(providers(&chain_from(&on, &state, 8)), ["supertonic", "edge-tts"]);
    }

    #[test]
    fn unreadable_settings_use_the_default_voice() {
        let chain = voice_chain(Path::new("없는 폴더"), 1);
        assert_eq!(providers(&chain), ["edge-tts"]);
        assert!(!chain[0].voice.is_empty());
        assert_eq!(serde_json::to_value(&chain[0]).unwrap()["provider"], "edge-tts");
    }

    #[test]
    fn titles_are_short_enough_to_say() {
        for (title, spoken) in [
            ("[MV] IU(아이유) _ Through the Night(밤편지)", "IU(아이유) Through the Night(밤편지)"),
            ("Melt (メルト)  ㅣ아카네 리제 【Cover】", "Melt (メルト) ㅣ아카네 리제"),
            ("back number - 花束 #jpop #일본노래", "back number - 花束"),
            ("🎵🎵", "그 곡"),
        ] {
            assert_eq!(spoken_title(title), spoken);
        }
        assert!(spoken_title(&"아주 긴 제목 ".repeat(30)).chars().count() <= TITLE_CHARS);
        assert!(spoken_title(&"가".repeat(200)).chars().count() <= TITLE_CHARS);
    }

    #[test]
    fn lines_are_plain_short_and_never_contain_the_wake_word() {
        let wake = vec!["뮤직봇".to_string()];
        assert_eq!(clean_line("볼륨 50% → **40%**", &wake), "볼륨 50% → 40%");
        assert_eq!(clean_line("이미 멈춰 있어요. 「다시 틀어줘」라고 하면 이어서 틀어요. 셋째 문장이에요.", &wake), "이미 멈춰 있어요. 다시 틀어줘 라고 하면 이어서 틀어요.");
        let line = clean_line("헤이 뮤직봇 밤편지, 담았어요. 헤이 음악봇", &wake);
        assert!(!line.contains("뮤직봇") && !line.contains("음악봇"), "{line}");
        assert!(clean_line(&"말 ".repeat(300), &wake).chars().count() <= MAX_CHARS);
    }

    /// 봇이 한 말이 누군가의 마이크로 되돌아와도 명령으로 보지 않는다. 사람이 새로 한 말은 막지 않는다.
    #[test]
    fn own_words_coming_back_are_ignored() {
        let speaker = Speaker::default();
        let until = Instant::now() + Duration::from_secs(5);
        speaker.said.lock().unwrap().insert(1, ("이미 멈춰 있어요. 다시 틀어줘 라고 하면 이어서 틀어요.".into(), until));
        assert!(speaker.is_echo(1, "다시 틀어 줘라고 하면"));
        assert!(!speaker.is_echo(1, "헤이 음악봇 다시 틀어줘"));
        assert!(!speaker.is_echo(1, "멈춰"));
        assert!(!speaker.is_echo(2, "다시 틀어 줘라고 하면"));
        speaker.said.lock().unwrap().insert(1, ("다시 틀어줘 라고 하면".into(), Instant::now()));
        assert!(!speaker.is_echo(1, "다시 틀어줘 라고 하면"), "시간이 지나면 보지 않는다");
    }

    fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        // 모르는 칸은 건너뛴다.
        out.extend_from_slice(b"LIST\x03\0\0\0abc\0fmt \x10\0\0\0\x01\0");
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn wav_becomes_stereo_float() {
        let (pcm, length) = to_stereo_f32(&wav(1, 48_000, &[16_384; 48_000])).unwrap();
        assert_eq!((pcm.len(), length), (48_000 * 8, Duration::from_secs(1)));
        assert_eq!(pcm[..8], [0.5f32.to_le_bytes(), 0.5f32.to_le_bytes()].concat());
        let (pcm, _) = to_stereo_f32(&wav(2, 48_000, &[16_384, -16_384])).unwrap();
        assert_eq!(pcm, [0.5f32.to_le_bytes(), (-0.5f32).to_le_bytes()].concat());
        for bad in [wav(1, 16_000, &[1; 10]), wav(1, 48_000, &[]), b"not a wav".to_vec(), Vec::new()] {
            assert!(to_stereo_f32(&bad).is_err());
        }
    }
}
