//! 「최근 음성 요청」 기록 — 서버 관리 콘솔의 대화형 화면(`/admin/voice-requests`)이 읽는다.
//!
//! 음악봇이 직접 들은 말 가운데 **호출어에 걸렸거나 음악봇 근처 말이었던 것**만 한 줄씩
//! `<데이터>/logs/voice-requests-<서버>.jsonl` 에 최근 50건·7일 남긴다. **받아쓴 글은 넣지 않는다** —
//! 판정 근거의 따옴표 안(들린 말)도 지운다. 글은 받아쓰기 디버그 기록(`debug_log`, 기본 꺼짐)에만 있고,
//! 화면은 같은 `id` 로 두 기록을 잇는다.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const MAX_ENTRIES: usize = 50;
pub const MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;

pub fn path(data_root: &Path, guild_id: u64) -> PathBuf {
    data_root
        .join("logs")
        .join(format!("voice-requests-{guild_id}.jsonl"))
}

pub fn append(data_root: &Path, guild_id: u64, entry: Value) {
    super::debug_log::append_file(&path(data_root, guild_id), entry, MAX_ENTRIES, MAX_AGE_SECS);
}

/// 판정 근거에서 들린 말(따옴표 안)을 지운다 — 「헤이+호출어 → 곡 담기 '복구노코토'」 → 「… 곡 담기 '…'」.
/// 곡명은 늘 마지막 따옴표 묶음이고 아포스트로피가 들 수 있어(「Don't …」) 처음부터 마지막 따옴표까지 통째로 지운다.
pub fn safe_note(note: &str) -> String {
    let (head, title) = note.split_at(note.find("곡 담기").unwrap_or(note.len()));
    let mut out = String::new();
    for (i, part) in head.split('\'').enumerate() {
        out.push_str(if i % 2 == 0 { part } else { "'…'" });
    }
    match (title.find('\''), title.rfind('\'')) {
        (Some(a), Some(b)) => {
            out.push_str(&title[..a]);
            out.push_str("'…'");
            out.push_str(&title[b + 1..]);
        }
        _ => out.push_str(title),
    }
    out
}

/// 화면에 줄 목록 — 최근 것이 뒤. 디버그 기록이 켜져 있으면 같은 `id` 의 받아쓴 글을 붙인다.
pub fn entries(data_root: &Path, guild_id: u64, debug_on: bool) -> Vec<Value> {
    let mut list = super::debug_log::read(&path(data_root, guild_id), MAX_AGE_SECS);
    if !debug_on {
        for entry in &mut list {
            strip_detail(entry);
        }
        return list;
    }
    let texts = super::debug_log::read(
        &super::debug_log::path(data_root, guild_id),
        super::debug_log::MAX_AGE_SECS,
    );
    for entry in &mut list {
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        let mine: Vec<&Value> = texts
            .iter()
            .filter(|text| text.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .collect();
        let pick = |kind: &str| {
            mine.iter()
                .find(|text| text.get("kind").and_then(Value::as_str) == Some(kind))
                .copied()
        };
        let mut transcript = json!({});
        if let Some(stt) = pick("stt") {
            transcript["text"] = stt.get("text").cloned().unwrap_or(Value::Null);
            transcript["note"] = stt.get("note").cloned().unwrap_or(Value::Null);
        }
        if let Some(title) = pick("title") {
            transcript["alt"] = title.get("text").cloned().unwrap_or(Value::Null);
        }
        if transcript.as_object().is_some_and(|object| !object.is_empty()) {
            entry["transcript"] = transcript;
        }
    }
    list
}

/// AI 생각 블록의 `detail`(검색어·모델 이유 — 받아쓴 말에서 나온 글)은 디버그 기록이 꺼져 있으면 뺀다.
fn strip_detail(entry: &mut Value) {
    if let Some(ai) = entry.get_mut("ai").and_then(Value::as_object_mut) {
        ai.remove("detail");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_lose_the_heard_words() {
        assert_eq!(
            safe_note("헤이+호출어 → 곡 담기 '복구노코토'"),
            "헤이+호출어 → 곡 담기 '…'"
        );
        assert_eq!(
            safe_note("헤이+비슷한 호출어 '음악볶' → 넘기기"),
            "헤이+비슷한 호출어 '…' → 넘기기"
        );
        for title in ["Don't Stop Me Now", "Rock 'n' Roll", "I'm"] {
            assert_eq!(
                safe_note(&format!("헤이+비슷한 호출어 '음악볶' → 곡 담기 '{title}'")),
                "헤이+비슷한 호출어 '…' → 곡 담기 '…'"
            );
            assert_eq!(
                safe_note(&format!("헤이+'음박' — 호출어와 조금 비슷, 곡 담기 꼴 '{title}' → 판단 모델에 물음")),
                "헤이+'…' — 호출어와 조금 비슷, 곡 담기 꼴 '…' → 판단 모델에 물음"
            );
        }
        assert_eq!(safe_note("안 걸림: 헤이 뒤가 음악봇 호출어와 다름"), "안 걸림: 헤이 뒤가 음악봇 호출어와 다름");
    }

    #[test]
    fn texts_join_only_when_debug_is_on() {
        let dir = std::env::temp_dir().join(format!("vl-hist-{}", rand::random::<u64>()));
        append(
            &dir,
            9,
            json!({ "id": "r1", "kind": "wake", "ai": { "outcome": "picked", "detail": { "queries": ["僕のこと"] } } }),
        );
        super::super::debug_log::append(&dir, 9, json!({ "id": "r1", "kind": "stt", "text": "헤이 음악봇 복구노코토 틀어줘" }));
        super::super::debug_log::append(&dir, 9, json!({ "id": "r1", "kind": "title", "text": "僕のこと" }));
        let off = entries(&dir, 9, false);
        assert!(off[0].get("transcript").is_none());
        assert!(off[0]["ai"].get("detail").is_none());
        let on = entries(&dir, 9, true);
        assert_eq!(on[0]["transcript"]["text"], "헤이 음악봇 복구노코토 틀어줘");
        assert_eq!(on[0]["transcript"]["alt"], "僕のこと");
        assert_eq!(on[0]["ai"]["detail"]["queries"][0], "僕のこと");
        let _ = std::fs::remove_dir_all(dir);
    }
}
