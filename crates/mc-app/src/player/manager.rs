//! 길드 재생 상태기계 — C# GuildPlayerManager 1:1 포팅.
//! 반복/셔플/자동추천 시드 규칙/최근기록(25개 상한) 의미론을 그대로 유지한다.

use crate::app::queue_sort_interval_for_len;
use crate::db::Db;
use crate::logging::LogService;
use crate::models::*;
use crate::remote::ranking::{self, sort_queue, wait_score_targets};
use crate::remote::{QueueSortMode, RemoteGuildSettings, RemoteStore, VotePoints};
use crate::stats::{PlayOutcome, StatEvent, Stats};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// 재정렬 주기를 "거의 다 됐으면 이번 tick 에 같이 돈다"로 보는 여유 (v3 §18.2).
///
/// 5초 tick 세 번을 정확히 15.000초로 요구하면 tick 하나가 몇 ms 만 밀려도 3틱째가 탈락해
/// 실제 주기가 20초가 된다. **반 tick** 으로 넉넉히 잡는 이유가 하나 더 있다 — 재정렬 루프도
/// 자기 쪽에서 같은 판정을 한다. 이쪽이 더 빡빡하면 루프가 통과시킨 tick 을 여기서 되돌려
/// 15초 길드가 20초가 된다. 안쪽 관문은 바깥보다 느슨해야 서로 싸우지 않는다.
const SORT_DUE_SLACK: Duration = Duration::from_millis(crate::app::QUEUE_SORT_INTERVAL.as_millis() as u64 / 2);

pub struct PlayerManager {
    db: Arc<Db>,
    remote: Arc<RemoteStore>,
    log: Arc<LogService>,
    gate: Mutex<()>,
    previews: StdMutex<HashMap<u64, QueueItem>>,
    /// 자동 재생이 같이 뽑아 둔 **다른 후보들** (§8.6). 첫 번째가 `previews` 와 같은 곡이다.
    /// 사람이 하나를 고르면 그게 `previews` 로 올라간다.
    preview_options: StdMutex<HashMap<u64, Vec<QueueItem>>>,
    /// 길드별 `🎲 후보 다시 뽑기` 횟수 (`bump_reroll_salt`).
    reroll_salt: StdMutex<HashMap<u64, u64>>,
    preview_inflight: StdMutex<HashSet<u64>>,
    /// 길드별 리모컨 설정 캐시. 정렬은 5초마다·모든 상태 변경마다 돌기 때문에
    /// 매번 설정 JSON을 읽으면 유휴 상태에서도 쿼리가 계속 나간다(사양서 §5.2 H).
    ///
    /// 정렬 모드만이 아니라 **투표 점수(v3 §10.1)도 여기서 나온다** — 점수를 읽으려고
    /// DB를 또 치면 방금 없앤 문제가 그대로 되살아난다. 웹이 설정을 저장하면
    /// `set_sort_mode`/`invalidate_settings` 로 캐시를 맞춘다.
    settings: StdMutex<HashMap<u64, Arc<RemoteGuildSettings>>>,
    /// 길드별 셔플 시드. 셔플은 별도 정렬 모드가 아니라 `Fifo` + 무작위 `original_order`이며
    /// (사양서 §3.3), 그 무작위 순서를 시드 하나로 재현한다.
    shuffle_seeds: StdMutex<HashMap<u64, u64>>,
    /// 지금 **가상 재생**(봇 없이 시각표만) 중인 길드. 코디네이터와 같은 손잡이를 나눠 갖는다.
    /// `record_play` 가 이걸 읽어 재생을 `plays_virtual` 로 가른다.
    virtual_guilds: Arc<StdMutex<HashSet<u64>>>,
    /// 길드별 마지막으로 확인된 대기열 길이. 재정렬 주기 결정(v3 §18.2)에 쓰는데,
    /// 그것 때문에 5초마다 길드마다 DB를 읽으면 §18.2 를 고치려다 §23.2 를 깨뜨린다.
    queue_lens: StdMutex<HashMap<u64, usize>>,
    /// 길드별 마지막 실제 재정렬 시각. 긴 대기열의 주기를 늘리는(v3 §18.2 (3)) 판단 근거다.
    ///
    /// **몇 번째 tick 인지가 아니라 시각으로 재야 한다.** tick 번호로 세면 길드가 중간에
    /// 늘어나거나 루프가 밀렸을 때 주기가 통째로 어긋난다.
    last_sorted: StdMutex<HashMap<u64, Instant>>,
    /// 길드마다 사람이 마지막으로 골라 나오게 한 곡 — 「바로」 튼 곡, 넘겨서 나온 곡 (항목 id, 그 사람, 때). [`Self::cut_in`].
    last_cut: StdMutex<HashMap<u64, (String, Option<u64>, Instant)>>,
    /// 통계 기록기 (v3 §22). 통계 DB가 안 열렸거나 아직 안 붙었으면 `None` 이고
    /// 그때는 **조용히 건너뛴다** — 통계 한 줄 때문에 음악이 멈추면 본말전도다.
    stats: StdMutex<Option<Arc<Stats>>>,
}

/// 「바로」 튼 곡과 넘겨서 막 나온 곡을 다른 사람의 「바로」가 끊지 못하는 시간.
const CUT_HOLD: Duration = Duration::from_secs(8);

/// `/재생` 응답의 ✖ 취소 버튼 결과 — 호출 측이 코디네이터를 어떻게 정리할지 결정한다.
pub enum CancelOutcome {
    /// 대기 중이던 곡이나 다음 바퀴에 돌아올 곡을 제거 (현재 재생엔 영향 없음).
    RemovedUpcoming(String),
    /// 이미 재생 중이던 곡이라 스킵과 동일하게 다음 곡으로 전이.
    SkippedCurrent(String),
    /// 이미 재생이 끝났거나 큐에 없어 취소할 대상이 없음.
    NotFound,
}

/// 되돌린 부탁 하나 — 대기열에서 뺀 것과, 나오다 멈춘 것.
#[derive(Debug, Default)]
pub struct Undone {
    pub removed: Vec<QueueItem>,
    pub stopped: Option<QueueItem>,
}

impl PlayerManager {
    pub fn new(
        db: Arc<Db>,
        remote: Arc<RemoteStore>,
        log: Arc<LogService>,
        virtual_guilds: Arc<StdMutex<HashSet<u64>>>,
    ) -> PlayerManager {
        PlayerManager {
            db,
            remote,
            log,
            gate: Mutex::new(()),
            previews: StdMutex::new(HashMap::new()),
            preview_options: StdMutex::new(HashMap::new()),
            reroll_salt: StdMutex::new(HashMap::new()),
            preview_inflight: StdMutex::new(HashSet::new()),
            settings: StdMutex::new(HashMap::new()),
            shuffle_seeds: StdMutex::new(HashMap::new()),
            virtual_guilds,
            queue_lens: StdMutex::new(HashMap::new()),
            last_sorted: StdMutex::new(HashMap::new()),
            last_cut: StdMutex::new(HashMap::new()),
            stats: StdMutex::new(None),
        }
    }

    // ───────── 통계 (v3 §22) ─────────

    /// 통계 기록기를 붙인다. 통계 DB가 안 열리면 아예 안 부르면 되고, 그러면 통계만 꺼진다.
    /// `App::new` 가 `Stats::open` 성공 시 한 번 부른다.
    pub fn attach_stats(&self, stats: Arc<Stats>) {
        *self.stats.lock().unwrap() = Some(stats);
    }

    fn stats(&self) -> Option<Arc<Stats>> {
        self.stats.lock().unwrap().clone()
    }

    /// 곡 하나가 끝났다는 사실을 통계에 남긴다. 채널에 던지기만 하고 즉시 돌아온다 —
    /// 통계 쓰기가 재생 경로를 막으면 안 된다(§22.2).
    fn record_play(&self, guild_id: u64, finished: &QueueItem, outcome: PlayOutcome) {
        if let Some(stats) = self.stats() {
            // **종료 시점 기준**으로 가른다. 가상으로 시작해 물리로 인계돼 끝났으면 물리다.
            // 한 재생이 두 카운터를 동시에 올리지 않는다.
            let is_virtual = self
                .virtual_guilds
                .lock()
                .map(|set| set.contains(&guild_id))
                .unwrap_or(false);
            stats.record(StatEvent::played_from_item(
                guild_id, finished, outcome, is_virtual,
            ));
        }
    }

    /// 담은 곡을 통계에 남긴다. 사람이 신청한 것만 센다 —
    /// 자동 재생이 채운 곡은 누구의 신청도 아니라서 남의 기록에 얹히면 안 된다.
    fn record_queued(&self, guild_id: u64, item: &QueueItem, bulk: bool) {
        if item.request_kind != PlaybackRequestKind::User {
            return;
        }
        let Some(user_id) = item.requested_by_user_id else {
            return;
        };
        if let Some(stats) = self.stats() {
            let (cache_key, track_json) = crate::stats::track_parts(&item.track);
            stats.record(StatEvent::Queued {
                guild_id,
                user_id,
                cache_key,
                track_json,
                bulk,
            });
        }
    }

    /// 붐따(§10.3)로 대기열에서 내려간 곡을 통계에 남긴다.
    /// 붐따 실행 자체는 웹이 하므로, 웹은 곡을 내린 **뒤에** 이걸 한 번 부른다.
    pub fn record_boomtta(&self, guild_id: u64, item: &QueueItem) {
        if let Some(stats) = self.stats() {
            stats.record(StatEvent::boomtta_from_item(guild_id, item));
        }
    }

    pub fn effective_settings(&self, guild_id: u64) -> EffectiveGuildSettings {
        let global = self.db.load_global_settings();
        let guild = self.db.load_guild_settings(guild_id);
        let remote = self.remote.load_guild_settings(guild_id);
        EffectiveGuildSettings {
            effective_volume: guild
                .volume_override
                .unwrap_or(global.master_volume)
                .clamp(remote.min_volume, remote.max_volume),
            normalize_enabled: guild
                .normalize_enabled_override
                .unwrap_or(global.normalize_enabled),
            autoplay_default: guild
                .autoplay_default_override
                .unwrap_or(global.autoplay_default),
        }
    }

    pub async fn get_state(&self, guild_id: u64) -> GuildPlayerState {
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.prepare_scored_queue(&mut state);
        self.attach_preview(&mut state);
        self.attach_virtual_flag(&mut state);
        state
    }

    /// 상태 변경의 공통 패턴: 잠금 → 로드 → 변형 → 저장 → 로그.
    async fn mutate<F>(
        &self,
        guild_id: u64,
        category: &str,
        log_msg: &str,
        f: F,
    ) -> GuildPlayerState
    where
        F: FnOnce(&mut GuildPlayerState),
    {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.prepare_scored_queue(&mut state);
        f(&mut state);
        self.prepare_scored_queue(&mut state);
        self.db.save_guild_state(&state);
        self.log.info(category, log_msg);
        self.attach_preview(&mut state);
        self.attach_virtual_flag(&mut state);
        state
    }

    // ───────── 음성 채널 바인딩 ─────────

