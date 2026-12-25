use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const TRANSCRIPT_LIMIT: usize = 50;
pub const TOGGLE_GAP: Duration = Duration::from_millis(700);
pub const QUIET_HOLD: Duration = Duration::from_millis(700);
/// Room silence stays below this. The slider at the far left still ends a phrase on it.
pub const SILENCE_FLOOR: f32 = 0.01;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    #[default]
    Wake,
    Cooldown,
}

pub const DEFAULT_MODEL: &str = "zipformer_ctc";
/// One recognizer. Two threads is the memory ceiling for this shortcut tool.
pub const MAX_ASR_THREADS: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceSettings {
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default = "default_wake")]
    pub wake: String,
    #[serde(default = "default_max_chars")]
    pub max_chars: u32,
    #[serde(default)]
    pub mode: MatchMode,
    /// Directory name under `data/setting/voice-model`.
    #[serde(default = "default_model")]
    pub model: String,
    /// Threads inside one recognizer. This is not the backend worker pool.
    #[serde(default = "default_threads")]
    pub threads: u32,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            volume: default_volume(),
            wake: default_wake(),
            max_chars: default_max_chars(),
            mode: MatchMode::Wake,
            model: default_model(),
            threads: default_threads(),
        }
    }
}

fn default_volume() -> f32 {
    0.08
}

fn default_wake() -> String {
    "小爱 小爱".to_string()
}

fn default_max_chars() -> u32 {
    12
}

fn default_model() -> String {
    DEFAULT_MODEL.to_string()
}

fn default_threads() -> u32 {
    1
}

fn clean_model(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '_')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        default_model()
    } else {
        cleaned
    }
}

impl VoiceSettings {
    pub fn clamped(&self) -> Self {
        let mut settings = self.clone();
        if !settings.volume.is_finite() {
            settings.volume = default_volume();
        }
        settings.volume = settings.volume.clamp(0.0, 1.0);
        settings.max_chars = settings.max_chars.clamp(1, TRANSCRIPT_LIMIT as u32);
        settings.wake = settings
            .wake
            .chars()
            .filter(|ch| *ch != '\n' && *ch != '\r')
            .take(24)
            .collect();
        settings.model = clean_model(&settings.model);
        settings.threads = settings.threads.clamp(1, MAX_ASR_THREADS);
        settings
    }
}

