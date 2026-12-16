//! 사람별 발화 자르기 — 20ms 틱마다 들어오는 16 kHz mono PCM 을 사람마다 모아 한 발화로 끊는다.
//!
//! 원본: discord-voice-assistant `bot/src/voice.rs` `Receiver::on_tick`(에너지·길이 VAD). 기준값도 같다 —
//! 600ms 동안 말이 없으면 끝, 400ms 보다 짧거나 평균 진폭 120 보다 작으면 버린다. 길이 상한만
//! 명령용으로 10초로 줄였다(「헤이 음악봇 ○○ 틀어줘」는 1.5~5초다).
//!
//! **권한 없는 사람은 여기 들어오지도 않는다** — 부르는 쪽이 틱에서 먼저 거른다(받아쓰기 전에).
//! 디스코드·songbird 와 무관한 순수 구조체라 그대로 시험한다.

use std::collections::HashMap;

/// 16 kHz mono — 1ms 에 16 표본.
pub const SAMPLES_PER_MS: u64 = 16;

#[derive(Debug, Clone, Copy)]
pub struct SegmentConfig {
    pub silence_ms: u64,
    pub min_utterance_ms: u64,
    pub max_utterance_ms: u64,
    pub min_level: u64,
}

impl Default for SegmentConfig {
    fn default() -> Self {
        Self {
            silence_ms: 600,
            min_utterance_ms: 400,
            max_utterance_ms: 10_000,
            min_level: 120,
        }
    }
}

/// 다 모인 발화.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utterance {
    pub user_id: u64,
    pub pcm: Vec<i16>,
    /// 말이 끝난 뒤 지나간 틱 수(무음 판정 대기). 발화 끝 시각을 거꾸로 셀 때 쓴다.
    pub trailing_silence_ticks: u32,
}

/// 버린 이유 — 통계만 센다(내용은 남기지 않는다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    Short,
    Quiet,
}

#[derive(Debug)]
struct Segment {
    user_id: u64,
    pcm: Vec<i16>,
    abs_sum: u64,
    silence_ticks: u32,
}

#[derive(Debug, Default)]
pub struct Segmenter {
    config: SegmentConfig,
    segments: HashMap<u32, Segment>,
}

impl Segmenter {
    pub fn new(config: SegmentConfig) -> Self {
        Self {
            config,
            segments: HashMap::new(),
        }
    }

    /// 한 틱. `speaking` 은 이번 틱에 소리가 온 (SSRC, 사용자, PCM) — 이미 허용된 사람만.
    /// 끝난 발화와 버린 조각의 이유를 돌려준다.
    pub fn tick<'a>(
        &mut self,
        speaking: impl IntoIterator<Item = (u32, u64, &'a [i16])>,
    ) -> (Vec<Utterance>, Vec<Dropped>) {
        let mut finished = Vec::new();
        let mut heard: Vec<u32> = Vec::new();
        let max_samples = self.config.max_utterance_ms * SAMPLES_PER_MS;
        for (ssrc, user_id, pcm) in speaking {
            heard.push(ssrc);
            if pcm.is_empty() {
                continue;
            }
            let segment = self.segments.entry(ssrc).or_insert_with(|| Segment {
                user_id,
                pcm: Vec::with_capacity(16_000 * 4),
                abs_sum: 0,
                silence_ticks: 0,
            });
            // SSRC 가 다른 사람에게 다시 붙었으면 이전 조각은 버린다(섞이지 않게).
            if segment.user_id != user_id {
                *segment = Segment {
                    user_id,
                    pcm: Vec::with_capacity(16_000 * 4),
                    abs_sum: 0,
                    silence_ticks: 0,
                };
            }
            segment.pcm.extend_from_slice(pcm);
            segment.abs_sum += pcm.iter().map(|x| x.unsigned_abs() as u64).sum::<u64>();
            segment.silence_ticks = 0;
            if segment.pcm.len() as u64 >= max_samples {
                finished.push(self.segments.remove(&ssrc).unwrap());
            }
        }
        let need = (self.config.silence_ms / 20).max(1) as u32;
        let quiet: Vec<u32> = self
            .segments
            .keys()
            .filter(|ssrc| !heard.contains(ssrc))
            .copied()
            .collect();
        for ssrc in quiet {
            let segment = self.segments.get_mut(&ssrc).unwrap();
            segment.silence_ticks += 1;
            if segment.silence_ticks >= need {
                finished.push(self.segments.remove(&ssrc).unwrap());
            }
        }
        let mut done = Vec::new();
        let mut dropped = Vec::new();
        for segment in finished {
            let samples = segment.pcm.len() as u64;
            let level = if samples > 0 {
                segment.abs_sum / samples
            } else {
                0
            };
            if samples < self.config.min_utterance_ms * SAMPLES_PER_MS {
                dropped.push(Dropped::Short);
            } else if level < self.config.min_level {
                dropped.push(Dropped::Quiet);
            } else {
                done.push(Utterance {
                    user_id: segment.user_id,
                    pcm: segment.pcm,
                    trailing_silence_ticks: segment.silence_ticks,
                });
            }
        }
        (done, dropped)
    }