    pub async fn connect_voice(&self, guild_id: u64, channel_id: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Voice",
            &format!("Bound voice channel {channel_id} for guild {guild_id}."),
            |s| {
                s.voice_channel_id = Some(channel_id);
            },
        )
        .await
    }

    pub async fn disconnect_voice(&self, guild_id: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Voice",
            &format!("Unbound voice channel for guild {guild_id}."),
            |s| {
                s.voice_channel_id = None;
            },
        )
        .await
    }

    // ───────── 큐 조작 ─────────

    /// 곡 하나를 대기열에 넣는다. 한 곡씩 담은 것으로 통계에 남는다.
    pub async fn enqueue(
        &self,
        guild_id: u64,
        item: QueueItem,
        priority: bool,
    ) -> GuildPlayerState {
        self.enqueue_inner(guild_id, item, priority, false).await
    }

    /// 판정과 삽입을 **같은 잠금 안에서** 한다. 읽고 → 잠금 밖에서 판정하고 → 넣으면
    /// 그 사이에 같은 곡·같은 사람의 요청이 끼어들어 중복·한도를 같이 통과한다.
    ///
    /// `check` 는 막 읽은 대기열을 보고 거절할 수 있다. 거절하면 아무것도 바뀌지 않는다
    /// (미리보기·통계도 그대로다). 넣는 자리는 언제나 맨 뒤다.
    pub async fn enqueue_checked<E>(
        &self,
        guild_id: u64,
        item: QueueItem,
        check: impl FnOnce(&GuildPlayerState) -> Result<(), E>,
    ) -> Result<GuildPlayerState, E> {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.prepare_scored_queue(&mut state);
        check(&state)?;
        if item.request_kind == PlaybackRequestKind::User {
            self.clear_preview(guild_id);
        }
        self.replace_returned(&mut state, &item);
        self.record_queued(guild_id, &item, false);
        let title = item.track.display_title().to_string();
        state.upcoming.push(item);
        promote_if_idle(&mut state);
        self.prepare_scored_queue(&mut state);
        self.db.save_guild_state(&state);
        self.log
            .info("Queue", &format!("Queued {title} for guild {guild_id}."));
        self.attach_preview(&mut state);
        self.attach_virtual_flag(&mut state);
        Ok(state)
    }

    /// 음성 「○○ 바로 틀어줘」 — **대기열을 지킨 채** 지금 곡 자리에 이 곡을 넣는다.
    ///
    /// [`play_now`](Self::play_now)(`/바로재생`)는 대기열을 비우므로 쓰지 않는다. 앞에 끼워 두고 스킵하면
    /// 스킵이 다시 정렬하면서 다른 곡이 먼저 나올 수 있어, 한 잠금 안에서 바로 현재 곡으로 바꾼다.
    /// 이미 대기열에 있는 곡이면 새로 담지 않고 그 항목을 올린다(신청자도 그대로).
    ///
    /// **방금 다른 사람이 「바로」 틀었거나 넘겨서 나온 곡이면 끊지 않는다**([`CUT_HOLD`]) — 거의 동시에 부른
    /// 두 사람 중 먼저 것이 나오지도 못하고 사라지지 않게, 뒤의 곡은 대기열 맨 앞에 둔다. 같은 사람이 다시 부르면 바로 바꾼다.
    ///
    /// `check` 의 두 번째 값은 「이미 대기열에 있는 곡인가」, 세 번째는 「끊지 않고 맨 앞에 두는가」.
    /// 거절하면 아무것도 바뀌지 않는다. 돌려주는 값은 (바뀐 상태, 그 항목 id) — 지금 곡이 됐는지는 상태를 본다.
    pub async fn cut_in<E>(
        &self,
        guild_id: u64,
        item: QueueItem,
        check: impl FnOnce(&GuildPlayerState, bool, bool) -> Result<(), E>,
    ) -> Result<(GuildPlayerState, String), E> {
        let asker = item.requested_by_user_id;
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.prepare_scored_queue(&mut state);
        let key = item.track.cache_key();
        let waiting = state
            .upcoming
            .iter()
            .position(|queued| queued.track.cache_key() == key);
        let held = state.current_item.as_ref().is_some_and(|current| {
            self.last_cut.lock().unwrap().get(&guild_id).is_some_and(|(id, by, at)| {
                *id == current.id && (by.is_none() || *by != asker) && at.elapsed() < CUT_HOLD
            })
        });
        check(&state, waiting.is_some(), held)?;
        self.clear_preview(guild_id);
        let item = match waiting {
            Some(index) => state.upcoming.remove(index),
            None => {
                self.record_queued(guild_id, &item, false);
                item
            }
        };
        if held {
            return Ok(self.put_first(state, item));
        }
        if let Some(current) = state.current_item.take() {
            // 스킵과 같은 기록 — 밀려난 곡은 끝까지 나오지 않았다.
            self.mark_played(guild_id, &current);
            self.record_play(guild_id, &current, PlayOutcome::Skipped);
            let _ = self.remote.record_recent(guild_id, &current, "skipped");
            let _ = self.remote.clear_item_runtime(&current.id);
            give_back(&mut state, &current);
            push_recent(&mut state, current.track);
        }
        let title = item.track.display_title().to_string();
        let item_id = item.id.clone();
        state.current_item = Some(item);
        state.is_paused = false;
        self.hold_current(&state, asker);
        self.prepare_scored_queue(&mut state);
        self.db.save_guild_state(&state);
        self.log
            .info("Queue", &format!("Cut in {title} for guild {guild_id} (queue kept)."));
        self.attach_preview(&mut state);
        self.attach_virtual_flag(&mut state);
        Ok((state, item_id))
    }

    /// 지금 곡을 방금 `by` 가 나오게 한 곡으로 적는다. 잠금은 부르는 쪽이 쥐고 있다.
    fn hold_current(&self, state: &GuildPlayerState, by: Option<u64>) {
        if let Some(current) = &state.current_item {
            self.last_cut
                .lock()
                .unwrap()
                .insert(state.guild_id, (current.id.clone(), by, Instant::now()));
        }
    }

    /// 곡을 대기열 맨 앞에 둔다. 잠금은 부르는 쪽이 쥐고 있다. 넣기만 하면 정렬이 뒤로 보내므로
    /// 리모컨의 「맨 앞 고정」과 같은 우선순위를, 이미 고정된 곡보다 하나 높게 준다.
    fn put_first(&self, mut state: GuildPlayerState, item: QueueItem) -> (GuildPlayerState, String) {
        let guild_id = state.guild_id;
        let (item_id, title) = (item.id.clone(), item.track.display_title().to_string());
        state.upcoming.insert(0, item);
        // 점수 행이 먼저 있어야 우선순위를 적을 수 있다.
        self.prepare_scored_queue(&mut state);
        let scores = self.remote.queue_scores(guild_id);
        let top = state
            .upcoming
            .iter()
            .filter(|queued| queued.id != item_id)
            .filter_map(|queued| scores.get(&queued.id)?.manual_priority)
            .max()
            .unwrap_or(0);
        let _ = self.remote.set_manual_priority(guild_id, &item_id, Some(top.max(999_999).saturating_add(1)));
        self.sort_scored_queue(&mut state);
        self.db.save_guild_state(&state);
        self.log
            .info("Queue", &format!("Put {title} first in the queue for guild {guild_id} (another song was just cut in)."));
        self.attach_preview(&mut state);
        self.attach_virtual_flag(&mut state);
        (state, item_id)
    }

    /// `한 번에 담기`로 들어온 곡. 곡 수는 같이 세지만 `queued_bulk` 로 갈라 남는다 (§22.3).
    pub async fn enqueue_bulk(
        &self,
        guild_id: u64,
        item: QueueItem,
        priority: bool,
    ) -> GuildPlayerState {
        self.enqueue_inner(guild_id, item, priority, true).await
    }

    async fn enqueue_inner(
        &self,
        guild_id: u64,
        item: QueueItem,
        priority: bool,
        bulk: bool,
    ) -> GuildPlayerState {
        if item.request_kind == PlaybackRequestKind::User {
            self.clear_preview(guild_id);
        }
        // **통계는 여기서 남긴다** (§22.3). 예전에는 웹 라우트에서만 불러서, 디스코드
        // 슬래시 명령으로 신청한 곡이 `담은 곡`·`가장 많이 신청한 곡`·마참 점수에
        // 하나도 안 잡혔다(웹을 안 쓰는 사람은 영원히 0곡). 큐에 넣는 길이 이 함수
        // 하나뿐이므로 여기 두면 어느 경로로 들어와도 빠지지 않는다.
        self.record_queued(guild_id, &item, bulk);
        let title = item.track.display_title().to_string();
        self.mutate(
            guild_id,
            "Queue",
            &format!("Queued {title} for guild {guild_id}."),
            move |s| {
                self.replace_returned(s, &item);
                if priority {
                    s.upcoming.insert(0, item);
                } else {
                    s.upcoming.push(item);
                }
                promote_if_idle(s);
            },
        )
        .await
    }

    /// 바로재생: 대기열을 비우고 즉시 재생. 전체 반복이면 비우지 않고 나오던 곡만 맨 뒤로 보낸다.
    pub async fn play_now(&self, guild_id: u64, item: QueueItem) -> GuildPlayerState {
        if item.request_kind == PlaybackRequestKind::User {
            self.clear_preview(guild_id);
        }
        let title = item.track.display_title().to_string();
        let asker = item.requested_by_user_id;
        self.mutate(
            guild_id,
            "Queue",
            &format!("PlayNow {title} for guild {guild_id}."),
            move |s| {
                // 바로재생은 지금 나가던 곡을 잘라 낸다 — `cancel_by_id` 가 현재 곡을 자를 때와
                // 같은 전이라 통계도 같은 이름(스킵)으로 남긴다. 안 남기면 `/바로재생` 으로만
                // 곡을 바꾸는 사람의 `skipped` 가 영원히 0이라 §22.5 비율 막대가 거짓말을 한다.
                // 밀려나는 대기열 곡들은 재생된 적이 없으니 세지 않는다.
                if let Some(cur) = &s.current_item {
                    self.record_play(guild_id, cur, PlayOutcome::Skipped);
                }
                self.replace_returned(s, &item);
                if s.repeat_mode == RepeatMode::Queue {
                    // 나오던 곡을 다시 부른 것이면 그 곡은 끝난 뒤에 한 번만 돌아온다.
                    let same = item.track.cache_key();
                    if let Some(cur) = s.current_item.take().filter(|cur| cur.track.cache_key() != same) {
                        give_back(s, &cur);
                    }
                } else {
                    s.upcoming.clear();
                }
                s.current_item = None;
                s.is_paused = false;
                s.upcoming.insert(0, item);
                promote_if_idle(s);
                // 뒤이은 음성·멘션 「바로」가 이 곡도 끊지 않게 한다([`Self::cut_in`]).
                self.hold_current(s, asker);
            },
        )
        .await
    }

    /// 다시 섞기. 시드를 새로 뽑으면 정렬이 그 시드대로 순서를 다시 만들어 준다.
    pub async fn shuffle(&self, guild_id: u64) -> GuildPlayerState {
        self.reseed_shuffle(guild_id);
        self.mutate(
            guild_id,
            "Queue",
            &format!("Shuffled queue for guild {guild_id}."),
            |s| {
                s.shuffle_enabled = true;
            },
        )
        .await
    }

    /// 셔플 모드 토글용. 켤 때 새 시드를 뽑고, 끌 때는 시드를 버려 등록 순서로 돌아간다.
    /// 버튼이 셔플을 on/off 토글로 표시하므로 필요.
    pub async fn set_shuffle(&self, guild_id: u64, enabled: bool) -> GuildPlayerState {
        if enabled {
            self.reseed_shuffle(guild_id);
        } else {
            self.shuffle_seeds.lock().unwrap().remove(&guild_id);
        }
        self.mutate(
            guild_id,
            "Queue",
            &format!("Shuffle {enabled} for guild {guild_id}."),
            |s| {
                s.shuffle_enabled = enabled;
            },
        )
        .await
    }

    pub async fn move_item(
        &self,
        guild_id: u64,
        from: usize,
        to: usize,
    ) -> Result<GuildPlayerState, String> {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.prepare_scored_queue(&mut state);
        if from >= state.upcoming.len() || to >= state.upcoming.len() {
            return Err(format!(
                "대기열에 없는 순번이에요. 1~{}번 중에서 골라 주세요.",
                state.upcoming.len()
            ));
        }
        let mut item = state.upcoming.remove(from);
        // 새 신청 묶음과 돌아온 곡 묶음의 경계를 넘었으면 옮겨 간 쪽을 따른다.
        let before = to.checked_sub(1).map(|index| state.upcoming[index].repeat_lap);
        match (before, state.upcoming.get(to).map(|next| next.repeat_lap)) {
            (_, Some(0)) => item.repeat_lap = 0,
            (Some(lap), _) if item.repeat_lap == 0 => item.repeat_lap = lap,
            _ => {}
        }
        state.upcoming.insert(to, item);
        self.keep_hand_order(&mut state, to);
        self.db.save_guild_state(&state);
        self.note_queue_len(&state);
        self.log.info(
            "Queue",
            &format!("Moved {from}->{to} for guild {guild_id}."),
        );
        Ok(state)
    }

    pub async fn remove_upcoming(
        &self,
        guild_id: u64,
        index: usize,
    ) -> Result<GuildPlayerState, String> {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        if index >= state.upcoming.len() {
            return Err(format!(
                "대기열에 없는 순번이에요. 1~{}번 중에서 골라 주세요.",
                state.upcoming.len()
            ));
        }
        let removed = state.upcoming.remove(index);
        let _ = self.remote.clear_item_runtime(&removed.id);
        self.db.save_guild_state(&state);
        self.note_queue_len(&state);
        self.log.info(
            "Queue",
            &format!(
                "Removed {} for guild {guild_id}.",
                removed.track.display_title()
            ),
        );
        Ok(state)
    }

    /// 한 부탁으로 담은 항목들을 되돌린다 — 「방금 담은 곡 빼기」. 대기열에 있는 것은 빼고, **지금 곡이 그 항목이면** 멈추고
    /// 다음 곡으로 넘긴다. 취소([`Self::cancel_by_id`])처럼 전체 반복이어도 돌아오지 않는다. 다른 곡이 됐으면 건드리지 않는다.
    /// 소리를 끊으려면 `coordinator.swap` 안에서 부른다.
    pub async fn undo_request(&self, guild_id: u64, item_ids: &[String], by: u64) -> Undone {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        // 저장된 순서는 낡았을 수 있다 — 화면에 보이는 순서로 맞춘 뒤에 빼야 보이던 다음 곡이 나온다.
        self.prepare_scored_queue(&mut state);
        let (removed, kept): (Vec<QueueItem>, Vec<QueueItem>) =
            state.upcoming.drain(..).partition(|item| item_ids.contains(&item.id));
        state.upcoming = kept;
        let stopped = state.current_item.take_if(|current| item_ids.contains(&current.id));
        for item in removed.iter().chain(&stopped) {
            let _ = self.remote.clear_item_runtime(&item.id);
        }
        if let Some(current) = &stopped {
            self.record_play(guild_id, current, PlayOutcome::Skipped);
            push_recent(&mut state, current.track.clone());
            promote_if_idle(&mut state);
            self.hold_current(&state, Some(by));
        }
        if stopped.is_some() || !removed.is_empty() {
            self.db.save_guild_state(&state);
            self.note_queue_len(&state);
            self.log.info(
                "Queue",
                &format!(
                    "Took back one request for guild {guild_id}: {} queued, current {}.",
                    removed.len(),
                    if stopped.is_some() { "stopped" } else { "kept" }
                ),
            );
        }
        Undone { removed, stopped }
    }

    /// 특정 QueueItem 을 id 로 취소한다. 대기열에 있으면 제거, 현재 재생 중이면 끈다.
    /// **넘기기와 다르다** — 전체 반복이어도 취소한 곡은 대기열로 돌아오지 않는다.
    /// (✖ 취소 버튼 전용 — 순번 대신 id 로 찾으므로 그 사이 큐가 바뀌어도 정확히 그 곡만 취소.)
    pub async fn cancel_by_id(&self, guild_id: u64, item_id: &str, by: u64) -> CancelOutcome {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);

        if let Some(title) = self.take_queued(&mut state, item_id) {
            return CancelOutcome::RemovedUpcoming(title);
        }

        if state.current_item.as_ref().map(|c| c.id.as_str()) == Some(item_id) {
            // skip() 과 같은 전이지만 대기열로 돌려보내지 않는다.
            let title = state
                .current_item
                .as_ref()
                .map(|c| c.track.display_title().to_string())
                .unwrap_or_default();
            if let Some(cur) = state.current_item.take() {
                let _ = self.remote.clear_item_runtime(&cur.id);
                // 취소는 스킵과 같은 전이다 — 통계에도 스킵으로 남긴다.
                self.record_play(guild_id, &cur, PlayOutcome::Skipped);
                push_recent(&mut state, cur.track.clone());
            }
            promote_if_idle(&mut state);
            self.hold_current(&state, Some(by));
            self.db.save_guild_state(&state);
            self.note_queue_len(&state);
            self.log.info(
                "Queue",
                &format!("Cancelled current {title} (skipped) for guild {guild_id}."),
            );
            return CancelOutcome::SkippedCurrent(title);
        }

        CancelOutcome::NotFound
    }

    /// **대기열에 있을 때만** 뺀다 — 그사이 지금 곡이 됐으면 나오던 노래는 그대로 두고 `None`. 돌려주는 것은 제목.
    pub async fn remove_queued(&self, guild_id: u64, item_id: &str) -> Option<String> {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.take_queued(&mut state, item_id)
    }

    /// 잠금은 부르는 쪽이 쥐고 있다.
    fn take_queued(&self, state: &mut GuildPlayerState, item_id: &str) -> Option<String> {
        let pos = state.upcoming.iter().position(|item| item.id == item_id)?;
        let removed = state.upcoming.remove(pos);
        let _ = self.remote.clear_item_runtime(&removed.id);
        self.db.save_guild_state(state);
        self.note_queue_len(state);
        let title = removed.track.display_title().to_string();
        self.log
            .info("Queue", &format!("Cancelled queued {title} for guild {}.", state.guild_id));
        Some(title)
    }

    /// 없어진 영상을 대기열에서 **전부** 뺀다. 여러 번 담겼어도, 전체 반복으로 돌아온 곡이어도 다 뺀다.
    /// 돌려주는 것은 뺀 개수.
    ///
    /// `failed` 는 방금 트는 데 실패한 항목의 id. 그 곡이 아직 지금 곡이면 그것도 빼고 다음 곡을 앉힌다 —
    /// 지금 곡이 받아 둔 파일로 잘 나오는 중일 수도 있어서, 실패한 그 항목일 때만이다.
    /// 나온 적이 없는 곡이라 재생 기록·순번에는 넣지 않는다.
    pub async fn drop_video(&self, guild_id: u64, track: &TrackRef, failed: Option<&str>) -> usize {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        // 저장된 순서는 최대 5초 낡았다. **화면에 보이는 순서**(`get_state` 와 같은 정렬)로 맞춘 뒤에 빼야
        // 다음 곡으로 엉뚱한 곡이 앉지 않는다.
        self.prepare_scored_queue(&mut state);
        let (gone, kept): (Vec<QueueItem>, Vec<QueueItem>) = std::mem::take(&mut state.upcoming)
            .into_iter()
            .partition(|item| item.track.same_video(track));
        state.upcoming = kept;
        let mut dropped = gone.len();
        for item in &gone {
            let _ = self.remote.clear_item_runtime(&item.id);
        }
        if let Some(current) = state
            .current_item
            .take_if(|item| Some(item.id.as_str()) == failed && item.track.same_video(track))
        {
            dropped += 1;
            let _ = self.remote.clear_item_runtime(&current.id);
            // 자동 재생이 고른 곡이면 최근 곡에 남겨 다시 고르지 않게 한다.
            if current.request_kind == PlaybackRequestKind::Autoplay {
                push_recent(&mut state, current.track);
            }
            promote_if_idle(&mut state);
        }
        if dropped > 0 {
            self.db.save_guild_state(&state);
            self.note_queue_len(&state);
        }
        dropped
    }

    pub async fn clear_queue(&self, guild_id: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Queue",
            &format!("Cleared queue for guild {guild_id}."),
            |s| {
                s.upcoming.clear();
            },
        )
        .await
    }

    pub async fn previous(&self, guild_id: u64, by: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Playback",
            &format!("Returned to the previous track for guild {guild_id}."),
            |s| {
                if s.recent_tracks.is_empty() {
                    return;
                }
                let prev = s.recent_tracks.remove(0);
                // 전체 반복이 이미 대기열로 돌려보냈으면 그 항목을 꺼내 쓴다. 새로 만들면 같은 곡이 둘이 된다.
                let key = prev.cache_key();
                let back = s
                    .upcoming
                    .iter()
                    .rposition(|item| item.returned && item.track.cache_key() == key)
                    .map(|index| s.upcoming.remove(index));
                if let Some(mut cur) = s.current_item.take() {
                    // 아직 다 안 나온 곡이다. 돌아온 곡이어도 새 신청 뒤로 밀지 않는다.
                    cur.repeat_lap = 0;
                    s.upcoming.insert(0, cur);
                }
                s.current_item = Some(
                    back.unwrap_or_else(|| QueueItem::new_user(prev, "(이전 곡)".into(), None)),
                );
                self.hold_current(s, Some(by));
            },
        )
        .await
    }

    /// 지금 곡이 아직 `current` 일 때만 대기열 `position` 번으로 건너뛴다. 그사이 곡이 바뀌었으면 순번이
    /// 가리키는 곡도 바뀌어서, 고르지 않은 곡으로 가지 않게 거절한다.
    pub async fn skip_to(
        &self,
        guild_id: u64,
        position: usize,
        current: Option<&str>,
        by: u64,
    ) -> Result<GuildPlayerState, String> {
        {
            let _g = self.gate.lock().await;
            let eff = self.effective_settings(guild_id);
            let mut state =
                self.db
                    .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
            if state.current_item.as_ref().map(|item| item.id.as_str()) != current {
                return Err("그사이 곡이 바뀌어서 건너뛰지 않았어요. 대기열을 보고 다시 골라 주세요.".into());
            }
            if position < 1 || position > state.upcoming.len() {
                return Err(format!(
                    "대기열에 없는 순번이에요. 1~{}번 중에서 골라 주세요.",
                    state.upcoming.len()
                ));
            }
            let passed: Vec<QueueItem> = state.upcoming.drain(0..position - 1).collect();
            // 전체 반복이면 나오던 곡, 건너뛴 곡 차례로 맨 뒤에 돌아간다. 아니면 건너뛴 곡은 버린다.
            if let Some(cur) = state.current_item.take() {
                // 재생하던 곡만 스킵으로 센다. 건너뛴 대기열 곡들은 재생된 적이 없다.
                self.record_play(guild_id, &cur, PlayOutcome::Skipped);
                let _ = self.remote.clear_item_runtime(&cur.id);
                give_back(&mut state, &cur);
                push_recent(&mut state, cur.track.clone());
            }
            for item in &passed {
                let _ = self.remote.clear_item_runtime(&item.id);
                give_back(&mut state, item);
            }
            promote_if_idle(&mut state);
            self.hold_current(&state, Some(by));
            self.db.save_guild_state(&state);
            self.log.info(
                "Queue",
                &format!("Skipped to position {position} for guild {guild_id}."),
            );
        }
        Ok(self.get_state(guild_id).await)
    }

    // ───────── 재생 제어 ─────────

    pub async fn pause(&self, guild_id: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Playback",
            &format!("Paused guild {guild_id}."),
            |s| s.is_paused = true,
        )
        .await
    }

    pub async fn resume(&self, guild_id: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Playback",
            &format!("Resumed guild {guild_id}."),
            |s| {
                s.is_paused = false;
                promote_if_idle(s);
            },
        )
        .await
    }

    pub async fn stop(&self, guild_id: u64) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Playback",
            &format!("Stopped playback for guild {guild_id}."),
            |s| {
                s.is_paused = false;
                s.current_item = None;
                s.upcoming.clear();
            },
        )
        .await
    }

    /// 곡 종료 후 다음 상태로 진행 (반복 의미론 포함).
    #[cfg(test)]
    pub async fn advance(&self, guild_id: u64) -> GuildPlayerState {
        self.advance_when(guild_id, |_| true).await.0
    }

    /// `item_id` 곡이 끝났다. **아직 그 곡이 지금 곡일 때만** 넘긴다 — 끝나는 순간 누가 넘겼으면
    /// 이미 다음 곡이라, 한 번 더 넘기면 안 나온 곡이 지나가 버린다. 넘겼으면 `true`.
    pub async fn advance_item(&self, guild_id: u64, item_id: &str) -> (GuildPlayerState, bool) {
        self.advance_when(guild_id, |s| {
            s.current_item.as_ref().is_some_and(|item| item.id == item_id)
        })
        .await
    }

    async fn advance_when(
        &self,
        guild_id: u64,
        wanted: impl FnOnce(&GuildPlayerState) -> bool,
    ) -> (GuildPlayerState, bool) {
        let mut advanced = false;
        let state = self.mutate(
            guild_id,
            "Playback",
            &format!("Advanced playback for guild {guild_id}."),
            |s| {
                if !wanted(s) {
                    return;
                }
                advanced = true;
                if s.repeat_mode != RepeatMode::Track {
                    if let Some(current) = &s.current_item {
                        self.mark_played(guild_id, current);
                        self.record_play(guild_id, current, PlayOutcome::Completed);
                        let _ = self.remote.record_recent(guild_id, current, "completed");
                        let _ = self.remote.clear_item_runtime(&current.id);
                    }
                    self.age_wait_scores(guild_id, s);
                    self.sort_scored_queue(s);
                }
                advance_unsafe(s);
            },
        )
        .await;
        (state, advanced)
    }

    #[cfg(test)]
    pub async fn skip(&self, guild_id: u64) -> GuildPlayerState {
        let current = self.get_state(guild_id).await.current_item;
        self.skip_item(guild_id, current.as_ref().map(|item| item.id.as_str()), None).await;
        self.get_state(guild_id).await
    }

    /// 지금 곡이 **아직 `expected` 일 때만** 넘긴다. 권한·투표를 판정한 뒤 곡이 바뀌었으면 아무것도 하지 않고
    /// `false` — 판정하지 않은 다음 곡이 넘어가지 않게 한다.
    /// `by` 는 넘긴 사람(못 틀어서 넘기는 것이면 `None`) — 새로 나온 곡을 다른 사람의 「바로」가 끊지 않게 적는다.
    pub async fn skip_item(&self, guild_id: u64, expected: Option<&str>, by: Option<u64>) -> bool {
        let mut skipped = false;
        // C#: Skip = Advance 와 동일 전이 (Track 반복이어도 강제 전진).
        self.mutate(
            guild_id,
            "Playback",
            &format!("Advanced playback for guild {guild_id}."),
            |s| {
                if s.current_item.as_ref().map(|item| item.id.as_str()) != expected {
                    return;
                }
                skipped = true;
                if let Some(current) = &s.current_item {
                    self.mark_played(guild_id, current);
                    self.record_play(guild_id, current, PlayOutcome::Skipped);
                    let _ = self.remote.record_recent(guild_id, current, "skipped");
                    let _ = self.remote.clear_item_runtime(&current.id);
                }
                self.age_wait_scores(guild_id, s);
                self.sort_scored_queue(s);
                if let Some(cur) = s.current_item.take() {
                    give_back(s, &cur);
                    push_recent(s, cur.track.clone());
                }
                promote_if_idle(s);
                if by.is_some() {
                    self.hold_current(s, by);
                }
            },
        )
        .await;
        skipped
    }

    #[cfg(test)]
    pub async fn set_repeat(&self, guild_id: u64, mode: RepeatMode) -> GuildPlayerState {
        self.set_repeat_by(guild_id, mode, None).await
    }

    /// 돌아온 곡은 반복을 꺼도 대기열에 남는다 — 버튼 한 번 잘못 눌러 곡을 잃지 않게. 한 번씩 나오고 끝난다.
    ///
    /// `by` 는 누가 어디서 바꿨는지. 활동 기록의 재생 조작은 사흘이면 지워져서 파일 로그에도 남긴다.
    pub async fn set_repeat_by(
        &self,
        guild_id: u64,
        mode: RepeatMode,
        by: Option<&str>,
    ) -> GuildPlayerState {
        let by = by.map(|who| format!(" by {who}")).unwrap_or_default();
        self.mutate(
            guild_id,
            "Playback",
            &format!("Repeat mode {mode:?} for guild {guild_id}{by}."),
            |s| s.repeat_mode = mode,
        )
        .await
    }

    /// 지금 곡을 반복에서 빼거나(`out`) 다시 넣는다. 재생은 그대로 이어진다.
    /// 그새 곡이 바뀌었거나 전체 반복이 아니면 아무것도 하지 않고 `false`.
    pub async fn set_repeat_out(&self, guild_id: u64, item_id: &str, out: bool) -> bool {
        let mut done = false;
        self.mutate(
            guild_id,
            "Playback",
            &format!("Current song leaves the repeat: {out} for guild {guild_id}."),
            |s| {
                if s.repeat_mode != RepeatMode::Queue {
                    return;
                }
                if let Some(cur) = s.current_item.as_mut().filter(|cur| cur.id == item_id) {
                    cur.repeat_out = out;
                    done = true;
                }
            },
        )
        .await;
        done
    }

    /* **뒤늦게 알아낸 곡 길이를 상태에 적어 넣는다.**
     *
     * 검색(`--flat-playlist`)으로 담은 곡은 길이가 안 온다. 그 상태로 두면 화면 총 시간이
     * `0:00` 이고, 웹 재생기는 **길이를 모른다는 이유로 그 곡을 건너뛴다.**
     *
     * 그런데 곡을 실제로 받고 나면 파일에서 길이를 읽을 수 있다(`cache::probe_duration`).
     * 그 값을 여기 한 번 써 넣으면 화면으로 나가는 18곳이 전부 알아서 맞아떨어진다 —
     * 내보내는 자리마다 캐시를 뒤지게 하면 그 18곳을 앞으로도 계속 맞춰야 한다.
     *
     * **이미 아는 길이는 덮지 않는다.** 우리가 잰 값보다 제공자가 준 값이 낫다.
     */
    pub async fn fill_missing_duration(
        &self,
        guild_id: u64,
        cache_key: &str,
        duration: CsTimeSpan,
    ) -> bool {
        let key = cache_key.to_string();
        let mut touched = false;
        {
            // 바꿀 게 없으면 저장도 방송도 하지 않는다 — 곡마다 헛프레임이 나간다.
            let state = self.get_state(guild_id).await;
            let needs = |item: &QueueItem| item.track.duration.is_none() && item.track.cache_key() == key;
            touched = state.current_item.as_ref().is_some_and(needs)
                || state.upcoming.iter().any(needs)
                || state.autoplay_preview.as_ref().is_some_and(needs);
        }
        if !touched {
            return false;
        }
        self.mutate(
            guild_id,
            "Playback",
            &format!("곡 길이를 뒤늦게 채웠어요 ({key}, {}초).", duration.as_secs_f64() as i64),
            |s| {
                let patch = |item: &mut QueueItem| {
                    if item.track.duration.is_none() && item.track.cache_key() == key {
                        item.track.duration = Some(duration);
                    }
                };
                if let Some(item) = s.current_item.as_mut() { patch(item); }
                for item in s.upcoming.iter_mut() { patch(item); }
                if let Some(item) = s.autoplay_preview.as_mut() { patch(item); }
            },
        )
        .await;
        true
    }

    pub async fn set_autoplay(&self, guild_id: u64, enabled: bool) -> GuildPlayerState {
        if !enabled {
            self.clear_preview(guild_id);
        }
        self.mutate(
            guild_id,
            "Playback",
            &format!("Autoplay {enabled} for guild {guild_id}."),
            |s| {
                s.autoplay_enabled = enabled;
                // 자동추천을 끄면 아직 재생 안 한 추천 곡을 큐에서 제거한다(현재 곡은 그대로).
                // 안 그러면 "껐는데 봇 추천곡이 한 곡 더 재생"되는 현상이 생긴다(2026-06-17 감사).
                if !enabled {
                    s.upcoming
                        .retain(|i| i.returned || i.request_kind != PlaybackRequestKind::Autoplay);
                }
            },
        )
        .await
    }

    pub async fn set_volume(&self, guild_id: u64, volume: i32) -> GuildPlayerState {
        let remote = self.remote.load_guild_settings(guild_id);
        let v = volume.clamp(remote.min_volume, remote.max_volume);
        self.mutate(
            guild_id,
            "Playback",
            &format!("Set effective volume for guild {guild_id} to {v}."),
            |s| {
                s.effective_volume = v;
            },
        )
        .await
    }

    /// `item_id` 곡을 어디서부터 틀지 적는다. 지금 곡이 그 곡이 아니면 적지 않고 `false` —
    /// 앞 곡의 위치로 새 곡이 중간부터 나오지 않게 한다.
    pub async fn set_start_offset_of(
        &self,
        guild_id: u64,
        item_id: &str,
        offset: CsTimeSpan,
    ) -> bool {
        let mut set = false;
        self.mutate(
            guild_id,
            "Playback",
            &format!(
                "Set resume offset {} for guild {guild_id}.",
                offset.display()
            ),
            |s| {
                if let Some(cur) = s.current_item.as_mut().filter(|cur| cur.id == item_id) {
                    cur.start_offset = offset;
                    set = true;
                }
            },
        )
        .await;
        set
    }

    pub async fn apply_configured_settings(&self, guild_id: u64) -> GuildPlayerState {
        let eff = self.effective_settings(guild_id);
        self.mutate(
            guild_id,
            "Settings",
            &format!("Applied configured settings for guild {guild_id}."),
            move |s| {
                s.effective_volume = eff.effective_volume;
            },
        )
        .await
    }

    pub async fn prune_recent_tracks<F>(&self, guild_id: u64, should_remove: F) -> GuildPlayerState
    where
        F: Fn(&TrackRef) -> bool,
    {
        self.mutate(
            guild_id,
            "Playback",
            &format!("Pruned recent tracks for guild {guild_id}."),
            |s| {
                s.recent_tracks.retain(|t| !should_remove(t));
            },
        )
        .await
    }

    // ───────── autoplay preview (휘발성) ─────────

    pub fn get_preview(&self, guild_id: u64) -> Option<QueueItem> {
        self.previews.lock().unwrap().get(&guild_id).cloned()
    }

    pub fn set_preview(&self, guild_id: u64, item: QueueItem) {
        self.previews.lock().unwrap().insert(guild_id, item);
    }

    /// 후보 묶음을 통째로 갈아 끼운다. 첫 번째가 곧 "안 고르면 나갈 곡" 이다.
    pub fn set_preview_options(&self, guild_id: u64, items: Vec<QueueItem>) {
        if let Some(first) = items.first().cloned() {
            self.previews.lock().unwrap().insert(guild_id, first);
        }
        self.preview_options
            .lock()
            .unwrap()
            .insert(guild_id, items);
    }

    pub fn preview_options(&self, guild_id: u64) -> Vec<QueueItem> {
        self.preview_options
            .lock()
            .unwrap()
            .get(&guild_id)
            .cloned()
            .unwrap_or_default()
    }

    /// 후보 중 하나를 "다음 곡" 으로 올린다. 없는 id 면 `false`.
    ///
    /// **후보 목록 자체는 그대로 둔다** — 마음이 바뀌면 다시 고를 수 있어야 한다.
    pub fn pick_preview(&self, guild_id: u64, item_id: &str) -> bool {
        let options = self.preview_options.lock().unwrap();
        let Some(found) = options
            .get(&guild_id)
            .and_then(|list| list.iter().find(|item| item.id == item_id))
            .cloned()
        else {
            return false;
        };
        drop(options);
        self.previews.lock().unwrap().insert(guild_id, found);
        true
    }

    /// `🎲 후보 다시 뽑기` 를 누른 횟수. 추천 RNG 는 **10분 슬롯**으로 도는지라
    /// 그 안에서는 입력이 하나도 안 바뀌어 같은 세 곡이 그대로 나온다. 눌렀다는 사실
    /// 자체를 입력에 섞어야 다른 답이 나온다 (`DeterministicRng::now_salted`).
    ///
    /// **저장하지 않는다.** 재시작하면 0으로 돌아가는데, 그래도 된다 — 이건 취향이
    /// 아니라 "방금 이 사람이 다시 눌렀다" 는 순간의 사실이다.
    pub fn bump_reroll_salt(&self, guild_id: u64) -> u64 {
        let mut map = self.reroll_salt.lock().unwrap();
        let slot = map.entry(guild_id).or_insert(0);
        *slot = slot.wrapping_add(1);
        *slot
    }

    pub fn reroll_salt(&self, guild_id: u64) -> u64 {
        self.reroll_salt.lock().unwrap().get(&guild_id).copied().unwrap_or(0)
    }

    pub fn clear_preview(&self, guild_id: u64) {
        self.preview_options.lock().unwrap().remove(&guild_id);
        self.previews.lock().unwrap().remove(&guild_id);
    }

    pub fn take_preview(&self, guild_id: u64) -> Option<QueueItem> {
        self.previews.lock().unwrap().remove(&guild_id)
    }

    pub fn try_begin_preview_resolve(&self, guild_id: u64) -> bool {
        self.preview_inflight.lock().unwrap().insert(guild_id)
    }

    pub fn end_preview_resolve(&self, guild_id: u64) {
        self.preview_inflight.lock().unwrap().remove(&guild_id);
    }

    /// preview 추천이 진행 중인가 (스킵 직후 ensure_autoplay 가 중복 추천 대신 이걸 기다리도록).
    pub fn is_preview_resolving(&self, guild_id: u64) -> bool {
        self.preview_inflight.lock().unwrap().contains(&guild_id)
    }

    pub fn has_preview(&self, guild_id: u64) -> bool {
        self.previews.lock().unwrap().contains_key(&guild_id)
    }

    /// 저장되지 않는 런타임 사실을 상태에 붙인다. `attach_preview` 와 같은 자리에서 돈다.
    fn attach_virtual_flag(&self, state: &mut GuildPlayerState) {
        state.virtual_playback = self
            .virtual_guilds
            .lock()
            .map(|set| set.contains(&state.guild_id))
            .unwrap_or(false);
    }

    fn attach_preview(&self, state: &mut GuildPlayerState) {
        let previews = self.previews.lock().unwrap();
        if let Some(p) = previews.get(&state.guild_id) {
            if state.upcoming.is_empty() {
                state.autoplay_preview = Some(p.clone());
            }
        }
    }

    /// 자동추천 시드 가능 여부 (C# ShouldSeedAutoplay).
    pub fn should_seed_autoplay(state: &GuildPlayerState, allow_continuation: bool) -> bool {
        if !state.autoplay_enabled || state.repeat_mode != RepeatMode::Off {
            return false;
        }
        if state
            .upcoming
            .iter()
            .any(|i| i.request_kind == PlaybackRequestKind::Autoplay)
        {
            return false;
        }
        if state.current_item.is_some() && state.upcoming.len() == 1 {
            return true;
        }
        allow_continuation && state.current_item.is_none() && state.upcoming.is_empty()
    }

    /// preview 채움 가능 여부 (C# ShouldFillAutoplayPreview).
    pub fn should_fill_preview(&self, state: &GuildPlayerState) -> bool {
        if !state.autoplay_enabled || state.repeat_mode != RepeatMode::Off {
            return false;
        }
        if !state.upcoming.is_empty() {
            return false;
        }
        !self.has_preview(state.guild_id)
    }

    /// 추천 제외 키 집합 (현재+대기열+최근).
    pub fn excluded_keys(state: &GuildPlayerState) -> HashSet<String> {
        let mut set = HashSet::new();
        if let Some(c) = &state.current_item {
            set.insert(c.track.cache_key());
        }
        for i in &state.upcoming {
            set.insert(i.track.cache_key());
        }
        for t in &state.recent_tracks {
            set.insert(t.cache_key());
        }
        set
    }

    /// autoplay 후보를 큐에 채운다 (preview 우선, 조건 재검사 포함).
    pub async fn seed_autoplay_item(
        &self,
        guild_id: u64,
        item: QueueItem,
        allow_continuation: bool,
    ) -> GuildPlayerState {
        self.mutate(
            guild_id,
            "Queue",
            &format!("Seeded autoplay candidate for guild {guild_id}."),
            move |s| {
                if Self::should_seed_autoplay(s, allow_continuation) {
                    s.upcoming.push(item);
                    promote_if_idle(s);
                }
            },
        )
        .await
    }

    /// 외부 웹이 관리자 강제 이동을 적용한다. 큰 우선순위일수록 먼저 재생된다.
    pub async fn set_manual_priority(
        &self,
        guild_id: u64,
        item_id: &str,
        priority: Option<i32>,
    ) -> Result<GuildPlayerState, String> {
        self.remote
            .set_manual_priority(guild_id, item_id, priority)
            .map_err(|error| error.to_string())?;
        Ok(self.refresh_scored_order(guild_id).await)
    }

    /// 투표/관리자 우선순위 변경 직후 정렬 결과를 영속 상태에도 반영한다.
    pub async fn refresh_scored_order(&self, guild_id: u64) -> GuildPlayerState {
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.prepare_scored_queue(&mut state);
        self.db.save_guild_state(&state);
        self.attach_preview(&mut state);
        self.attach_virtual_flag(&mut state);
        state
    }

    /// 5초 주기 재정렬 태스크용(사양서 §3.3). 순서가 실제로 바뀐 길드만 저장하고 그 사실을 알린다.
    /// 유휴 길드에서 쓰기 쿼리와 브로드캐스트가 발생하지 않아야 하므로(§5.2 H) 항상 저장하지 않는다.
    ///
    /// **주기 판단도 여기서 한다** (v3 §18.2 (3)). 500곡을 넘는 길드는 5초 tick 을 세 번 받아도
    /// 한 번만 실제로 정렬한다. 호출하는 루프가 따로 세도록 두면, 실제로 그랬듯 루프 쪽 카운터만
    /// 비어 있어도 아무도 못 알아차린 채 5000곡이 5초마다 정렬된다. 길이를 아는 곳과 주기를
    /// 정하는 곳은 같아야 한다.
    pub async fn resort_if_changed(&self, guild_id: u64) -> bool {
        self.resort_if_changed_at(guild_id, Instant::now()).await
    }

    /// `resort_if_changed` 의 시각 주입판 — 테스트가 15초를 실제로 기다리지 않게 한다.
    pub async fn resort_if_changed_at(&self, guild_id: u64, now: Instant) -> bool {
        // 차례가 아니면 **상태를 읽기도 전에** 돌아간다. 긴 대기열의 DB 읽기까지 같이 줄어든다.
        if !self.sort_due_at(guild_id, now) {
            return false;
        }
        let _g = self.gate.lock().await;
        let eff = self.effective_settings(guild_id);
        let mut state =
            self.db
                .load_guild_state(guild_id, eff.effective_volume, eff.autoplay_default);
        self.note_queue_len(&state);
        // 길이를 새로 확인한 다음에 찍는다 — 다음 차례는 방금 본 길이의 주기를 따른다.
        self.mark_sorted(guild_id, now);
        if state.upcoming.len() < 2 {
            return false; // 바꿀 순서가 없다 — 로드만 하고 끝낸다.
        }
        let before: Vec<String> = state.upcoming.iter().map(|i| i.id.clone()).collect();
        self.prepare_scored_queue(&mut state);
        let changed = state
            .upcoming
            .iter()
            .map(|i| i.id.as_str())
            .ne(before.iter().map(String::as_str));
        if changed {
            self.db.save_guild_state(&state);
        }
        changed
    }

    // ───────── 길드 설정 캐시 ─────────

    /// 이 길드의 리모컨 설정. 캐시가 비었을 때만 설정 JSON을 읽는다.
    ///
    /// 정렬 모드와 투표 점수(§10.1)가 같은 캐시에서 나오므로, 점수 하나 읽자고
    /// 정렬마다 DB를 다시 치는 일이 없다.
    pub fn cached_settings(&self, guild_id: u64) -> Arc<RemoteGuildSettings> {
        if let Some(cached) = self.settings.lock().unwrap().get(&guild_id) {
            return cached.clone();
        }
        // 설정 조회는 remote 커넥션 뮤텍스를 잡으므로 캐시 락을 놓은 뒤에 읽는다.
        let loaded = Arc::new(self.remote.load_guild_settings(guild_id));
        self.settings
            .lock()
            .unwrap()
            .insert(guild_id, loaded.clone());
        loaded
    }

    /// 길드의 정렬 모드.
    pub fn sort_mode(&self, guild_id: u64) -> QueueSortMode {
        self.cached_settings(guild_id).sort_mode
    }

    /// 웹이 서버 관리 콘솔에서 모드를 저장한 직후 호출한다. 저장은 웹이 하고 여기선 캐시만 맞춘다.
    pub fn set_sort_mode(&self, guild_id: u64, mode: QueueSortMode) {
        let mut updated = (*self.cached_settings(guild_id)).clone();
        updated.sort_mode = mode;
        self.settings
            .lock()
            .unwrap()
            .insert(guild_id, Arc::new(updated));
    }

    /// 무엇이 바뀌었는지 모를 때 쓰는 무효화. 다음 조회에서 한 번만 DB를 읽는다.
    pub fn invalidate_settings(&self, guild_id: u64) {
        self.settings.lock().unwrap().remove(&guild_id);
    }

    /// 예전 이름. 이제 설정 전체를 버린다.
    pub fn invalidate_sort_mode(&self, guild_id: u64) {
        self.invalidate_settings(guild_id);
    }

    // ───────── 대기열 길이와 재정렬 주기 (v3 §18.2) ─────────

    /// 마지막으로 확인된 대기열 길이. **쿼리를 내지 않는다.**
    /// 한 번도 상태를 읽은 적 없는 길드는 0이다(그런 길드는 정렬할 것도 없다).
    pub fn queue_len(&self, guild_id: u64) -> usize {
        self.queue_lens
            .lock()
            .unwrap()
            .get(&guild_id)
            .copied()
            .unwrap_or(0)
    }

    /// 이 길드를 얼마 주기로 재정렬해야 하는가. 500곡을 넘으면 15초로 늘어난다.
    /// 웹의 `nextSortAt`(§5 카운트다운)도 이 값을 써야 화면과 실제가 어긋나지 않는다.
    ///
    /// 경계값은 `app::queue_sort_interval_for_len` **하나만** 쓴다. 여기에 500/15초를 한 벌 더
    /// 두면 한쪽만 고쳤을 때 화면 카운트다운과 실제 주기가 조용히 갈라진다.
    pub fn sort_interval(&self, guild_id: u64) -> Duration {
        queue_sort_interval_for_len(self.queue_len(guild_id))
    }

    /// 다음 재정렬까지 남은 시간. 한 번도 안 돌았으면 0(= 지금 차례)이다.
    ///
    /// 화면 카운트다운(§5)의 `nextSortAt` 은 **이 값**으로 만들어야 한다. 길드마다 주기가
    /// 다른데 전역 "마지막 tick 시각 + 길이별 주기" 로 계산하면, tick 이 5초마다 갱신되는 통에
    /// 15초 길드의 카운트다운이 0에 닿지 못하고 계속 뒤로 밀린다.
    pub fn next_sort_in(&self, guild_id: u64, now: Instant) -> Duration {
        let Some(last) = self.last_sorted.lock().unwrap().get(&guild_id).copied() else {
            return Duration::ZERO;
        };
        self.sort_interval(guild_id)
            .saturating_sub(now.saturating_duration_since(last))
    }

    /// 지금 이 길드를 재정렬할 차례인가. 한 번도 안 돌았으면 바로 차례다.
    pub fn sort_due_at(&self, guild_id: u64, now: Instant) -> bool {
        self.next_sort_in(guild_id, now) <= SORT_DUE_SLACK
    }

    /// 이 길드를 방금 재정렬했다고 찍는다.
    fn mark_sorted(&self, guild_id: u64, now: Instant) {
        self.last_sorted.lock().unwrap().insert(guild_id, now);
    }

    /// 상태를 읽거나 저장할 때마다 길이를 적어 둔다. 여기가 유일한 갱신 지점이다.
    fn note_queue_len(&self, state: &GuildPlayerState) {
        self.queue_lens
            .lock()
            .unwrap()
            .insert(state.guild_id, state.upcoming.len());
    }

    /// 셔플 시드를 새로 뽑는다(= 다시 섞기).
    fn reseed_shuffle(&self, guild_id: u64) {
        self.shuffle_seeds
            .lock()
            .unwrap()
            .insert(guild_id, rand::random::<u64>());
    }

    /// 셔플이 켜져 있는 동안 쓸 시드. 봇 재시작 등으로 비어 있으면 즉석에서 하나 뽑는다.
    fn shuffle_seed(&self, guild_id: u64) -> u64 {
        *self
            .shuffle_seeds
            .lock()
            .unwrap()
            .entry(guild_id)
            .or_insert_with(rand::random::<u64>)
    }

    /// 점수제에서만 대기 점수를 올린다. 공평제는 대기 점수를 순서에 쓰지 않고(사양서 §3.1),
    /// 시간제는 아예 점수를 보지 않으므로 곡 경계마다 쓰기 쿼리를 낼 이유가 없다.
    fn age_wait_scores(&self, guild_id: u64, state: &GuildPlayerState) {
        if self.sort_mode(guild_id) != QueueSortMode::Score {
            return;
        }
        let targets = wait_score_targets(&state.upcoming);
        let _ = self.remote.increment_wait_scores(&targets);
    }

    /// 곡 하나가 끝났음을 신청자에게 기록한다 — 대기 점수 0 초기화 + 마지막 재생 시각 갱신.
    /// 공평제의 라운드는 이 시각으로 돌기 때문에, 빠지면 같은 사람 곡만 계속 나간다.
    fn mark_played(&self, guild_id: u64, finished: &QueueItem) {
        let Some(user_id) = finished.requested_by_user_id else {
            return;
        };
        let _ = self.remote.mark_requester_played(guild_id, user_id);
    }

    fn prepare_scored_queue(&self, state: &mut GuildPlayerState) {
        let mut items =
            Vec::with_capacity(state.upcoming.len() + usize::from(state.current_item.is_some()));
        if let Some(current) = &state.current_item {
            items.push(current.clone());
        }
        items.extend(state.upcoming.iter().cloned());
        let _ = self.remote.ensure_queue_items(state.guild_id, &items);
        self.sort_scored_queue(state);
        self.note_queue_len(state);
    }

    /// 돌아온 곡을 누가 새로 신청하면 새 신청이 그 자리를 대신한다. 둘 다 두면 바퀴마다 같은 곡이 두 번 나온다.
    /// 맨 앞으로 올려 둔 곡이었으면 그 자리도 물려받는다.
    fn replace_returned(&self, state: &mut GuildPlayerState, item: &QueueItem) {
        if item.request_kind != PlaybackRequestKind::User {
            return;
        }
        let key = item.track.cache_key();
        let (old, kept): (Vec<QueueItem>, Vec<QueueItem>) = std::mem::take(&mut state.upcoming)
            .into_iter()
            .partition(|queued| queued.returned && queued.track.cache_key() == key);
        state.upcoming = kept;
        if old.is_empty() {
            return;
        }
        let scores = self.remote.queue_scores(state.guild_id);
        let pin = old
            .iter()
            .filter_map(|queued| scores.get(&queued.id)?.manual_priority)
            .filter(|priority| *priority > 0)
            .max();
        for queued in &old {
            let _ = self.remote.clear_item_runtime(&queued.id);
        }
        if pin.is_some() {
            let _ = self.remote.ensure_queue_items(state.guild_id, std::slice::from_ref(item));
            let _ = self.remote.set_manual_priority(state.guild_id, &item.id, pin);
        }
    }

    /// 손으로 옮긴 순서를 다음 정렬에서도 지킨다. 순서는 5초마다 점수로 다시 정해지므로
    /// 저장만 해서는 곧 되돌아간다.
    ///
    /// 등록순을 새 순서대로 다시 매기고, 그래도 점수·셔플이 흩트리면 `to` 번까지를 수동 우선순위로 묶는다.
    fn keep_hand_order(&self, state: &mut GuildPlayerState, to: usize) {
        let wanted = state.upcoming.clone();
        let scores = self.remote.queue_scores(state.guild_id);
        let mut orders: Vec<i64> = wanted
            .iter()
            .filter_map(|item| scores.get(&item.id).map(|score| score.original_order))
            .collect();
        orders.sort_unstable();
        let placed: Vec<(String, i64)> =
            wanted.iter().map(|item| item.id.clone()).zip(orders).collect();
        let _ = self.remote.save_original_orders(state.guild_id, &placed);
        self.sort_scored_queue(state);
        let same = state.upcoming.iter().map(|item| &item.id).eq(wanted.iter().map(|item| &item.id));
        if !same {
            let floor = wanted[to + 1..]
                .iter()
                .filter_map(|item| scores.get(&item.id)?.manual_priority)
                .fold(0, i32::max);
            for (index, item) in wanted[..=to].iter().enumerate() {
                let priority = floor + (to - index) as i32 + 1;
                let _ = self.remote.set_manual_priority(state.guild_id, &item.id, Some(priority));
            }
        }
        state.upcoming = wanted;
    }

    fn sort_scored_queue(&self, state: &mut GuildPlayerState) {
        // 정렬 모드와 투표 점수를 **한 번에** 캐시에서 꺼낸다. 점수(§10.1)를 읽자고
        // 정렬마다 설정 JSON을 다시 파싱하면 유휴 상태의 쿼리 0회 기준(§23.2)이 깨진다.
        let settings = self.cached_settings(state.guild_id);
        // 셔플은 별도 모드가 아니라 `Fifo` + 무작위 `original_order`다(사양서 §3.3).
        // 예전처럼 여기서 조기 반환하면 셔플을 켜는 순간 랭킹·수동 우선순위가 통째로 죽었다.
        let mode = if state.shuffle_enabled {
            QueueSortMode::Fifo
        } else {
            settings.sort_mode
        };
        let points = VotePoints::from_settings(&settings);
        let mut scores = self.remote.queue_scores(state.guild_id);
        if state.shuffle_enabled {
            let seed = self.shuffle_seed(state.guild_id);
            let recent = recent_keys(&state.recent_tracks, state.upcoming.len());
            let key_of: HashMap<&str, String> = state
                .upcoming
                .iter()
                .map(|item| (item.id.as_str(), item.track.cache_key()))
                .collect();
            let laps: HashMap<&str, u32> =
                state.upcoming.iter().map(|item| (item.id.as_str(), item.repeat_lap)).collect();
            for (item_id, score) in scores.iter_mut() {
                let just_played = key_of
                    .get(item_id.as_str())
                    .is_some_and(|key| recent.contains(key));
                score.original_order =
                    shuffled_order(seed, item_id, just_played, laps.get(item_id.as_str()).copied().unwrap_or(0));
            }
        }

        // 라운드는 정렬 입력이자 화면 표시값이다. 메모리에서 계산해 두고(쿼리 0회),
        // 실제로 달라진 항목만 저장해 유휴 상태에서 쓰기 쿼리가 나가지 않게 한다.
        let persisted: HashMap<String, i32> = scores
            .iter()
            .map(|(item_id, score)| (item_id.clone(), score.round))
            .collect();
        ranking::apply_rounds(&state.upcoming, &mut scores);
        let stale: HashMap<String, i32> = scores
            .iter()
            .filter(|(item_id, score)| persisted.get(*item_id) != Some(&score.round))
            .map(|(item_id, score)| (item_id.clone(), score.round))
            .collect();
        if !stale.is_empty() {
            let _ = self.remote.save_queue_rounds(state.guild_id, &stale);
        }

        sort_queue(&mut state.upcoming, &scores, mode, &points);
    }
}