pub fn volume_ok(threshold: f32, level: f32) -> bool {
    let threshold = if threshold.is_finite() {
        threshold.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if threshold >= 1.0 {
        return false;
    }
    level.is_finite() && level >= threshold
}

pub fn heard(threshold: f32, level: f32) -> bool {
    volume_ok(threshold, level) && level >= SILENCE_FLOOR
}

pub const WAVE_BARS: usize = 32;

/// Height of one ripple bar. Square root keeps quiet speech visible on a 0..1 slider.
pub fn wave_span(level: f32) -> f32 {
    if !level.is_finite() || level <= 0.0 {
        0.0
    } else {
        level.clamp(0.0, 1.0).sqrt()
    }
}

/// Recent input peaks. `push(..., false)` holds the loudest sample; `true` closes one bar.
#[derive(Clone, Copy)]
pub struct WaveBars {
    bars: [f32; WAVE_BARS],
    cursor: usize,
    pending: f32,
}

impl Default for WaveBars {
    fn default() -> Self {
        Self {
            bars: [0.0; WAVE_BARS],
            cursor: 0,
            pending: 0.0,
        }
    }
}

impl WaveBars {
    pub fn push(&mut self, peak: f32, commit: bool) {
        let peak = if peak.is_finite() {
            peak.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.pending = self.pending.max(peak);
        if !commit {
            return;
        }
        self.bars[self.cursor] = self.pending;
        self.cursor = (self.cursor + 1) % WAVE_BARS;
        self.pending = 0.0;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Oldest bar first, newest at the right.
    pub fn levels(&self) -> [f32; WAVE_BARS] {
        let mut out = [0.0; WAVE_BARS];
        for (index, slot) in out.iter_mut().enumerate() {
            *slot = self.bars[(self.cursor + index) % WAVE_BARS];
        }
        out
    }
}

pub fn roll(existing: &str, extra: &str) -> String {
    let mut chars: Vec<char> = existing.chars().chain(extra.chars()).collect();
    if chars.len() > TRANSCRIPT_LIMIT {
        chars.drain(..chars.len() - TRANSCRIPT_LIMIT);
    }
    chars.into_iter().collect()
}

pub fn strip_asr_tags(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<|") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("|>") else {
            out.push_str(&rest[start..]);
            return out.trim().to_string();
        };
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub fn command_text(settings: &VoiceSettings, utterance: &str) -> Option<String> {
    let utterance = strip_asr_tags(utterance);
    let body = match settings.mode {
        MatchMode::Wake => after_wake(&utterance, &settings.wake)?,
        MatchMode::Cooldown => utterance.trim().to_string(),
    };
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    if body.chars().count() > settings.max_chars as usize {
        return None;
    }
    Some(body.to_string())
}

pub fn command_too_long(settings: &VoiceSettings, utterance: &str) -> bool {
    let utterance = strip_asr_tags(utterance);
    let body = match settings.mode {
        MatchMode::Wake => match after_wake(&utterance, &settings.wake) {
            Some(body) => body,
            None => return false,
        },
        MatchMode::Cooldown => utterance.trim().to_string(),
    };
    !body.trim().is_empty() && body.trim().chars().count() > settings.max_chars as usize
}

fn after_wake(utterance: &str, wake: &str) -> Option<String> {
    let keys: Vec<char> = wake.chars().filter(|ch| !ch.is_whitespace()).collect();
    if keys.is_empty() {
        return Some(utterance.trim().to_string());
    }
    let chars: Vec<(usize, char)> = utterance
        .char_indices()
        .filter(|(_, ch)| !ch.is_whitespace())
        .collect();
    let compact: Vec<char> = chars.iter().map(|(_, ch)| *ch).collect();
    let pos = compact
        .windows(keys.len())
        .position(|window| window == keys.as_slice())?;
    let after = pos + keys.len();
    if after >= chars.len() {
        return Some(String::new());
    }
    Some(utterance[chars[after].0..].trim().to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Board {
    committed: String,
    live: String,
}

impl Board {
    pub fn show(&self) -> String {
        roll(&self.committed, &self.live)
    }

    pub fn set_live(&mut self, text: &str) {
        self.live = strip_asr_tags(text);
    }

    pub fn live(&self) -> &str {
        &self.live
    }

    pub fn commit_live(&mut self) {
        self.committed = roll(&self.committed, &self.live);
        self.live.clear();
    }
}

#[derive(Debug)]
pub struct ToggleGuard {
    last: Option<Instant>,
}

impl ToggleGuard {
    pub fn new() -> Self {
        Self { last: None }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last
            && now.saturating_duration_since(last) < TOGGLE_GAP
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

impl Default for ToggleGuard {
    fn default() -> Self {
        Self::new()
    }
}

pub fn encode_voice(settings: &VoiceSettings) -> Result<String, String> {
    serde_yaml::to_string(&settings.clamped()).map_err(|_| "未能保存".to_string())
}

pub fn decode_voice(text: &str) -> Result<VoiceSettings, String> {
    let settings: VoiceSettings =
        serde_yaml::from_str(text).map_err(|_| "配置不可用".to_string())?;
    Ok(settings.clamped())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roll_keeps_the_newest_fifty_chars() {
        let first: String = (0..50)
            .map(|index| char::from_u32(0x4E00 + index).expect("char"))
            .collect();
        let next = roll(&first, "终");
        assert_eq!(next.chars().count(), 50);
        assert!(next.ends_with('终'));
        assert_ne!(next.chars().next(), first.chars().next());
        let third = roll(&next, "末");
        assert_eq!(third.chars().count(), 50);
        assert!(third.ends_with('末'));
        assert!(third.contains('终'));
        assert!(!third.contains(first.chars().next().expect("char")));
    }

    #[test]
    fn wave_keeps_the_loudest_sample_until_the_bar_closes() {
        let mut wave = WaveBars::default();
        wave.push(0.04, false);
        wave.push(0.01, false);
        assert!(wave.levels().iter().all(|level| *level == 0.0));
        wave.push(0.0, true);
        let levels = wave.levels();
        assert!((levels[WAVE_BARS - 1] - 0.04).abs() < 1e-6);
        assert!(levels[..WAVE_BARS - 1].iter().all(|level| *level == 0.0));
        assert!((wave_span(0.04) - 0.2).abs() < 1e-4);
        assert_eq!(wave_span(0.0), 0.0);
        assert_eq!(wave_span(1.0), 1.0);
        assert_eq!(wave_span(f32::NAN), 0.0);
        wave.clear();
        assert!(wave.levels().iter().all(|level| *level == 0.0));
    }

    #[test]
    fn volume_gate_is_open_on_the_left_and_shut_on_the_right() {
        assert!(volume_ok(0.0, 0.0));
        assert!(!volume_ok(1.0, 1.0));
        assert!(volume_ok(0.5, 0.5));
        assert!(!volume_ok(0.5, 0.49));
        assert!(heard(0.0, 0.2));
        assert!(!heard(0.0, 0.0));
        assert!(!heard(1.0, 1.0));
        assert!(!heard(0.5, 0.2));
    }

    #[test]
    fn wake_word_starts_a_command_and_a_long_one_is_dropped() {
        let settings = VoiceSettings::default();
        assert_eq!(
            command_text(&settings, "<|zh|>小爱 小爱 打开记事本").as_deref(),
            Some("打开记事本")
        );
        assert!(command_text(&settings, "今天天气很好").is_none());
        let long = format!("小爱小爱{}", "字".repeat(13));
        assert!(command_too_long(&settings, &long));
        assert!(command_text(&settings, &long).is_none());
    }

    #[test]
    fn cooldown_uses_the_whole_utterance() {
        let settings = VoiceSettings {
            mode: MatchMode::Cooldown,
            max_chars: 4,
            ..VoiceSettings::default()
        };
        assert_eq!(
            command_text(&settings, "打开记事").as_deref(),
            Some("打开记事")
        );
        assert!(command_text(&settings, "打开记事本").is_none());
    }

    #[test]
    fn toggle_ignores_presses_inside_the_gap() {
        let mut guard = ToggleGuard::new();
        let start = Instant::now();
        assert!(guard.allow(start));
        assert!(!guard.allow(start + Duration::from_millis(699)));
        assert!(guard.allow(start + Duration::from_millis(700)));
    }

    #[test]
    fn voice_settings_round_trip_without_a_path() {
        let settings = VoiceSettings {
            volume: 0.2,
            wake: "小爱 小爱".to_string(),
            max_chars: 8,
            mode: MatchMode::Cooldown,
            model: "sense_voice".to_string(),
            threads: 2,
        };
        let text = encode_voice(&settings).expect("yaml");
        assert!(!text.contains('\\'));
        assert!(text.contains("zipformer_ctc") || text.contains("sense_voice"));
        let loaded = decode_voice(&text).expect("load");
        assert_eq!(loaded, settings);
        assert!(decode_voice(":").is_err());
        let wild = decode_voice(
            "volume: 9\nmax_chars: 0\nwake: \"小爱\"\nmode: wake\nmodel: \"../Sense\"\nthreads: 9",
        )
        .expect("clamp");
        assert_eq!(wild.volume, 1.0);
        assert_eq!(wild.max_chars, 1);
        assert_eq!(wild.model, "sense");
        assert_eq!(wild.threads, 2);
        let missing = decode_voice("volume: 0.1").expect("defaults");
        assert_eq!(missing.model, DEFAULT_MODEL);
        assert_eq!(missing.threads, 1);
    }
}
