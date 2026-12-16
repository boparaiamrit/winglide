//! Whether an audio stream is still alive, and how loud the sound it actually plays is.
//!
//! cpal reports a dead stream (device unplugged, Windows Audio restarted, format changed) only
//! through the error callback, and WinGlide's callbacks were empty: the mic or speaker went
//! silent while WinGlide showed it working, because the receive meter was measured as packets
//! arrived rather than as sound was played (audit, 12 Dec 2026). The error callback now marks the
//! stream failed so it is reopened, and the meter reads what the output callback plays.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/stream_health.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Set by a stream's error callback; the owner drops and reopens a failed stream.
#[derive(Clone, Default, Debug)]
pub struct StreamHealth {
    failed: Arc<AtomicBool>,
}

impl StreamHealth {
    pub fn new() -> Self {
        Self::default()
    }

    /// The error callback to hand to cpal.
    pub fn error_callback<E>(&self) -> impl FnMut(E) + Send + 'static {
        let failed = Arc::clone(&self.failed);
        move |_e: E| failed.store(true, Ordering::Relaxed)
    }

    /// Explicitly mark the stream failed (e.g. WASAPI `AUDCLNT_E_DEVICE_INVALIDATED`).
    pub fn mark_failed(&self) {
        self.failed.store(true, Ordering::Relaxed);
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

/// Level 0-100 of what an output callback plays, shared with the UI.
#[derive(Clone, Debug)]
pub struct LevelMeter {
    pct: Arc<AtomicU32>,
    gain: f32,
    exponent: f32,
}

impl LevelMeter {
    /// The curve the mic meters use.
    pub fn voice() -> Self {
        Self { pct: Arc::new(AtomicU32::new(0)), gain: 6.5, exponent: 0.72 }
    }

    /// The curve the speaker meters use.
    pub fn speaker() -> Self {
        Self { pct: Arc::new(AtomicU32::new(0)), gain: 3.8, exponent: 0.68 }
    }

    /// The value the UI reads.
    pub fn shared(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.pct)
    }

    /// Called by the output callback with the samples it just played.
    #[cfg(test)]
    pub fn observe(&self, played: &[f32]) {
        self.observe_sum_sq(played.iter().map(|s| s * s).sum(), played.len());
    }

    /// Same as `observe`, from a sum of squared samples the callback added up as it played,
    /// so the audio thread never allocates.
    pub fn observe_sum_sq(&self, sum_sq: f32, count: usize) {
        let pct = if count == 0 {
            0
        } else {
            let rms = (sum_sq / count as f32).sqrt();
            ((rms * self.gain).powf(self.exponent).clamp(0.0, 1.0) * 100.0).round() as u32
        };
        self.pct.store(pct, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn pct(&self) -> u32 {
        self.pct.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_error_marks_the_stream_failed() {
        let h = StreamHealth::new();
        assert!(!h.failed());
        let mut cb = h.error_callback::<&str>();
        cb("device invalidated");
        assert!(h.failed());
    }

    #[test]
    fn clones_see_the_same_failure() {
        let h = StreamHealth::new();
        let owner_copy = h.clone();
        h.error_callback::<String>()("gone".into());
        assert!(owner_copy.failed());
    }

    #[test]
    fn the_meter_shows_what_is_played() {
        let m = LevelMeter::voice();
        let loud: Vec<f32> = (0..480).map(|i| if i % 2 == 0 { 0.3 } else { -0.3 }).collect();
        m.observe(&loud);
        assert!(m.pct() > 50, "loud voice reads {}", m.pct());
        assert_eq!(m.shared().load(Ordering::Relaxed), m.pct());
    }

    #[test]
    fn silence_reads_zero() {
        let m = LevelMeter::speaker();
        m.observe(&[0.3; 480]);
        m.observe(&[0.0; 480]);
        assert_eq!(m.pct(), 0);
    }
}