// ───────── 공용 전이 함수 ─────────

/// 전체 반복이면 끝났거나 넘긴 곡을 **곧바로 대기열 맨 뒤로** 돌려보낸다.
fn give_back(state: &mut GuildPlayerState, item: &QueueItem) {
    if state.repeat_mode != RepeatMode::Queue || item.repeat_out {
        return;
    }
    let waiting = state.upcoming.iter().map(|queued| queued.repeat_lap).min().unwrap_or(0);
    let mut back = clone_item(item);
    back.returned = true;
    back.repeat_lap = item.repeat_lap.saturating_add(1).max(waiting);
    state.upcoming.push(back);
}

/// 다시 틀 사본. id 를 새로 만들어 지난 재생의 투표·종료 신호가 이 곡에 붙지 않게 한다.
fn clone_item(item: &QueueItem) -> QueueItem {
    let mut c = item.clone();
    c.id = uuid_like();
    c.requested_at = chrono::Utc::now().to_rfc3339();
    // 옮긴 위치·재시작 때 저장한 위치는 **이번 재생**에만 쓴다. 남겨 두면 바퀴마다 그 자리부터 나온다.
    c.start_offset = CsTimeSpan::zero();
    c
}

fn promote_if_idle(state: &mut GuildPlayerState) {
    if state.current_item.is_some() || state.upcoming.is_empty() {
        return;
    }
    state.current_item = Some(state.upcoming.remove(0));
}

