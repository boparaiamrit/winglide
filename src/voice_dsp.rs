//! Resampling and the playout buffer for the shared microphone.
//!
//! The shared mic clicked and crackled (audit, 12 Dec 2026): the sender resampled 48 kHz to
//! 24 kHz with a plain linear interpolator, so anything above 12 kHz folded back as harsh noise,
//! and the receiver's buffer started playing on the first packet, cut to hard silence on every
//! late packet, and let the two PCs' clocks drift until it overflowed and dropped audio.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/voice_dsp.rs`.

use std::collections::VecDeque;

/// Streaming windowed-sinc low-pass (31 taps, Blackman window).
struct AntiAliasFilter {
    taps: Vec<f32>,
    history: Vec<f32>,
    joined: Vec<f32>,
}

impl AntiAliasFilter {
    const TAPS: usize = 31;

    /// `cutoff` is a fraction of the input sample rate (0.25 = a quarter of it).
    fn new(cutoff: f64) -> Self {
        let n = Self::TAPS;
        let mid = (n - 1) as f64 / 2.0;
        let mut taps: Vec<f64> = (0..n)
            .map(|i| {
                let x = i as f64 - mid;
                let sinc = if x == 0.0 {
                    2.0 * cutoff
                } else {
                    (2.0 * std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * x)
                };
                let w = 2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64;
                sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
            })
            .collect();
        let sum: f64 = taps.iter().sum();
        for t in &mut taps {
            *t /= sum;
        }
        Self {
            taps: taps.into_iter().map(|t| t as f32).collect(),
            history: vec![0.0; n - 1],
            joined: Vec::with_capacity(1024),
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        self.joined.clear();
        self.joined.extend_from_slice(&self.history);
        self.joined.extend_from_slice(input);
        for j in 0..input.len() {
            let window = &self.joined[j..j + self.taps.len()];
            out.push(window.iter().zip(&self.taps).map(|(x, t)| x * t).sum());
        }
        let keep = self.taps.len() - 1;
        let start = self.joined.len() - keep;
        self.history.copy_from_slice(&self.joined[start..]);
    }
}

/// Streaming mono resampler: linear interpolation, with a low-pass filter in front when
/// downsampling so nothing above the new Nyquist frequency aliases.
pub struct LinearResampler {
    pub(crate) step: f64,
    pos: f64,
    last_sample: f32,
    initialized: bool,
    anti_alias: Option<AntiAliasFilter>,
    filtered: Vec<f32>,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let step = in_rate.max(1) as f64 / out_rate.max(1) as f64;
        Self {
            step,
            pos: 0.0,
            last_sample: 0.0,
            initialized: false,
            // Cut at 90% of the new Nyquist frequency: 10.8 kHz when going to 24 kHz.
            anti_alias: (step > 1.0 + 1e-6).then(|| AntiAliasFilter::new(0.45 / step)),
            filtered: Vec::with_capacity(1024),
        }
    }

    pub fn process(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if mono.is_empty() {
            return;
        }
        if (self.step - 1.0).abs() < 1e-6 {
            out.extend_from_slice(mono);
            return;
        }
        if let Some(mut aa) = self.anti_alias.take() {
            let mut filtered = std::mem::take(&mut self.filtered);
            aa.process(mono, &mut filtered);
            self.anti_alias = Some(aa);
            self.interpolate(&filtered, out);
            self.filtered = filtered;
        } else {
            self.interpolate(mono, out);
        }
    }

    fn interpolate(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        if !self.initialized {
            self.last_sample = mono[0];
            self.initialized = true;
        }
        let len = mono.len() as f64;
        while self.pos < len {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = if idx < 0 {
                self.last_sample
            } else {
                mono[idx as usize]
            };
            let s1 = if (idx + 1) as usize >= mono.len() {
                mono[mono.len() - 1]
            } else {
                mono[(idx + 1) as usize]
            };
            out.push((s0 + (s1 - s0) * frac).clamp(-1.0, 1.0));
            self.pos += self.step;
        }
        self.pos -= len;
        self.last_sample = mono[mono.len() - 1];
    }
}

