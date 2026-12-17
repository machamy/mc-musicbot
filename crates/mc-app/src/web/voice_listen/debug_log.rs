//! 받아쓰기 디버그 기록 — 서버 설정 `voiceListen.debugTranscripts` 를 켠 서버만, **기본 꺼짐.**
//!
//! 음성 곡 요청이 왜 안 됐는지 볼 수 있게, 음악봇이 직접 들은 말(받아쓴 글·판정·곡명 다시 받아쓰기)을
//! `<데이터>/logs/voice-transcripts-<서버>.jsonl` 에 **최근 50건·24시간만** 남긴다. 쓸 때마다 오래된 줄을 버리고,
//! 설정을 끄면 파일을 지운다. 일반 로그(jsonl)에는 여전히 받아쓴 글을 남기지 않는다.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const MAX_ENTRIES: usize = 50;
pub const MAX_AGE_SECS: i64 = 24 * 60 * 60;

pub fn path(data_root: &Path, guild_id: u64) -> PathBuf {
    data_root
        .join("logs")
        .join(format!("voice-transcripts-{guild_id}.jsonl"))
}

/// 한 줄 더하고 50건·24시간 넘는 것은 버린다. 실패해도 듣기는 계속한다.
pub fn append(data_root: &Path, guild_id: u64, entry: Value) {
    append_file(&path(data_root, guild_id), entry, MAX_ENTRIES, MAX_AGE_SECS);
}

/// 줄 단위 기록 파일에 한 줄 더하고, `max_entries`·`max_age_secs` 를 넘는 줄은 버린다.
pub fn append_file(file: &Path, mut entry: Value, max_entries: usize, max_age_secs: i64) {
    let now = chrono::Utc::now().timestamp();
    if let Some(object) = entry.as_object_mut() {
        object.insert("ts".into(), json!(now));
        object.insert(
            "at".into(),
            json!(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()),
        );
    }
    let old = std::fs::read_to_string(file).unwrap_or_default();
    let mut lines = prune(&old, now, max_age_secs);
    lines.push(entry.to_string());
    let start = lines.len().saturating_sub(max_entries);
    let mut body = lines[start..].join("\n");
    body.push('\n');
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, body);
}

/// 설정을 끄면 남긴 기록을 지운다.
pub fn clear(data_root: &Path, guild_id: u64) {
    let file = path(data_root, guild_id);
    if file.exists() {
        let _ = std::fs::remove_file(file);
    }
}

/// 기록을 읽는다(오래된 것 먼저). 없거나 못 읽는 줄은 건너뛴다.
pub fn read(file: &Path, max_age_secs: i64) -> Vec<Value> {
    let now = chrono::Utc::now().timestamp();
    let old = std::fs::read_to_string(file).unwrap_or_default();
    prune(&old, now, max_age_secs)
        .iter()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// `max_age_secs` 안의 줄만(읽지 못하는 줄은 버린다).
fn prune(old: &str, now: i64, max_age_secs: i64) -> Vec<String> {
    old.lines()
        .filter(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| v.get("ts").and_then(Value::as_i64))
                .is_some_and(|ts| now - ts < max_age_secs)
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_last_fifty_within_a_day() {
        let dir = std::env::temp_dir().join(format!("vl-debug-{}", rand::random::<u64>()));
        for i in 0..60 {
            append(&dir, 7, json!({ "text": format!("말 {i}") }));
        }
        let body = std::fs::read_to_string(path(&dir, 7)).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), MAX_ENTRIES);
        assert!(lines[0].contains("말 10") && lines[49].contains("말 59"));

        // 하루 지난 줄은 다음 쓰기 때 버린다.
        let now = chrono::Utc::now().timestamp();
        let stale = json!({ "ts": now - MAX_AGE_SECS - 1, "text": "옛말" }).to_string();
        std::fs::write(path(&dir, 7), format!("{stale}\n")).unwrap();
        append(&dir, 7, json!({ "text": "새말" }));
        let body = std::fs::read_to_string(path(&dir, 7)).unwrap();
        assert!(!body.contains("옛말") && body.contains("새말"));

        clear(&dir, 7);
        assert!(!path(&dir, 7).exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