fn push_recent(state: &mut GuildPlayerState, track: TrackRef) {
    state.recent_tracks.insert(0, track);
    state.recent_tracks.truncate(25);
}

/// 랜덤 재생에서 "방금 튼 곡" 으로 보고 뒤로 미는 곡 수의 상한.
///
/// **대기열 반복 + 랜덤에서 방금 끝난 곡이 곧바로 다시 나왔다.** 한 바퀴가 끝나면 방금 끝난
/// 곡까지 포함해 전부 다시 섞는데, 균등하게 섞으니 그 곡이 맨 앞에 올 확률이 1/N 이다.
/// 곡이 서너 개면 네 번에 한 번꼴이라 "랜덤이 고장났다" 로 들린다. 사람이 기대하는 랜덤은
/// 수학적 균등이 아니라 **방금 들은 건 좀 있다가** 다.
const RECENT_SPREAD: usize = 3;

/// 이번에 뒤로 밀 곡들의 키. **대기열의 절반까지만** 민다 — 곡이 두 개뿐인데 둘 다 밀면
/// 미는 의미가 없고, 셋인데 셋을 밀면 순서가 그냥 고정된다.
fn recent_keys(recent: &[TrackRef], queue_len: usize) -> HashSet<String> {
    let spread = RECENT_SPREAD.min(queue_len / 2);
    recent.iter().take(spread).map(TrackRef::cache_key).collect()
}

