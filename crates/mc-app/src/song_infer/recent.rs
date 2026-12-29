//! 서버별 **최근 요청** — 봇을 불러 부탁한 말과 그 결과. 「방금 메이플 노래를 찾던 사람」이라는 흐름을 추론에 준다.
//!
//! **메모리에만** 둔다(파일·로그에 남기지 않는다). [`KEEP`] 이 지나면 지우고 서버마다 [`MAX`]개까지만. Claude 에는
//! 들은 말·담은 곡·같은 사람인지·몇 분 전인지만 보낸다 — 이름과 사용자 번호는 보내지 않는다.

use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const KEEP: Duration = Duration::from_secs(10 * 60);
pub const MAX: usize = 5;
const CHARS: usize = 60;

struct Entry {
    at: Instant,
    user_id: u64,
    heard: String,
    /// 담은 곡 제목. 못 찾았으면 `None`.
    queued: Option<String>,
}

/// 추론에 줄 요청 하나(사람 번호가 없다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Past {
    pub heard: String,
    pub queued: Option<String>,
    pub same_person: bool,
    pub minutes_ago: u64,
}

impl Past {
    pub fn to_json(&self) -> Value {
        let mut value = json!({ "heard": self.heard, "same_person": self.same_person, "minutes_ago": self.minutes_ago });
        match &self.queued {
            Some(title) => value["queued"] = json!(title),
            None => value["not_found"] = json!(true),
        }
        value
    }
}

#[derive(Default)]
pub struct Requests(Mutex<HashMap<u64, VecDeque<Entry>>>);

impl Requests {
    pub fn note(&self, guild_id: u64, user_id: u64, heard: &str, queued: Option<&str>, now: Instant) {
        let mut all = self.0.lock().unwrap();
        prune(&mut all, now);
        let list = all.entry(guild_id).or_default();
        list.push_front(Entry {
            at: now,
            user_id,
            heard: super::clip_to(heard, CHARS),
            queued: queued.map(|title| super::clip_to(title, CHARS)),
        });
        list.truncate(MAX);
    }

    /// 최신이 앞.
    pub fn list(&self, guild_id: u64, user_id: u64, now: Instant) -> Vec<Past> {
        let mut all = self.0.lock().unwrap();
        prune(&mut all, now);
        all.get(&guild_id).into_iter().flatten().map(|entry| Past {
            heard: entry.heard.clone(),
            queued: entry.queued.clone(),
            same_person: entry.user_id == user_id,
            minutes_ago: now.duration_since(entry.at).as_secs() / 60,
        }).collect()
    }

    /// 시간이 지난 요청을 메모리에서 지운다.
    pub fn sweep(&self, now: Instant) {
        prune(&mut self.0.lock().unwrap(), now);
    }

    /// 서버의 요청을 잊는다(AI 곡 알아듣기를 껐을 때).
    pub fn forget(&self, guild_id: u64) {
        self.0.lock().unwrap().remove(&guild_id);
    }
}

fn prune(all: &mut HashMap<u64, VecDeque<Entry>>, now: Instant) {
    all.retain(|_, list| {
        list.retain(|entry| now.duration_since(entry.at) < KEEP);
        !list.is_empty()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_five_for_ten_minutes_per_guild_without_ids() {
        let requests = Requests::default();
        let start = Instant::now();
        for i in 0..7 {
            requests.note(1, 700_000 + i % 2, &format!("곡{i}"), (i % 2 == 0).then_some("담은 곡"), start);
        }
        requests.note(2, 700_000, "다른 서버", None, start);
        let list = requests.list(1, 700_000, start + Duration::from_secs(130));
        assert_eq!(list.iter().map(|p| p.heard.as_str()).collect::<Vec<_>>(), ["곡6", "곡5", "곡4", "곡3", "곡2"]);
        assert_eq!((list[0].same_person, list[1].same_person), (true, false));
        let sent = json!(list.iter().map(Past::to_json).collect::<Vec<_>>()).to_string();
        assert!(!sent.contains("70000") && !sent.contains("다른 서버"), "{sent}");
        assert_eq!(list[0].to_json(), json!({ "heard": "곡6", "queued": "담은 곡", "same_person": true, "minutes_ago": 2 }));
        assert_eq!(list[1].to_json()["not_found"], true);
        requests.sweep(start + KEEP);
        assert!(requests.0.lock().unwrap().is_empty(), "지난 요청은 메모리에서도 지운다");
        requests.note(1, 1, "곡", None, start);
        requests.forget(1);
        assert!(requests.list(1, 1, start).is_empty());
    }
}