/// Level 0-100 of a block of voice samples, as the mic meters show it.
pub fn voice_level_pct(samples: &[f32]) -> u32 {
    if samples.is_empty() {
        return 0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    let rms = (sum_sq / samples.len() as f32).sqrt();
    ((rms * 6.5).powf(0.72).clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Playout buffer for the shared mic at the output device's rate: waits for 30 ms before
/// playing, fades out on a late packet and back in after it, never holds more than 75 ms, and
/// nudges itself between 20 and 50 ms by dropping or repeating one sample in 50 so the two PCs'
/// clocks can drift without overflow or dropouts.
pub struct VoiceJitterRing {
    pub(crate) queue: VecDeque<f32>,
    max_samples: usize,
    prefill_samples: usize,
    low_samples: usize,
    high_samples: usize,
    buffering: bool,
    gain: f32,
    gain_step: f32,
    last_out: f32,
    pops_since_nudge: u32,
    resampler: LinearResampler,
    scratch_in: Vec<f32>,
    scratch_out: Vec<f32>,
    #[cfg_attr(not(test), allow(dead_code))]
    out_rate: u32,
    hard_drops: u64,
}

impl VoiceJitterRing {
    /// One sample in this many is dropped or repeated while the buffer is outside 20-50 ms.
    const NUDGE_EVERY: u32 = 50;

    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let ms = |n: usize| ((out_rate as usize) * n) / 1000;
        let max_samples = ms(75).max(960);
        Self {
            queue: VecDeque::with_capacity(max_samples * 2),
            max_samples,
            prefill_samples: ms(30),
            low_samples: ms(20),
            high_samples: ms(50),
            buffering: true,
            gain: 0.0,
            gain_step: 1.0 / ms(5).max(1) as f32,
            last_out: 0.0,
            pops_since_nudge: 0,
            resampler: LinearResampler::new(in_rate, out_rate),
            scratch_in: Vec::with_capacity(1024),
            scratch_out: Vec::with_capacity(2048),
            out_rate: out_rate.max(1),
            hard_drops: 0,
        }
    }

    /// Queues one received frame; returns its level 0-100.
    pub fn push_pcm_i16(&mut self, in_rate: u32, out_rate: u32, samples: &[i16]) -> u32 {
        if samples.is_empty() {
            return 0;
        }
        let expected_step = in_rate.max(1) as f64 / out_rate.max(1) as f64;
        if (self.resampler.step - expected_step).abs() > 1e-4 {
            self.resampler = LinearResampler::new(in_rate, out_rate);
        }
        self.scratch_in.clear();
        self.scratch_in.extend(samples.iter().map(|&s| s as f32 / 32768.0));
        let lvl = voice_level_pct(&self.scratch_in);
        self.resampler.process(&self.scratch_in, &mut self.scratch_out);
        if self.queue.len() + self.scratch_out.len() > self.max_samples {
            let excess = (self.queue.len() + self.scratch_out.len()) - self.max_samples;
            let drop_n = excess.min(self.queue.len());
            self.queue.drain(..drop_n);
            self.hard_drops += 1;
        }
        self.queue.extend(self.scratch_out.iter().copied());
        if self.buffering && self.queue.len() >= self.prefill_samples {
            self.buffering = false;
        }
        lvl
    }

    /// The next output sample.
    pub fn pop_mono(&mut self) -> f32 {
        if !self.buffering && self.queue.is_empty() {
            // Late packet: wait for a fresh 30 ms rather than stutter on every packet.
            self.buffering = true;
        }
        if self.buffering {
            self.gain = 0.0;
            self.last_out *= 0.995;
            return self.last_out;
        }
        self.pops_since_nudge += 1;
        if self.pops_since_nudge >= Self::NUDGE_EVERY {
            self.pops_since_nudge = 0;
            if self.queue.len() > self.high_samples {
                self.queue.pop_front(); // sender's clock is fast: catch up by one sample
            } else if self.queue.len() < self.low_samples {
                return self.last_out; // sender's clock is slow: repeat one sample
            }
        }
        let s = self.queue.pop_front().unwrap_or(0.0);
        self.gain = (self.gain + self.gain_step).min(1.0);
        // Fade in from wherever the faded-out tail was, so resuming never clicks.
        self.last_out = self.last_out + (s - self.last_out) * self.gain;
        self.last_out
    }

    /// Milliseconds of audio waiting to play.
    #[cfg(test)]
    pub fn queued_ms(&self) -> f64 {
        self.queue.len() as f64 * 1000.0 / self.out_rate as f64
    }

    /// How many times the buffer overflowed and threw audio away (each one is a click).
    #[cfg(test)]
    pub fn hard_drops(&self) -> u64 {
        self.hard_drops
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| (amp as f64 * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn resample_blocks(r: &mut LinearResampler, input: &[f32], block: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut tmp = Vec::new();
        for chunk in input.chunks(block) {
            r.process(chunk, &mut tmp);
            out.extend_from_slice(&tmp);
        }
        out
    }

    #[test]
    fn downsampling_to_24k_removes_tones_above_12k_instead_of_folding_them_back() {
        let mut r = LinearResampler::new(48_000, 24_000);
        let out = resample_blocks(&mut r, &sine(20_000.0, 48_000, 48_000, 0.5), 480);
        let settled = &out[2_400..];
        assert!(
            rms(settled) < 0.5 / 2f32.sqrt() * 0.1,
            "20 kHz must be at least 20 dB down, rms {}",
            rms(settled)
        );
    }

    #[test]
    fn downsampling_keeps_the_speech_band() {
        let mut r = LinearResampler::new(48_000, 24_000);
        let out = resample_blocks(&mut r, &sine(1_000.0, 48_000, 48_000, 0.5), 480);
        let ratio = rms(&out[2_400..]) / (0.5 / 2f32.sqrt());
        assert!((0.89..=1.05).contains(&ratio), "1 kHz within 1 dB, ratio {ratio}");
    }

    #[test]
    fn playback_waits_for_30_ms_before_starting() {
        let mut ring = VoiceJitterRing::new(24_000, 48_000);
        ring.push_pcm_i16(24_000, 48_000, &vec![16_000i16; 240]); // 10 ms
        assert!(ring.pop_mono().abs() < 1e-6, "one early packet must not start playback");
        ring.push_pcm_i16(24_000, 48_000, &vec![16_000i16; 480]); // now 30 ms
        let mut s = 0.0;
        for _ in 0..480 {
            s = ring.pop_mono(); // a 5 ms fade-in, then full level
        }
        assert!(s > 0.45, "playing at {s}");
    }

    #[test]
    fn a_late_packet_fades_out_instead_of_clicking() {
        let mut ring = VoiceJitterRing::new(24_000, 48_000);
        ring.push_pcm_i16(24_000, 48_000, &vec![16_000i16; 960]); // 40 ms of a loud constant
        let mut prev = 0.0f32;
        let mut worst_step = 0.0f32;
        for i in 0..6_000 {
            let s = ring.pop_mono();
            if i > 0 {
                worst_step = worst_step.max((s - prev).abs());
            }
            prev = s;
        }
        assert!(worst_step < 0.05, "underrun jumped by {worst_step} in one sample");
        assert!(prev.abs() < 0.01, "and settles to silence");
    }

    #[test]
    fn a_faster_sender_clock_never_overflows_the_buffer() {
        // The sender's clock runs 1% fast: without correction the buffer fills, hits its cap and
        // throws audio away every few seconds.
        let mut ring = VoiceJitterRing::new(24_000, 48_000);
        let frame = vec![8_000i16; 480]; // 20 ms at 24 kHz = 960 samples at 48 kHz
        for _ in 0..1_500 {
            ring.push_pcm_i16(24_000, 48_000, &frame);
            for _ in 0..950 {
                ring.pop_mono();
            }
        }
        assert_eq!(ring.hard_drops(), 0, "overflowed {} times", ring.hard_drops());
        assert!(ring.queued_ms() < 60.0, "latency crept to {} ms", ring.queued_ms());
    }

    #[test]
    fn a_slower_sender_clock_does_not_starve_playback() {
        let mut ring = VoiceJitterRing::new(24_000, 48_000);
        let frame = vec![8_000i16; 480];
        let mut silent = 0;
        for cycle in 0..1_500 {
            ring.push_pcm_i16(24_000, 48_000, &frame);
            for _ in 0..970 {
                if ring.pop_mono().abs() < 0.05 && cycle > 10 {
                    silent += 1;
                }
            }
        }
        assert!(silent < 200, "{silent} samples of dropout from a 1% slow sender");
    }
}