/// 셔플 순서를 시드 하나로 재현한다. 같은 시드면 항상 같은 순서라 5초마다 재정렬해도
/// 큐가 요동치지 않고, 뒤늦게 신청된 곡도 무작위 위치에 자연스럽게 끼어든다.
///
/// `just_played` 면 **위쪽 절반 구간**으로 보낸다. 해시는 그 안에서만 순서를 정하므로, 방금 튼
/// 곡은 같은 등급(투표·수동 우선순위가 같은 곡들) 안에서 항상 뒤에 선다. 우선순위 자체를
/// 넘어서지는 않는다 — 누가 일부러 올린 곡까지 밀어내면 안 된다.
///
/// 대기열 반복은 바퀴마다 항목 ID 를 새로 만든다(`clone_item`). 그래서 이 해시 순서도 바퀴마다
/// 새로 무작위가 되고, 방금 끝난 곡이 바로 다음 자리에 오는 일이 여기서도 생겼다.
///
/// 바퀴 번호(`lap`)가 제일 윗자리다. 이번 바퀴가 다 나온 뒤에 다음 바퀴가 나온다.
fn shuffled_order(seed: u64, item_id: &str, just_played: bool, lap: u32) -> i64 {
    let mut hasher = DefaultHasher::new();
    seed.hash(&mut hasher);
    item_id.hash(&mut hasher);
    // 위에서부터 바퀴 24비트 · 방금 튼 곡 1비트 · 해시 38비트. 합이 63비트라 언제나 양수다.
    let lap = i64::from(lap.min((1 << 24) - 1)) << 39;
    lap | (i64::from(just_played) << 38) | (hasher.finish() >> 26) as i64
}