    /// 이 사람의 모으던 조각을 버린다(퇴장·권한 철회).
    pub fn forget_user(&mut self, user_id: u64) {
        self.segments
            .retain(|_, segment| segment.user_id != user_id);
    }

    /// 전부 버린다(끄기·채널 이동).
    pub fn clear(&mut self) {
        self.segments.clear();
    }

    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.segments.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(level: i16) -> Vec<i16> {
        vec![level; 320] // 20ms
    }

    fn feed(seg: &mut Segmenter, ssrc: u32, user: u64, level: i16, ticks: usize) -> Vec<Utterance> {
        let pcm = frame(level);
        let mut out = vec![];
        for _ in 0..ticks {
            out.extend(seg.tick([(ssrc, user, pcm.as_slice())]).0);
        }
        out
    }

    fn silence(seg: &mut Segmenter, ticks: usize) -> (Vec<Utterance>, Vec<Dropped>) {
        let (mut done, mut dropped) = (vec![], vec![]);
        for _ in 0..ticks {
            let (d, x) = seg.tick(std::iter::empty());
            done.extend(d);
            dropped.extend(x);
        }
        (done, dropped)
    }

    #[test]
    fn ends_after_600ms_of_silence() {
        let mut seg = Segmenter::new(SegmentConfig::default());
        assert!(feed(&mut seg, 1, 10, 1000, 50).is_empty()); // 1초
        let (done, _) = silence(&mut seg, 29);
        assert!(done.is_empty(), "580ms 는 아직");
        let (done, _) = silence(&mut seg, 1);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].user_id, 10);
        assert_eq!(done[0].pcm.len(), 50 * 320);
        assert_eq!(done[0].trailing_silence_ticks, 30);
        assert_eq!(seg.pending(), 0);
    }

    #[test]
    fn drops_short_and_quiet() {
        let mut seg = Segmenter::new(SegmentConfig::default());
        feed(&mut seg, 1, 10, 1000, 10); // 200ms
        let (done, dropped) = silence(&mut seg, 30);
        assert!(done.is_empty());
        assert_eq!(dropped, vec![Dropped::Short]);
        feed(&mut seg, 1, 10, 50, 50); // 작은 소리 1초
        let (done, dropped) = silence(&mut seg, 30);
        assert!(done.is_empty());
        assert_eq!(dropped, vec![Dropped::Quiet]);
    }

    #[test]
    fn cuts_at_max_length() {
        let mut seg = Segmenter::new(SegmentConfig::default());
        let done = feed(&mut seg, 1, 10, 1000, 500); // 10초
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].pcm.len(), 500 * 320);
    }

    #[test]
    fn speakers_are_separate_and_forgettable() {
        let mut seg = Segmenter::new(SegmentConfig::default());
        let (a, b) = (frame(1000), frame(1000));
        for _ in 0..30 {
            seg.tick([(1, 10, a.as_slice()), (2, 20, b.as_slice())]);
        }
        assert_eq!(seg.pending(), 2);
        seg.forget_user(20);
        assert_eq!(seg.pending(), 1);
        let (done, _) = silence(&mut seg, 30);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].user_id, 10);
    }

    #[test]
    fn reassigned_ssrc_does_not_mix_people() {
        let mut seg = Segmenter::new(SegmentConfig::default());
        feed(&mut seg, 1, 10, 1000, 30);
        feed(&mut seg, 1, 20, 1000, 30);
        let (done, _) = silence(&mut seg, 30);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].user_id, 20);
        assert_eq!(done[0].pcm.len(), 30 * 320);
    }
}