fn advance_unsafe(state: &mut GuildPlayerState) {
    if state.current_item.is_some() && state.repeat_mode == RepeatMode::Track {
        return; // Track 반복: 같은 곡 재시작.
    }
    if let Some(cur) = state.current_item.take() {
        give_back(state, &cur);
        push_recent(state, cur.track.clone());
    }
    promote_if_idle(state);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 실제 SQLite 두 개(레거시 Db + RemoteStore)를 같은 파일에 여는 운영 구성 그대로 만든다.
    pub(crate) fn temp_player(tag: &str) -> (PlayerManager, Arc<RemoteStore>, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("macham-player-{tag}-{}", uuid_like()));
        std::fs::create_dir_all(&root).unwrap();
        let db_path = root.join("musicbot.sqlite");
        let db = Arc::new(Db::open(&db_path).unwrap());
        let remote = Arc::new(RemoteStore::open(&db_path).unwrap());
        let log = Arc::new(LogService::new(root.join("logs")));
        (
            PlayerManager::new(
                db,
                remote.clone(),
                log,
                Arc::new(StdMutex::new(HashSet::new())),
            ),
            remote,
            root,
        )
    }

    pub(crate) fn cleanup(player: PlayerManager, remote: Arc<RemoteStore>, root: std::path::PathBuf) {
        drop(player);
        drop(remote);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 항목 id 를 곡 이름으로 고정해 단언문이 읽히게 한다.
    fn user_item(content_id: &str, user_id: u64) -> QueueItem {
        let mut item = QueueItem::new_user(
            TrackRef {
                provider: ProviderKind::YouTube,
                content_id: content_id.into(),
                source_url: format!("https://example.test/{content_id}"),
                title: Some(content_id.into()),
                artist: None,
                duration: None,
                variant_key: None,
                is_live: false,
            },
            format!("user-{user_id}"),
            Some(user_id),
        );
        item.id = content_id.into();
        item
    }

    #[tokio::test]
    async fn enqueue_checked_rejects_without_touching_the_queue() {
        let (player, remote, root) = temp_player("enqueue-checked");
        let guild_id = 77;
        let first = player
            .enqueue_checked(guild_id, user_item("a", 1), |_| Ok::<(), ()>(()))
            .await
            .unwrap();
        assert_eq!(first.current_item.as_ref().map(|item| item.id.as_str()), Some("a"));
        // 판정 함수는 방금 넣은 곡이 보이는 상태를 받는다 — 같은 잠금 안에서 읽었다.
        let rejected = player
            .enqueue_checked(guild_id, user_item("b", 2), |state| {
                if state.current_item.is_some() { Err("busy") } else { Ok(()) }
            })
            .await;
        assert_eq!(rejected.err(), Some("busy"));
        let state = player.get_state(guild_id).await;
        assert!(queue_ids(&state).is_empty());
        let second = player
            .enqueue_checked(guild_id, user_item("c", 2), |_| Ok::<(), ()>(()))
            .await
            .unwrap();
        assert_eq!(queue_ids(&second), vec!["c"]);
        cleanup(player, remote, root);
    }

    /// 「방금 담은 곡 빼기」 — 남의 곡은 그대로다. 지금 곡은 그 부탁으로 담은 것일 때만 멈춘다.
    #[tokio::test]
    async fn undo_takes_back_only_that_request() {
        let (player, remote, root) = temp_player("undo-request");
        for id in ["a", "b", "c", "d"] {
            player.enqueue(80, user_item(id, 1), false).await;
        }
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let undone = player.undo_request(80, &ids(&["b", "없음"]), 1).await;
        assert_eq!((undone.removed.len(), undone.stopped.is_none()), (1, true));
        let state = player.get_state(80).await;
        assert_eq!((current_id(&state), queue_ids(&state)), ("a", vec!["c", "d"]));
        // 지금 곡과 대기열에 걸친 부탁 — 남의 곡으로 넘어간다.
        let undone = player.undo_request(80, &ids(&["a", "d"]), 1).await;
        assert_eq!(undone.stopped.unwrap().id, "a");
        let state = player.get_state(80).await;
        assert_eq!((current_id(&state), queue_ids(&state)), ("c", vec![]));
        let again = player.undo_request(80, &ids(&["a", "d"]), 1).await;
        assert!(again.removed.is_empty() && again.stopped.is_none());
        assert_eq!(current_id(&player.get_state(80).await), "c");
        cleanup(player, remote, root);
    }

    #[tokio::test]
    async fn skip_item_spares_a_song_that_already_changed() {
        let (player, remote, root) = temp_player("skip-item");
        for id in ["a", "b", "c"] {
            player.enqueue(79, user_item(id, 1), false).await;
        }
        assert!(player.skip_item(79, Some("a"), None).await);
        assert_eq!(current_id(&player.get_state(79).await), "b");
        assert!(!player.skip_item(79, Some("a"), None).await, "판정한 곡은 이미 지나갔다");
        assert_eq!(current_id(&player.get_state(79).await), "b");
        cleanup(player, remote, root);
    }

    /// 음성 「바로 틀어줘」 — 대기열을 지키고, 지금 곡만 밀어낸다. 거절이면 아무것도 안 바뀐다.
    #[tokio::test]
    async fn cut_in_keeps_the_queue() {
        let (player, remote, root) = temp_player("cut-in");
        let guild_id = 78;
        for (id, user) in [("now", 1), ("a", 1), ("b", 2), ("c", 1)] {
            player.enqueue(guild_id, user_item(id, user), false).await;
        }
        player.pause(guild_id).await;
        let before = player.get_state(guild_id).await;

        let refused = player
            .cut_in(guild_id, user_item("new", 3), |_, _, _| Err::<(), _>("no"))
            .await;
        assert_eq!(refused.err(), Some("no"));
        let same = player.get_state(guild_id).await;
        assert_eq!(current_id(&same), "now");
        assert!(same.is_paused, "거절이면 일시정지도 그대로");
        assert_eq!(queue_ids(&same), queue_ids(&before));

        // 새 곡 — 대기열 순서는 그대로, 멈춰 있었으면 풀린다
        let (state, id) = player
            .cut_in(guild_id, user_item("new", 3), |_, waiting, held| {
                assert!(!waiting && !held);
                Ok::<(), ()>(())
            })
            .await
            .unwrap();
        assert_eq!((current_id(&state), id.as_str()), ("new", "new"));
        assert!(!state.is_paused);
        let mut left = queue_ids(&state);
        left.sort_unstable();
        assert_eq!(left, ["a", "b", "c"]);
        assert_eq!(state.recent_tracks.last().map(|t| t.content_id.as_str()), Some("now"));

        // 이미 대기열에 있는 곡 — 그 항목을 올리고 두 번 담지 않는다(신청자 유지)
        forget_cut(&player, guild_id);
        let mut again = user_item("b", 9);
        again.id = "other-id".into();
        let (state, id) = player
            .cut_in(guild_id, again, |_, waiting, _| {
                assert!(waiting);
                Ok::<(), ()>(())
            })
            .await
            .unwrap();
        assert_eq!((current_id(&state), id.as_str()), ("b", "b"));
        assert_eq!(state.current_item.as_ref().unwrap().requested_by_user_id, Some(2));
        let mut left = queue_ids(&state);
        left.sort_unstable();
        assert_eq!(left, ["a", "c"]);

        // 전체 반복이면 밀려난 곡은 대기열 맨 뒤로 간다
        player.set_repeat(guild_id, RepeatMode::Queue).await;
        forget_cut(&player, guild_id);
        let (state, _) = player
            .cut_in(guild_id, user_item("z", 3), |_, _, _| Ok::<(), ()>(()))
            .await
            .unwrap();
        assert_eq!(names(&state).last().map(String::as_str), Some("b*"));
        cleanup(player, remote, root);
    }

    /// 대기열을 곡 이름으로. 돌아온 곡은 뒤에 `*` 를 붙인다.
    pub(crate) fn names(state: &GuildPlayerState) -> Vec<String> {
        let mark = |item: &QueueItem| if item.returned { "*" } else { "" };
        state.upcoming.iter().map(|item| format!("{}{}", item.track.content_id, mark(item))).collect()
    }

    pub(crate) fn now(state: &GuildPlayerState) -> &str {
        state.current_item.as_ref().map(|item| item.track.content_id.as_str()).unwrap_or("")
    }

    pub(crate) fn now_id(state: &GuildPlayerState) -> String {
        state.current_item.as_ref().map(|item| item.id.clone()).unwrap_or_default()
    }

    /// 항목 id 는 DB 전체에서 하나뿐이라 길드 번호를 붙인다.
    pub(crate) fn ask(guild_id: u64, name: &str, user_id: u64) -> QueueItem {
        QueueItem { id: format!("{guild_id}-{name}"), ..user_item(name, user_id) }
    }

    pub(crate) async fn repeating(player: &PlayerManager, guild_id: u64, ids: &[&str]) {
        for id in ids {
            player.enqueue(guild_id, ask(guild_id, id, 1), false).await;
        }
        player.set_repeat(guild_id, RepeatMode::Queue).await;
    }

    /// 같은 DB 를 새로 연다 — 봇이 재시작한 것과 같다.
    fn restarted(player: &PlayerManager, root: &std::path::Path) -> PlayerManager {
        PlayerManager::new(
            Arc::new(Db::open(&root.join("musicbot.sqlite")).unwrap()),
            Arc::new(RemoteStore::open(&root.join("musicbot.sqlite")).unwrap()),
            player.log.clone(),
            Arc::new(StdMutex::new(HashSet::new())),
        )
    }

    /// 끝난 곡도 넘긴 곡도 그 자리에서 대기열 맨 뒤로 간다. 다음 재생은 처음부터다.
    #[tokio::test]
    async fn a_finished_or_skipped_song_goes_straight_to_the_end() {
        let (player, remote, root) = temp_player("repeat-end");
        for mode in [QueueSortMode::Score, QueueSortMode::Fifo, QueueSortMode::Fair] {
            let guild_id = 80 + mode as u64;
            player.set_sort_mode(guild_id, mode);
            repeating(&player, guild_id, &["a", "b", "c"]).await;
            let current = now_id(&player.get_state(guild_id).await);
            player.set_start_offset_of(guild_id, &current, CsTimeSpan::from_secs_f64(50.0)).await;
            let state = player.advance(guild_id).await;
            assert_eq!((now(&state), names(&state)), ("b", vec!["c".to_string(), "a*".into()]), "{mode:?}");
            assert_eq!(state.upcoming[1].start_offset.as_secs_f64(), 0.0);
            let state = player.skip(guild_id).await;
            assert_eq!((now(&state), names(&state)), ("c", vec!["a*".to_string(), "b*".into()]), "{mode:?}");
            // 다시 정렬해도(5초마다) 그대로다. 두 바퀴를 더 돌아도 순서와 곡 수가 같다.
            let mut order = Vec::new();
            for _ in 0..6 {
                player.resort_if_changed_at(guild_id, Instant::now() + Duration::from_secs(60)).await;
                let state = player.advance(guild_id).await;
                assert_eq!(state.upcoming.len(), 2);
                order.push(now(&state).to_string());
            }
            assert_eq!(order, ["a", "b", "c", "a", "b", "c"], "{mode:?}");
        }
        cleanup(player, remote, root);
    }

    /// 새 신청은 돌아온 곡보다 앞, 먼저 담은 신청보다 뒤. 세 정렬 방식과 셔플에서 다 같다.
    #[tokio::test]
    async fn new_requests_go_ahead_of_returned_songs() {
        let (player, remote, root) = temp_player("repeat-new");
        for (index, (mode, shuffle)) in [
            (QueueSortMode::Score, false),
            (QueueSortMode::Fifo, false),
            (QueueSortMode::Fair, false),
            (QueueSortMode::Score, true),
        ]
        .into_iter()
        .enumerate()
        {
            let guild_id = 90 + index as u64;
            player.set_sort_mode(guild_id, mode);
            repeating(&player, guild_id, &["a", "b", "c"]).await;
            player.set_shuffle(guild_id, shuffle).await;
            for _ in 0..3 {
                player.advance(guild_id).await; // 대기열에는 돌아온 곡만 남는다
            }
            // 같은 사람(1)이 담아도, 다른 사람(2)이 담아도 앞이다.
            player.enqueue(guild_id, ask(guild_id, "x", 1), false).await;
            let state = player.enqueue(guild_id, ask(guild_id, "y", 2), false).await;
            let list = names(&state);
            let mut fresh = list[..2].to_vec();
            // 셔플과 공평제는 새 신청끼리의 순서를 자기 규칙으로 정한다.
            if shuffle || mode == QueueSortMode::Fair {
                fresh.sort();
            }
            assert_eq!(fresh, ["x", "y"], "{mode:?} 셔플 {shuffle}: {list:?}");
            assert!(list[2..].iter().all(|name| name.ends_with('*')), "{list:?}");
        }
        cleanup(player, remote, root);
    }

    /// 돌아온 곡과 같은 곡을 새로 신청하면 하나로 합쳐 앞으로 온다. 맨 앞으로 올려 둔 자리는 물려받는다.
    #[tokio::test]
    async fn asking_for_a_returned_song_moves_it_up_instead_of_doubling_it() {
        let (player, remote, root) = temp_player("repeat-merge");
        let guild_id = 100;
        repeating(&player, guild_id, &["a", "b", "c"]).await;
        player.advance(guild_id).await;
        player.advance(guild_id).await; // 지금 c · a* b*
        let again = |name: &str, id: &str| QueueItem { id: id.into(), ..user_item(name, 2) };
        let state = player
            .enqueue_checked(guild_id, again("b", "b2"), |_| Ok::<(), ()>(()))
            .await
            .unwrap();
        assert_eq!(names(&state), ["b", "a*"]);
        let pinned = state.upcoming[1].id.clone();
        player.set_manual_priority(guild_id, &pinned, Some(1_000_000)).await.unwrap();
        let state = player.enqueue(guild_id, again("a", "a2"), false).await;
        assert_eq!(names(&state), ["a", "b"]);
        cleanup(player, remote, root);
    }

    /// 손으로 옮긴 순서와 맨 앞으로 올린 곡은 돌아온 곡이어도 지킨다. 다시 정렬해도, 새 신청이 와도.
    #[tokio::test]
    async fn an_order_changed_by_hand_is_kept() {
        let (player, remote, root) = temp_player("repeat-move");
        for (index, shuffle) in [false, true].into_iter().enumerate() {
            let guild_id = 110 + index as u64;
            repeating(&player, guild_id, &["a", "b", "c"]).await;
            player.advance(guild_id).await;
            player.advance(guild_id).await; // 지금 c · 돌아온 곡 둘
            player.enqueue(guild_id, ask(guild_id, "x", 1), false).await;
            player.enqueue(guild_id, ask(guild_id, "y", 2), false).await;
            let before = player.set_shuffle(guild_id, shuffle).await;
            let mut wanted = names(&before);
            let moved = wanted.remove(3);
            assert!(moved.ends_with('*'));
            wanted.insert(1, moved);
            let state = player.move_item(guild_id, 3, 1).await.unwrap();
            assert_eq!(names(&state), wanted);
            let later = Instant::now() + Duration::from_secs(60);
            player.resort_if_changed_at(guild_id, later).await;
            assert_eq!(names(&player.get_state(guild_id).await), wanted, "셔플 {shuffle}");
        }
        // 점수가 순서를 흔드는 대기열에서도 옮긴 자리가 남는다.
        let guild_id = 112;
        player.set_sort_mode(guild_id, QueueSortMode::Score);
        for id in ["now", "a", "b", "c"] {
            player.enqueue(guild_id, ask(guild_id, id, 1), false).await;
        }
        remote.increment_wait_scores(&["112-a".to_string(), "112-a".to_string()]).unwrap();
        player.move_item(guild_id, 2, 0).await.unwrap();
        assert_eq!(names(&player.get_state(guild_id).await), ["c", "a", "b"]);
        cleanup(player, remote, root);
    }

    /// 돌아온 곡은 보이는 대로 번호로도 ✕ 로도 빠지고, 뺀 곡은 다시 안 온다.
    #[tokio::test]
    async fn a_removed_song_never_comes_back() {
        let (player, remote, root) = temp_player("repeat-remove");
        let guild_id = 120;
        repeating(&player, guild_id, &["a", "b", "c", "d"]).await;
        player.advance(guild_id).await;
        let state = player.advance(guild_id).await; // 지금 c · d a* b*
        assert_eq!(names(&state), ["d", "a*", "b*"]);
        assert!(player.remove_upcoming(guild_id, 3).await.is_err());
        assert_eq!(names(&player.remove_upcoming(guild_id, 1).await.unwrap()), ["d", "b*"]);
        let listed = state.upcoming[2].id.clone();
        assert!(matches!(player.cancel_by_id(guild_id, &listed, 1).await, CancelOutcome::RemovedUpcoming(_)));
        assert!(matches!(player.cancel_by_id(guild_id, &listed, 1).await, CancelOutcome::NotFound));
        let mut played = Vec::new();
        for _ in 0..4 {
            played.push(now(&player.advance(guild_id).await).to_string());
        }
        assert_eq!(played, ["d", "c", "d", "c"]);
        // 나오는 곡을 취소하면 꺼지고 돌아오지도 않는다. 비우면 지금 곡만 남아 혼자 돈다.
        let current = now_id(&player.get_state(guild_id).await);
        assert!(matches!(player.cancel_by_id(guild_id, &current, 1).await, CancelOutcome::SkippedCurrent(_)));
        assert_eq!(now(&player.advance(guild_id).await), "d");
        player.enqueue(guild_id, ask(guild_id, "e", 1), false).await;
        player.advance(guild_id).await;
        assert!(player.clear_queue(guild_id).await.upcoming.is_empty());
        for _ in 0..3 {
            let state = player.advance(guild_id).await;
            assert_eq!((now(&state), state.upcoming.len()), ("e", 0));
        }
        cleanup(player, remote, root);
    }

    /// 지금 곡만 반복에서 뺀다 — 재생은 이어지고 끝나면 안 온다. 다시 넣을 수도 있다.
    #[tokio::test]
    async fn the_current_song_can_leave_the_repeat() {
        let (player, remote, root) = temp_player("repeat-out");
        let guild_id = 121;
        repeating(&player, guild_id, &["a", "b"]).await;
        assert!(!player.set_repeat_out(guild_id, "121-b", true).await, "지금 곡이 아니다");
        assert!(player.set_repeat_out(guild_id, "121-a", true).await);
        assert_eq!(now(&player.get_state(guild_id).await), "a");
        let state = player.advance(guild_id).await;
        assert_eq!((now(&state), state.upcoming.len()), ("b", 0));
        let id = now_id(&state);
        assert!(player.set_repeat_out(guild_id, &id, true).await);
        assert!(player.set_repeat_out(guild_id, &id, false).await);
        let state = player.skip(guild_id).await;
        assert_eq!(now(&state), "b", "다시 넣었으니 혼자 돈다");
        assert!(player.set_repeat_out(guild_id, &now_id(&state), true).await);
        assert_eq!(now(&player.advance(guild_id).await), "");
        player.set_repeat(guild_id, RepeatMode::Off).await;
        let state = player.enqueue(guild_id, ask(guild_id, "z", 1), false).await;
        assert!(!player.set_repeat_out(guild_id, &now_id(&state), true).await, "전체 반복이 아니다");
        cleanup(player, remote, root);
    }

    /// 반복을 꺼도 돌아온 곡은 남아 한 번씩 나오고 끝난다. 한 곡 반복은 대기열을 건드리지 않는다.
    #[tokio::test]
    async fn turning_the_repeat_off_keeps_returned_songs_for_one_more_play() {
        let (player, remote, root) = temp_player("repeat-off");
        let guild_id = 122;
        repeating(&player, guild_id, &["a", "b", "c"]).await;
        player.advance(guild_id).await;
        player.advance(guild_id).await; // 지금 c · a* b*
        let state = player.set_repeat(guild_id, RepeatMode::Track).await;
        assert_eq!(names(&state), ["a*", "b*"]);
        let state = player.advance(guild_id).await;
        assert_eq!((now(&state), names(&state)), ("c", vec!["a*".to_string(), "b*".into()]));
        player.set_repeat(guild_id, RepeatMode::Off).await;
        player.set_autoplay(guild_id, true).await;
        player.set_autoplay(guild_id, false).await;
        let mut played = Vec::new();
        for _ in 0..3 {
            played.push(now(&player.advance(guild_id).await).to_string());
        }
        assert_eq!(played, ["a", "b", ""]);
        cleanup(player, remote, root);
    }

    /// 자동 재생이 고른 곡도 돌아온다. 자동 재생을 꺼도 이미 돌아온 곡은 안 지운다. 반복 중에는 새로 안 고른다.
    #[tokio::test]
    async fn returned_autoplay_songs_survive_turning_autoplay_off() {
        let (player, remote, root) = temp_player("repeat-autoplay");
        let guild_id = 123;
        player.enqueue(guild_id, QueueItem::new_autoplay(user_item("auto", 1).track), false).await;
        player.enqueue(guild_id, ask(guild_id, "a", 1), false).await;
        player.set_repeat(guild_id, RepeatMode::Queue).await;
        player.set_autoplay(guild_id, true).await;
        let state = player.advance(guild_id).await;
        assert_eq!((now(&state), names(&state)), ("a", vec!["auto*".to_string()]));
        assert!(!PlayerManager::should_seed_autoplay(&state, true) && !player.should_fill_preview(&state));
        assert_eq!(names(&player.set_autoplay(guild_id, false).await), ["auto*"]);
        cleanup(player, remote, root);
    }

    /// 끝나는 순간에 누가 넘겨도 한 번만 넘어가고 한 번만 돌아온다. 어느 쪽이 먼저여도 같다.
    #[tokio::test]
    async fn an_end_that_overlaps_a_skip_returns_the_song_once() {
        let (player, remote, root) = temp_player("repeat-race");
        for (guild_id, end_first) in [(124, true), (125, false)] {
            repeating(&player, guild_id, &["a", "b", "c"]).await;
            let id = now_id(&player.get_state(guild_id).await);
            if end_first {
                assert!(player.advance_item(guild_id, &id).await.1);
                assert!(!player.skip_item(guild_id, Some(&id), None).await);
            } else {
                assert!(player.skip_item(guild_id, Some(&id), None).await);
                assert!(!player.advance_item(guild_id, &id).await.1);
            }
            let state = player.get_state(guild_id).await;
            assert_eq!((now(&state), names(&state)), ("b", vec!["c".to_string(), "a*".into()]));
        }
        // 정말 동시에 와도 그렇다. 혼자 도는 곡은 항목이 새로 만들어져 끝 신호가 두 번 먹지 않는다.
        let id = now_id(&player.get_state(124).await);
        let (end, skip) = tokio::join!(player.advance_item(124, &id), player.skip_item(124, Some(&id), None));
        assert!(end.1 ^ skip);
        let state = player.get_state(124).await;
        assert_eq!((now(&state), names(&state)), ("c", vec!["a*".to_string(), "b*".into()]));
        // 한 곡 반복에서 끝나면 같은 항목이 그대로 남는다.
        player.set_repeat(124, RepeatMode::Track).await;
        let id = now_id(&state);
        assert!(player.advance_item(124, &id).await.1);
        assert_eq!(now_id(&player.get_state(124).await), id);
        cleanup(player, remote, root);
    }

    /// `/이전곡` 은 돌아온 그 곡을 꺼내 쓴다 — 둘로 늘지 않고, 끊긴 곡은 바로 다음이다.
    #[tokio::test]
    async fn going_back_does_not_double_the_song() {
        let (player, remote, root) = temp_player("repeat-previous");
        let guild_id = 126;
        repeating(&player, guild_id, &["a", "b", "c"]).await;
        player.advance(guild_id).await;
        let state = player.previous(guild_id, 1).await;
        assert_eq!((now(&state), names(&state)), ("a", vec!["b".to_string(), "c".into()]));
        let state = player.advance(guild_id).await;
        assert_eq!((now(&state), names(&state)), ("b", vec!["c".to_string(), "a*".into()]));
        // 돌아온 곡이 나오다 끊겨도 새 신청 뒤로 밀리지 않는다.
        player.advance(guild_id).await;
        let state = player.advance(guild_id).await;
        assert_eq!((now(&state), names(&state)), ("a", vec!["b*".to_string(), "c*".into()]));
        player.enqueue(guild_id, ask(guild_id, "x", 1), false).await;
        let state = player.previous(guild_id, 1).await;
        assert_eq!((now(&state), names(&state)), ("c", vec!["a*".to_string(), "x".into(), "b*".into()]));
        cleanup(player, remote, root);
    }

    /// 여러 곡 건너뛰기와 `/바로재생` 도 곡을 잃지 않는다.
    #[tokio::test]
    async fn jumping_ahead_sends_the_passed_songs_to_the_end() {
        let (player, remote, root) = temp_player("repeat-jump");
        let guild_id = 127;
        repeating(&player, guild_id, &["a", "b", "c", "d"]).await;
        let current = now_id(&player.get_state(guild_id).await);
        let state = player.skip_to(guild_id, 3, Some(&current), 1).await.unwrap();
        let want: Vec<String> = ["a*", "b*", "c*"].map(String::from).to_vec();
        assert_eq!((now(&state), names(&state)), ("d", want));
        let state = player.play_now(guild_id, user_item("now", 2)).await;
        let want: Vec<String> = ["a*", "b*", "c*", "d*"].map(String::from).to_vec();
        assert_eq!((now(&state), names(&state)), ("now", want.clone()));
        let again = QueueItem { id: "again".into(), ..user_item("now", 2) };
        let state = player.play_now(guild_id, again).await;
        assert_eq!((now(&state), names(&state)), ("now", want), "나오던 곡을 다시 불러도 둘이 되지 않는다");
        cleanup(player, remote, root);
    }

    /// 셔플 + 전체 반복에서도 한 바퀴에 모든 곡이 정확히 한 번씩 나온다 — 굶는 곡이 없다.
    #[tokio::test]
    async fn a_shuffled_repeat_plays_every_song_once_per_lap() {
        let (player, remote, root) = temp_player("repeat-lap");
        let guild_id = 128;
        repeating(&player, guild_id, &["a", "b", "c", "d", "e"]).await;
        player.set_shuffle(guild_id, true).await;
        let mut orders = HashSet::new();
        let mut lap = vec![now(&player.get_state(guild_id).await).to_string()];
        for step in 0..99 {
            lap.push(now(&player.advance(guild_id).await).to_string());
            if lap.len() == 5 {
                orders.insert(lap.join(""));
                lap.sort();
                assert_eq!(lap, ["a", "b", "c", "d", "e"], "{step}");
                lap.clear();
            }
        }
        assert!(orders.len() > 3, "바퀴마다 다시 섞는다: {orders:?}");
        cleanup(player, remote, root);
    }

    /// 옛 버전이 숨겨 둔 목록은 순서대로 대기열 끝에 한 번만 붙는다. 저장 전에 몇 번을 재시작해도 같다.
    #[tokio::test]
    async fn the_old_hidden_list_moves_into_the_queue_once() {
        let (player, remote, root) = temp_player("repeat-migrate");
        let guild_id = 129;
        repeating(&player, guild_id, &["now", "a"]).await;
        let hide = |mode: &str| {
            let mut old = [user_item("old1", 1), user_item("old2", 2)];
            old[0].start_offset = CsTimeSpan::from_secs_f64(12535.0);
            let db = rusqlite::Connection::open(root.join("musicbot.sqlite")).unwrap();
            db.execute(
                "UPDATE guild_states SET cycle_history_json = ?1, repeat_mode = ?2",
                rusqlite::params![serde_json::to_string(&old).unwrap(), mode],
            )
            .unwrap();
        };
        let hidden = || -> String {
            let db = rusqlite::Connection::open(root.join("musicbot.sqlite")).unwrap();
            db.query_row("SELECT cycle_history_json FROM guild_states", [], |row| row.get(0)).unwrap()
        };
        hide("Queue");
        let want = ["a", "old1*", "old2*"];
        for _ in 0..2 {
            let again = restarted(&player, &root);
            assert_eq!(names(&again.get_state(guild_id).await), want);
        }
        let again = restarted(&player, &root);
        let current = now_id(&again.get_state(guild_id).await);
        assert!(again.set_start_offset_of(guild_id, &current, CsTimeSpan::from_secs_f64(33.0)).await); // 여기서 저장된다
        assert_eq!(hidden(), "[]");
        // 저장 뒤에 옛 목록이 다시 나타나도(되돌렸다 다시 올린 경우) 같은 항목은 안 겹친다.
        hide("Queue");
        let last = restarted(&player, &root);
        let state = last.get_state(guild_id).await;
        assert_eq!(names(&state), want);
        assert_eq!(state.upcoming[1].start_offset.as_secs_f64(), 0.0);
        assert_eq!(state.current_item.as_ref().unwrap().start_offset.as_secs_f64(), 33.0, "지금 곡은 이어서");
        let mut played = Vec::new();
        for _ in 0..4 {
            played.push(now(&last.advance(guild_id).await).to_string());
        }
        assert_eq!(played, ["a", "old1", "old2", "now"]);
        drop((again, last));

        // 전체 반복이 아니면 옛 버전도 안 쓰던 찌꺼기다. 갑자기 틀지 않는다.
        player.clear_queue(guild_id).await;
        hide("Off");
        assert!(restarted(&player, &root).get_state(guild_id).await.upcoming.is_empty());
        cleanup(player, remote, root);
    }

    /// v5.02 는 새 칸을 모른다. 저장된 곡을 그 모양으로 읽어도 깨지지 않고, 새 신청에는 새 칸이 없다.
    #[test]
    fn saved_items_stay_readable_by_the_old_version() {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        #[allow(dead_code)]
        struct Old {
            id: String,
            track: TrackRef,
            requested_by_display: String,
            request_kind: PlaybackRequestKind,
            requested_at: String,
            start_offset: CsTimeSpan,
        }
        let plain = serde_json::to_string(&user_item("a", 1)).unwrap();
        assert!(!plain.contains("repeat") && !plain.contains("returned"));
        let back = QueueItem { returned: true, repeat_lap: 3, repeat_out: true, ..user_item("a", 1) };
        let saved = serde_json::to_string(&back).unwrap();
        assert_eq!(serde_json::from_str::<Old>(&saved).unwrap().id, "a");
        assert_eq!(serde_json::from_str::<QueueItem>(&saved).unwrap().repeat_lap, 3);
    }

    /// 마지막 「바로」가 오래전인 것처럼.
    fn forget_cut(player: &PlayerManager, guild_id: u64) {
        if let Some(cut) = player.last_cut.lock().unwrap().get_mut(&guild_id) {
            cut.2 = Instant::now().checked_sub(CUT_HOLD).unwrap();
        }
    }

    /// 거의 동시에 온 「바로」 두 건 — 먼저 튼 곡은 끊기지 않고, 뒤의 곡은 정렬 방식·고정한 곡과 상관없이 맨 앞이다.
    #[tokio::test]
    async fn a_second_cut_in_waits_at_the_front() {
        let (player, remote, root) = temp_player("cut-twice");
        let guild_id = 80;
        for (id, user) in [("now", 1), ("a", 1), ("b", 2)] {
            player.enqueue(guild_id, user_item(id, user), false).await;
        }
        player.set_manual_priority(guild_id, "b", Some(1_000_000)).await.unwrap();
        let cut = async |id: &str, user: u64| {
            let mut waited = false;
            let (state, item) = player
                .cut_in(guild_id, user_item(id, user), |_, _, held| {
                    waited = held;
                    Ok::<(), ()>(())
                })
                .await
                .unwrap();
            (state, item, waited)
        };
        cut("first", 3).await;
        let (state, item, waited) = cut("second", 4).await;
        assert!(waited);
        assert_eq!((current_id(&state), item.as_str()), ("first", "second"));
        assert_eq!(queue_ids(&state), ["second", "b", "a"]);
        assert!(state.recent_tracks.iter().all(|track| track.content_id != "first"), "넘긴 곡으로 남기지 않는다");
        // 다시 읽고 정렬해도 그대로다
        assert_eq!(queue_ids(&player.refresh_scored_order(guild_id).await), ["second", "b", "a"]);

        // 같은 사람이 다시 부르면 바로 바꾼다
        let (state, _, waited) = cut("again", 3).await;
        assert!(!waited);
        assert_eq!(current_id(&state), "again");
        assert_eq!(queue_ids(&state), ["second", "b", "a"]);

        // 몇 초가 지나면 다른 사람도 바로 튼다
        forget_cut(&player, guild_id);
        let (state, _, waited) = cut("later", 4).await;
        assert!(!waited);
        assert_eq!(current_id(&state), "later");

        // 방금 튼 곡이 이미 넘어갔으면 지킬 것이 없다
        player.skip(guild_id).await;
        assert!(!cut("next", 5).await.2);

        // `/바로재생` 으로 튼 곡도 똑같이 지킨다
        player.play_now(guild_id, user_item("slash", 6)).await;
        let (state, _, waited) = cut("voice", 7).await;
        assert!(waited);
        assert_eq!((current_id(&state), queue_ids(&state)), ("slash", vec!["voice"]));
        assert!(!cut("mine", 6).await.2, "같은 사람은 바로 바꾼다");
        cleanup(player, remote, root);
    }

    /// 전체 반복 — 맨 앞에 두는 「바로」가 돌아온 곡이어도 하나로 앞에 서고, 다른 돌아온 곡의 차례는 그대로다.
    #[tokio::test]
    async fn waiting_at_the_front_keeps_the_repeat_order() {
        let (player, remote, root) = temp_player("cut-repeat");
        let guild_id = 81;
        repeating(&player, guild_id, &["a", "b", "c", "d"]).await;
        let current = now_id(&player.get_state(guild_id).await);
        assert!(player.skip_item(guild_id, Some(&current), Some(1)).await);
        let again = QueueItem { id: "81-again".into(), ..ask(guild_id, "a", 2) };
        let (state, _) = player.cut_in(guild_id, again, |_, _, held| if held { Ok(()) } else { Err(()) }).await.unwrap();
        assert_eq!((now(&state), names(&state)), ("b", vec!["a*".to_string(), "c".into(), "d".into()]));
        let mut order = Vec::new();
        for _ in 0..5 {
            order.push(now(&player.advance(guild_id).await).to_string());
        }
        assert_eq!(order, ["a", "c", "d", "b", "a"]);
        assert_eq!(player.get_state(guild_id).await.upcoming.len(), 3, "곡이 늘거나 줄지 않는다");
        cleanup(player, remote, root);
    }

    /// 대기열에서 빼려던 곡이 그사이 지금 곡이 됐으면 나오던 노래를 끄지 않는다.
    #[tokio::test]
    async fn removing_from_the_queue_never_stops_the_current_song() {
        let (player, remote, root) = temp_player("remove-queued");
        for id in ["now", "a"] {
            player.enqueue(82, user_item(id, 1), false).await;
        }
        assert_eq!(player.remove_queued(82, "now").await, None);
        assert_eq!(current_id(&player.get_state(82).await), "now");
        assert!(player.remove_queued(82, "a").await.is_some());
        assert!(player.get_state(82).await.upcoming.is_empty());
        cleanup(player, remote, root);
    }

    fn queue_ids(state: &GuildPlayerState) -> Vec<&str> {
        state.upcoming.iter().map(|item| item.id.as_str()).collect()
    }

    fn current_id(state: &GuildPlayerState) -> &str {
        state
            .current_item
            .as_ref()
            .map(|item| item.id.as_str())
            .unwrap_or("")
    }

    /// 민수(1) 3곡 뒤에 지훈(2) 1곡. 공평제·점수제 테스트가 공유하는 시나리오.
    async fn seed_two_requesters(player: &PlayerManager, guild_id: u64) {
        for content_id in ["민수1", "민수2", "민수3"] {
            player.enqueue(guild_id, user_item(content_id, 1), false).await;
        }
        player.enqueue(guild_id, user_item("지훈1", 2), false).await;
    }

    /// 공평제 라운드가 실제로 돈다 — 민수 곡이 하나 끝나면 아직 한 곡도 못 튼 지훈이 먼저 나간다.
    /// `mark_requester_played` 가 빠지면 민수 곡만 끝까지 나가므로 이 테스트가 잡아낸다.
    #[tokio::test]
    async fn fair_mode_rotates_requesters_after_each_song() {
        let (player, remote, root) = temp_player("fair");
        let guild_id = 1;
        player.set_sort_mode(guild_id, QueueSortMode::Fair);
        seed_two_requesters(&player, guild_id).await;

        let state = player.get_state(guild_id).await;
        assert_eq!(current_id(&state), "민수1");
        // 이미 1라운드가 적용된다: 민수의 2번째 곡(민수3)은 지훈의 1번째 곡 뒤로 밀린다.
        // 아직 아무도 재생을 끝내지 않아 같은 라운드끼리는 등록순이다.
        assert_eq!(queue_ids(&state), vec!["민수2", "지훈1", "민수3"]);

        let state = player.advance(guild_id).await;
        assert_eq!(
            current_id(&state),
            "지훈1",
            "끝난 곡의 신청자를 기록하지 않으면 라운드가 영원히 안 돈다"
        );
        assert_eq!(queue_ids(&state), vec!["민수2", "민수3"]);

        // 지훈도 한 곡 받았으니 다시 민수 차례.
        let state = player.advance(guild_id).await;
        assert_eq!(current_id(&state), "민수2");

        /* 공평제는 대기 점수를 순서에 쓰지 않으므로 곡 경계마다 점수를 올리지 않는다.
         *
         * **셀 것이 있는지부터 확인한다.** `all()` 은 빈 map 에서도 참이라, 점수 행이 통째로
         * 안 만들어져도(=`ensure_queue_items` 가 죽어도) 이 단언은 초록불이었다. 아무것도
         * 없는 것과 전부 0인 것은 다른 이야기인데 `all()` 하나로는 구분이 안 된다.
         *
         * 지금 남아 있어야 할 행은 둘이다 — 지금 곡(민수2)과 대기열에 남은 민수3.
         * 끝난 곡(민수1·지훈1)의 행은 넘어갈 때 `clear_item_runtime` 이 지운다. */
        let scores = remote.queue_scores(guild_id);
        assert_eq!(
            scores.len(),
            2,
            "지금 곡과 남은 대기열의 점수 행이 있어야 한다 — 있는 것: {:?}",
            scores.keys().collect::<Vec<_>>()
        );
        assert!(scores.contains_key("민수2") && scores.contains_key("민수3"));
        assert!(scores.values().all(|score| score.wait_score == 0));
        cleanup(player, remote, root);
    }

    /// "누구의 몇 번째 곡" 표시값이 정렬과 같은 계산에서 나와 응답 JSON까지 도달한다.
    #[tokio::test]
    async fn rounds_land_in_the_score_rows() {
        let (player, remote, root) = temp_player("rounds");
        let guild_id = 1;
        player.set_sort_mode(guild_id, QueueSortMode::Fair);
        seed_two_requesters(&player, guild_id).await;

        let scores = remote.queue_scores(guild_id);
        assert_eq!(scores["민수2"].round, 0);
        assert_eq!(scores["민수3"].round, 1);
        assert_eq!(scores["지훈1"].round, 0);
        cleanup(player, remote, root);
    }

    /// 점수제는 기존 동작 유지 — 곡 경계마다 요청자별 맨 위 한 곡이 나이를 먹는다.
    #[tokio::test]
    async fn score_mode_still_ages_the_top_item_per_requester() {
        let (player, remote, root) = temp_player("score");
        let guild_id = 1;
        player.set_sort_mode(guild_id, QueueSortMode::Score);
        seed_two_requesters(&player, guild_id).await;

        player.advance(guild_id).await;
        let scores = remote.queue_scores(guild_id);
        assert_eq!(scores["민수2"].wait_score, 1);
        assert_eq!(scores["지훈1"].wait_score, 1);
        assert_eq!(scores["민수3"].wait_score, 0, "요청자당 한 곡만 나이를 먹는다");
        cleanup(player, remote, root);
    }

    /// 셔플을 켜도 랭킹이 죽지 않는다 — 예전에는 `sort_scored_queue` 가 조기 반환해
    /// 수동 우선순위(관리자 강제 이동)까지 무시됐다.
    /// **회귀 가드: 대기열 반복 + 랜덤에서 방금 끝난 곡이 곧바로 다시 나오면 안 된다.**
    ///
    /// 한 바퀴가 끝나면 방금 곡까지 포함해 다시 섞는데, 균등하게 섞으면 그 곡이 맨 앞에 올
    /// 확률이 1/N 이다. 곡이 셋이면 세 번에 한 번이다. 그래서 바퀴 경계를 여러 번 넘기면서
    /// 매번 확인한다 — 한 번만 보면 운으로 통과한다.
    ///
    /// 두 갈래를 다 본다. 곡이 자연히 끝나는 길(`advance`)과 사람이 넘기는 길(`skip`) —
    /// 바퀴를 새로 만드는 코드가 두 곳에 따로 있어서, 한쪽만 고치면 다른 쪽에서 그대로 난다.
    #[tokio::test]
    async fn shuffled_queue_repeat_never_replays_the_song_that_just_ended() {
        for (label, use_skip) in [("advance", false), ("skip", true)] {
            let (player, remote, root) = temp_player(&format!("shuffle-repeat-{label}"));
            let guild_id = 1;
            for content_id in ["a", "b", "c"] {
                player.enqueue(guild_id, user_item(content_id, 1), false).await;
            }
            player.set_repeat(guild_id, RepeatMode::Queue).await;
            player.set_shuffle(guild_id, true).await;

            let mut previous = player
                .get_state(guild_id)
                .await
                .current_item
                .map(|item| item.track.cache_key());
            // 곡 셋이면 3번에 한 바퀴. 60번이면 경계를 스무 번 넘는다 — 1/3 확률이 스무 번
            // 다 피해 갈 확률은 (2/3)^20 ≈ 0.03% 라, 고친 게 풀리면 여기서 거의 확실히 걸린다.
            for step in 0..60 {
                let state = if use_skip {
                    player.skip(guild_id).await
                } else {
                    player.advance(guild_id).await
                };
                let now = state.current_item.map(|item| item.track.cache_key());
                assert!(now.is_some(), "{label} {step}: 대기열 반복인데 재생이 끊겼다");
                assert_ne!(
                    now, previous,
                    "{label} {step}: 방금 끝난 곡이 곧바로 다시 나왔다"
                );
                previous = now;
            }
            cleanup(player, remote, root);
        }
    }

    /// **한 곡 건너 다시 나오는 것도 막는다.** 곡이 여섯이면 방금 끝난 곡은 적어도 두 곡이
    /// 지나야 다시 나와야 한다.
    ///
    /// 끝난 곡은 맨 뒤 바퀴로 가므로 바로 다음에는 안 나온다. 그 다음 자리부터는
    /// 셔플 정렬(`shuffled_order`)이 정하는데, 대기열 반복은 바퀴마다 항목 ID 를 새로 만들어서
    /// 그 순서가 매번 새로 무작위다. 거기서 방금 곡을 뒤로 미는 것이 이 테스트가 지키는 것이다.
    #[tokio::test]
    async fn shuffled_queue_repeat_spaces_out_the_song_that_just_ended() {
        let (player, remote, root) = temp_player("shuffle-spread");
        let guild_id = 1;
        for content_id in ["a", "b", "c", "d", "e", "f"] {
            player.enqueue(guild_id, user_item(content_id, 1), false).await;
        }
        player.set_repeat(guild_id, RepeatMode::Queue).await;
        player.set_shuffle(guild_id, true).await;

        let mut history: Vec<String> = player
            .get_state(guild_id)
            .await
            .current_item
            .map(|item| item.track.cache_key())
            .into_iter()
            .collect();
        // 여섯 곡 × 20바퀴. 경계에서 한 곡 건너 다시 나올 확률이 바퀴마다 있으므로 여러 번 본다.
        for step in 0..120 {
            let now = player
                .advance(guild_id)
                .await
                .current_item
                .map(|item| item.track.cache_key())
                .expect("대기열 반복인데 재생이 끊겼다");
            let window: Vec<&String> = history.iter().rev().take(2).collect();
            assert!(
                !window.contains(&&now),
                "{step}: '{now}' 가 두 곡 안에 다시 나왔다 (직전 {window:?})"
            );
            history.push(now);
        }
        cleanup(player, remote, root);
    }

    #[tokio::test]
    async fn shuffle_keeps_manual_priority_on_top_and_is_stable() {
        let (player, remote, root) = temp_player("shuffle");
        let guild_id = 1;
        for content_id in ["a", "b", "c", "d", "e"] {
            player.enqueue(guild_id, user_item(content_id, 1), false).await;
        }
        player.set_shuffle(guild_id, true).await;
        player
            .set_manual_priority(guild_id, "e", Some(1))
            .await
            .unwrap();

        let state = player.get_state(guild_id).await;
        assert_eq!(state.upcoming.first().map(|item| item.id.as_str()), Some("e"));
        // 셔플 순서는 시드로 재현되므로 5초마다 재정렬해도 큐가 요동치지 않는다.
        let again = player.get_state(guild_id).await;
        assert_eq!(queue_ids(&state), queue_ids(&again));
        cleanup(player, remote, root);
    }

    /// 자동재생으로 나간 곡은 우리 차트(v3 §15.2b)에 오르지 않는다.
    ///
    /// 판정이 시작되는 곳이 여기(`advance`)라서, 이벤트를 쏘는 지점부터 차트 숫자까지
    /// 한 번은 끝까지 이어 봐야 한다. 여기가 틀리면 차트가 조용히
    /// "자동재생이 많이 튼 곡" 목록이 되는데, 화면만 봐서는 절대 눈치챌 수 없다.
    #[tokio::test]
    async fn autoplay_playback_never_reaches_our_chart() {
        use crate::stats::{ChartKind, ChartWindow};

        let (player, remote, root) = temp_player("stats");
        let log = Arc::new(LogService::new(root.join("logs")));
        let stats = Stats::open(&root.join("musicbot-stats.sqlite"), log).expect("통계 DB 열기");
        player.attach_stats(stats.clone());
        let guild_id = 1;
        // 재생 순서를 등록순으로 못 박는다 — 아래 기다리기가 "제일 마지막 이벤트"에 기대기 때문이다.
        player.set_sort_mode(guild_id, QueueSortMode::Fifo);

        /* **곡을 서로 다르게 둔다.**
         *
         * 예전에는 자동재생 항목이 사람 곡과 같은 `TrackRef` 를 들고 있었다. 차트는 곡(cache_key)
         * 단위라 애초에 오를 수 있는 줄이 하나뿐이었고, 그래서 `chart.len() == 1` 은 무엇을 세든
         * 참이었다 — 자동재생이 순위에 그대로 섞여 들어와도 초록불이 켜졌다는 뜻이다.
         * 곡을 갈라 두면 "자동재생만으로 나간 곡"이 차트에 나타나는지로 판정이 갈린다. */
        let human = user_item("사람곡", 7);
        let human_key = human.track.cache_key();
        let mut auto = QueueItem::new_autoplay(user_item("자동곡", 7).track);
        auto.id = "자동곡항목".into();
        let auto_key = auto.track.cache_key();
        /* 자동재생으로도 나가고 사람도 신청한 곡 하나.
         *
         * 차트는 `plays_user > 0` 인 줄만 주기 때문에, 자동재생 재생이 **세지긴 센다**는 것은
         * 사람 재생이 한 번이라도 있는 곡에서만 눈으로 확인할 수 있다. */
        let mut both_auto = QueueItem::new_autoplay(user_item("둘다곡", 7).track);
        both_auto.id = "둘다곡자동".into();
        let both = user_item("둘다곡", 7);
        let both_key = both.track.cache_key();

        player.enqueue(guild_id, human, false).await;
        player.enqueue(guild_id, auto, false).await;
        player.enqueue(guild_id, both_auto, false).await;
        player.enqueue(guild_id, both, false).await;
        for _ in 0..4 {
            player.advance(guild_id).await;
        }

        // 통계 쓰기는 배치라서 바로 보이지 않는다 — 재생 경로를 안 막는 대가다.
        let chart = wait_for_chart_row(&stats, guild_id, &both_key).await;
        assert_eq!(
            chart.len(),
            2,
            "사람이 신청한 곡만 차트에 오른다 — 오른 것: {:?}",
            chart.iter().map(|row| &row.cache_key).collect::<Vec<_>>()
        );
        assert!(
            chart.iter().all(|row| row.cache_key != auto_key),
            "자동재생으로만 나간 곡은 차트에 아예 없어야 한다"
        );
        let human_row = chart
            .iter()
            .find(|row| row.cache_key == human_key)
            .expect("사람이 신청한 곡은 차트에 있다");
        assert_eq!(human_row.plays_user, 1);
        assert_eq!(human_row.plays_autoplay, 0);
        let both_row = chart
            .iter()
            .find(|row| row.cache_key == both_key)
            .expect("둘 다 나간 곡도 차트에 있다");
        assert_eq!(both_row.plays_user, 1, "사람이 신청한 재생만 순위에 든다");
        assert_eq!(both_row.plays_autoplay, 1, "자동재생도 세긴 세되 순위에는 안 쓴다");
        cleanup(player, remote, root);
    }

    /// 재생 통계를 남기는 지점이 정말 다 걸려 있는지 — **끝까지 재생**과 **중간에 잘림** 두 갈래를
    /// 한 번에 본다. §22.5 의 비율 막대(`끝까지 75% · 스킵 20%`)는 두 숫자가 다 들어와야 말이 된다.
    ///
    /// `/바로재생` 은 지금 나가던 곡을 잘라 내는데 예전에는 아무것도 안 남겼다. 그러면
    /// 바로재생만 쓰는 사람은 `skipped` 가 영원히 0이라 막대가 "전부 끝까지 들었다"로 보인다.
    #[tokio::test]
    async fn finished_and_interrupted_songs_both_reach_the_stats() {
        let (player, remote, root) = temp_player("playstats");
        let log = Arc::new(LogService::new(root.join("logs")));
        let stats = Stats::open(&root.join("musicbot-stats.sqlite"), log).expect("통계 DB 열기");
        player.attach_stats(stats.clone());
        let (guild_id, user) = (1u64, 7u64);

        player.enqueue(guild_id, user_item("첫곡", user), false).await;
        player.advance(guild_id).await; // 첫곡 — 끝까지 재생
        player.enqueue(guild_id, user_item("둘째곡", user), false).await;
        player.play_now(guild_id, user_item("셋째곡", user)).await; // 둘째곡 — 잘림

        let seen = wait_for_user(&stats, guild_id, user, |s| s.played + s.skipped >= 2).await;
        assert_eq!(seen.played, 1, "끝까지 재생된 곡");
        assert_eq!(seen.skipped, 1, "바로재생으로 잘린 곡도 스킵으로 남는다");
        cleanup(player, remote, root);
    }

    /// 설정 캐시는 **TTL 이 없다.** 무효화하지 않으면 봇을 재시작할 때까지 옛 값이 산다.
    ///
    /// 실제로 그래서 사고가 났다. 콘솔에서 투표 점수를 바꿔도 대기열은 옛 점수로 정렬됐다 —
    /// 저장 라우트가 `set_sort_mode` 로 정렬 모드만 갈아 끼웠는데, 그 함수는 캐시본을
    /// clone 해서 다시 넣기 때문에 **나머지 필드의 낡은 값을 오히려 되살려 놓는다.**
    /// 화면은 새 계산식을 보여 주는데 순서는 다른, 제일 나쁜 어긋남이었다.
    #[test]
    fn settings_cache_must_be_dropped_to_see_a_save() {
        let (player, remote, root) = temp_player("settingscache");
        let guild_id = 1u64;

        let mut settings = remote.load_guild_settings(guild_id);
        settings.like_points = 1;
        remote.save_guild_settings(&settings).unwrap();
        assert_eq!(player.cached_settings(guild_id).like_points, 1);

        // 콘솔에서 저장한 상황.
        let mut changed = remote.load_guild_settings(guild_id);
        changed.like_points = 5;
        remote.save_guild_settings(&changed).unwrap();

        // 무효화 전에는 저장한 값이 안 보인다 — 캐시가 살아 있기 때문이다.
        assert_eq!(
            player.cached_settings(guild_id).like_points,
            1,
            "캐시는 저장을 스스로 알아채지 못한다"
        );

        // 정렬 모드만 갈아 끼우는 방식으로는 안 풀린다. 이게 예전 버그의 모양이다.
        player.set_sort_mode(guild_id, QueueSortMode::Fair);
        assert_eq!(
            player.cached_settings(guild_id).like_points,
            1,
            "set_sort_mode 는 낡은 값을 되살린다 — 저장 직후에 쓰면 안 된다"
        );

        player.invalidate_settings(guild_id);
        assert_eq!(player.cached_settings(guild_id).like_points, 5);
        cleanup(player, remote, root);
    }

    /// 담은 곡은 **큐에 넣는 그 자리에서** 세야 한다 (§22.3).
    ///
    /// 예전에는 웹 라우트에서만 세서, 디스코드 슬래시 명령으로 신청한 곡이 하나도 안 잡혔다.
    /// 웹을 안 쓰는 사람은 `담은 곡` 이 영원히 0곡이었다. 자동 재생이 채운 곡은 누구의
    /// 신청도 아니므로 세면 안 되고, 한 번에 담기는 따로 갈려야 한다.
    #[tokio::test]
    async fn queueing_counts_no_matter_which_door_it_came_through() {
        let (player, remote, root) = temp_player("queuestats");
        let log = Arc::new(LogService::new(root.join("logs")));
        let stats = Stats::open(&root.join("musicbot-stats.sqlite"), log).expect("통계 DB 열기");
        player.attach_stats(stats.clone());
        let (guild_id, user) = (1u64, 7u64);

        // 디스코드 명령이든 웹이든 결국 이 함수 하나를 지난다.
        player.enqueue(guild_id, user_item("한곡씩", user), false).await;
        player.enqueue_bulk(guild_id, user_item("한번에1", user), false).await;
        player.enqueue_bulk(guild_id, user_item("한번에2", user), false).await;
        // 자동 재생이 채운 곡은 남의 기록에 얹히면 안 된다.
        let mut auto = user_item("자동", user);
        auto.request_kind = PlaybackRequestKind::Autoplay;
        auto.requested_by_user_id = None;
        player.enqueue(guild_id, auto, false).await;

        let seen = wait_for_user(&stats, guild_id, user, |s| {
            s.queued_single + s.queued_bulk >= 3
        })
        .await;
        assert_eq!(seen.queued_single, 1, "한 곡씩 담은 것");
        assert_eq!(seen.queued_bulk, 2, "한 번에 담은 것");
        cleanup(player, remote, root);
    }

    /// 배치 쓰기가 조건을 만족할 때까지 기다린다. 고정 sleep 은 느리거나 불안정해서 폴링한다.
    async fn wait_for_user(
        stats: &Arc<Stats>,
        guild_id: u64,
        user_id: u64,
        done: impl Fn(&crate::stats::UserStats) -> bool,
    ) -> crate::stats::UserStats {
        for _ in 0..50 {
            let seen = stats.user_stats(guild_id, user_id);
            if done(&seen) {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("사람 통계가 5초 안에 반영되지 않았다");
    }

    /// 그 곡의 줄이 차트에 뜰 때까지 기다렸다가 **그때의 차트 전체**를 준다.
    /// 고정 sleep 은 느리거나 불안정해서 폴링한다.
    ///
    /// **"없어야 할 곡이 없다" 를 경주 없이 단언하려고 이 모양이다.** 통계 기록기는 한 줄로 서서
    /// 순서대로 쓰므로(단일 writer + FIFO 대기줄), **제일 마지막에 던진 재생**이 보이면 그 앞의
    /// 것들은 이미 다 반영돼 있다. 아직 안 써진 곡을 "차트에 없다"고 읽는 헛초록불이 안 생긴다.
    async fn wait_for_chart_row(
        stats: &Arc<Stats>,
        guild_id: u64,
        cache_key: &str,
    ) -> Vec<crate::stats::ChartRow> {
        use crate::stats::{ChartKind, ChartWindow};
        for _ in 0..50 {
            let chart = stats.chart(guild_id, ChartKind::Plays, ChartWindow::All, 2, 10);
            if chart.iter().any(|row| row.cache_key == cache_key) {
                return chart;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("'{cache_key}' 재생 통계가 5초 안에 반영되지 않았다");
    }

    /// 대기열이 500곡을 넘으면 재정렬 주기가 15초로 늘어난다(v3 §18.2 (3)).
    ///
    /// **재정렬 루프가 실제로 부르는 함수(`resort_if_changed`)로 검사한다.** 예전 테스트는
    /// 아무도 안 부르는 `due_for_resort(tick)` 만 확인해서, 실행 경로가 통째로 5초로
    /// 돌고 있는데도 초록불이 켜져 있었다. 여기가 다시 갈라지면 이 테스트가 먼저 깨져야 한다.
    #[tokio::test]
    async fn long_queues_actually_resort_on_the_slow_period() {
        let (player, remote, root) = temp_player("interval");
        let base = crate::app::QUEUE_SORT_INTERVAL;
        let long = crate::app::QUEUE_SORT_INTERVAL_LONG;

        // 아직 아무것도 안 본 길드는 정렬할 것도 없으니 기본 주기다.
        assert_eq!(player.queue_len(1), 0);
        assert_eq!(player.sort_interval(1), base);

        player.enqueue(1, user_item("한곡", 1), false).await;
        assert_eq!(player.queue_len(1), 0, "현재 곡으로 올라갔으니 대기열은 비었다");
        player.enqueue(1, user_item("두곡", 1), false).await;
        assert_eq!(player.queue_len(1), 1);
        assert_eq!(player.sort_interval(1), base);

        // 짧은 대기열은 5초 tick 마다 매번 차례다.
        let t0 = Instant::now();
        assert!(player.sort_due_at(1, t0), "한 번도 안 돌았으면 바로 차례다");
        player.resort_if_changed_at(1, t0).await;
        assert!(!player.sort_due_at(1, t0), "방금 돌았으면 차례가 아니다");
        assert!(player.sort_due_at(1, t0 + base));
        /* 안쪽 관문은 바깥(재정렬 루프)보다 느슨해야 한다 — 더 빡빡하면 루프가 통과시킨 tick 을
         * 여기서 되돌려 15초가 20초가 된다.
         *
         * **아래 250 은 `app.rs` 의 값을 손으로 베낀 숫자다. 참조가 아니다.**
         * 바깥 관문은 `app.rs` 의 `queue_sort_due_at` 안에 `millis - 250` 이라는 리터럴로 박혀
         * 있는데, 그 함수도 그 숫자도 `app` 모듈 바깥에서는 안 보인다(비공개 `fn` + 리터럴).
         * 그래서 여기서 이름으로 부를 방법이 지금은 없다 — 저쪽이 바뀌면 이 테스트는 조용히
         * 옛 숫자를 지킨다. 제대로 묶으려면 `app.rs` 에서 그 250 을 `pub(crate) const` 로 빼내
         * 양쪽이 같은 이름을 보게 해야 한다(동작은 안 바뀐다). 이번 변경은 `player/` 안쪽만
         * 손대기로 되어 있어 남겨 둔다. */
        /* **`app.rs` 의 값을 직접 참조한다.** 예전에는 여기 `250` 이 리터럴로 적혀
         * 있어서, `app.rs` 를 고쳐도 이 테스트는 옛 숫자를 계속 지켰다. 경고 문구가
         * 말하는 "두 관문이 싸우는" 상황을 정작 못 잡는 셈이었다. */
        assert!(
            SORT_DUE_SLACK
                >= Duration::from_millis(crate::app::QUEUE_SORT_EARLY_SLACK_MS as u64),
            "화면 관문(SORT_DUE_SLACK={SORT_DUE_SLACK:?})이 app.rs 의 여유({}ms)보다 좁으면              두 관문이 서로 싸운다",
            crate::app::QUEUE_SORT_EARLY_SLACK_MS
        );

        // 500곡을 실제로 넣으면 테스트가 느려지기만 하니 길이만 밀어 넣는다.
        player
            .queue_lens
            .lock()
            .unwrap()
            .insert(1, crate::app::QUEUE_SORT_LONG_THRESHOLD + 1);
        assert_eq!(player.sort_interval(1), long);

        let t1 = t0 + long;
        assert!(player.sort_due_at(1, t1));
        // 카운트다운(§5)이 읽어야 하는 값 — 길드마다 다르고, 실제로 0까지 줄어든다.
        assert_eq!(player.next_sort_in(1, t1), Duration::ZERO);
        player.resort_if_changed_at(1, t1).await;
        // 재정렬은 DB 에서 진짜 길이를 다시 읽어 캐시를 고쳐 놓는다(그래서 아무도 안 알려 줘도
        // 주기가 저절로 맞는다). 테스트에서는 "여전히 501곡" 이라는 상황을 다시 만들어 준다.
        player
            .queue_lens
            .lock()
            .unwrap()
            .insert(1, crate::app::QUEUE_SORT_LONG_THRESHOLD + 1);
        assert_eq!(player.next_sort_in(1, t1), long, "방금 돌았으니 한 주기가 통째로 남는다");
        assert_eq!(player.next_sort_in(1, t1 + base), long - base);
        // 5초 tick 이 두 번 더 와도 실제 정렬은 건너뛴다.
        assert!(!player.resort_if_changed_at(1, t1 + base).await);
        assert!(!player.sort_due_at(1, t1 + base));
        assert!(!player.sort_due_at(1, t1 + base * 2));
        // 3틱째는 여유(SORT_DUE_SLACK) 안에 들어와서 이번에 같이 돈다.
        assert!(player.sort_due_at(1, t1 + base * 3));

        // 대기열이 다시 짧아지면 곧바로 5초로 돌아온다.
        player.queue_lens.lock().unwrap().insert(1, 3);
        assert_eq!(player.sort_interval(1), base);
        assert!(player.sort_due_at(1, t1 + base));
        cleanup(player, remote, root);
    }

    /// 정렬 모드 캐시가 비어 있으면 DB에서 한 번 읽고, 웹이 바꾸면 즉시 반영된다.
    #[tokio::test]
    async fn sort_mode_cache_reads_db_once_then_follows_the_web() {
        let (player, remote, root) = temp_player("mode");
        let guild_id = 1;
        let mut settings = remote.load_guild_settings(guild_id);
        settings.sort_mode = QueueSortMode::Fair;
        remote.save_guild_settings(&settings).unwrap();

        assert_eq!(player.sort_mode(guild_id), QueueSortMode::Fair);
        player.set_sort_mode(guild_id, QueueSortMode::Fifo);
        assert_eq!(player.sort_mode(guild_id), QueueSortMode::Fifo);
        player.invalidate_sort_mode(guild_id);
        assert_eq!(player.sort_mode(guild_id), QueueSortMode::Fair);
        cleanup(player, remote, root);
    }

    /* **"자동 재생 켜짐 + 트는 곡 없음" 은 눌러앉으면 안 되는 상태다.**
     *
     * 이 판정이 거짓을 돌려주면 `sync_guild` 의 빈 갈래가 곡을 안 채우고 그냥 돌아간다.
     * 그러면 `/부르기` 로 봇을 불러도 조용하고, 사용자는 "불렀는데 재생이 안 된다" 로
     * 읽는다 — 운영 로그에서 `/부르기` 11번 중 5번이 실제로 그 상태였다(2026-09-12).
     */
    fn empty_state(autoplay: bool) -> GuildPlayerState {
        GuildPlayerState {
            autoplay_enabled: autoplay,
            ..Default::default()
        }
    }

    #[test]
    fn an_idle_guild_with_autoplay_on_must_be_refilled() {
        assert!(
            PlayerManager::should_seed_autoplay(&empty_state(true), true),
            "자동 재생이 켜져 있고 트는 곡이 없으면 반드시 채워야 한다"
        );
    }

    /// 꺼져 있으면 건드리지 않는다 — 끈 사람의 뜻을 뒤집으면 안 된다.
    #[test]
    fn autoplay_off_stays_silent() {
        assert!(!PlayerManager::should_seed_autoplay(&empty_state(false), false));
        assert!(!PlayerManager::should_seed_autoplay(&empty_state(false), true));
    }

    /* **한 곡 반복·대기열 반복 중에는 채우지 않는다.**
     * 반복은 "이것만 계속" 이라는 뜻이라, 거기에 추천을 밀어 넣으면 반복이 깨진다. */
    #[test]
    fn repeat_wins_over_autoplay() {
        for mode in [RepeatMode::Track, RepeatMode::Queue] {
            let state = GuildPlayerState {
                autoplay_enabled: true,
                repeat_mode: mode,
                ..Default::default()
            };
            assert!(
                !PlayerManager::should_seed_autoplay(&state, true),
                "{mode:?} 반복 중에 추천을 밀어 넣으면 안 된다"
            );
        }
    }
}
