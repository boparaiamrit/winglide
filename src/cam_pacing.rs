//! Timing rules for the shared webcam: which frames to send, when a capture has died, whether
//! anyone is watching, and how many frames may wait on a link.
//!
//! Audit, 12 Dec 2026: the sender stamped "last sent" after JPEG encoding and dropped frames under
//! 30 ms after it, so a 30 fps camera sent about 15; an unplugged camera retried forever and kept
//! showing its last frame rate; "is anyone watching" trusted a stream counter that never falls if
//! the camera service dies, leaving the webcam light on; and camera frames queued without limit
//! ahead of keystrokes on a slow link.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/cam_pacing.rs`.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Keeps at most one frame per `MIN_GAP_MS`, timed from when frames arrive.
#[derive(Debug, Default)]
pub struct FramePacer {
    last_ms: Option<u64>,
}

impl FramePacer {
    /// Under a 30 fps period (33 ms) with room for jitter; drops every other frame of a 60 fps camera.
    pub const MIN_GAP_MS: u64 = 25;

    /// Whether to encode and send the frame that arrived at `arrived_ms`.
    pub fn accept(&mut self, arrived_ms: u64) -> bool {
        if self
            .last_ms
            .is_some_and(|last| arrived_ms.saturating_sub(last) < Self::MIN_GAP_MS)
        {
            return false;
        }
        self.last_ms = Some(arrived_ms);
        true
    }
}

/// `IMFSourceReader::ReadSample` flags that mean the stream is over (device lost or ended).
pub fn stream_ended(flags: u32) -> bool {
    const MF_SOURCE_READERF_ERROR: u32 = 0x1;
    const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x2;
    flags & (MF_SOURCE_READERF_ERROR | MF_SOURCE_READERF_ENDOFSTREAM) != 0
}

/// Notices a capture that stopped delivering, so it can be restarted.
#[derive(Debug)]
pub struct CaptureWatchdog {
    errors_in_row: u32,
    last_frame_ms: u64,
}

impl CaptureWatchdog {
    /// About 300 ms of back-to-back read errors (15 ms apart).
    pub const GIVE_UP_AFTER_ERRORS: u32 = 20;
    /// No frame for this long: the frame rate shown is zero.
    pub const IDLE_MS: u64 = 1_500;

    pub fn new(now_ms: u64) -> Self {
        Self { errors_in_row: 0, last_frame_ms: now_ms }
    }

    pub fn frame(&mut self, now_ms: u64) {
        self.errors_in_row = 0;
        self.last_frame_ms = now_ms;
    }

    /// A read failed; true when the capture should give up and be restarted.
    pub fn error(&mut self) -> bool {
        self.errors_in_row += 1;
        self.errors_in_row >= Self::GIVE_UP_AFTER_ERRORS
    }

    pub fn idle(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.last_frame_ms) >= Self::IDLE_MS
    }
}

/// Whether an app is reading the virtual camera, from the last time it pulled a frame.
pub fn watched(last_sample_ms: u64, now_ms: u64) -> bool {
    last_sample_ms > 0 && now_ms.saturating_sub(last_sample_ms) <= 2_500
}

/// Limits camera frames waiting to be written on the links, so keystrokes never queue behind
/// seconds of video. A link that dies with frames queued is noticed by the stall timeout.
#[derive(Debug, Default)]
pub struct FrameGate {
    queued: AtomicUsize,
    last_progress_ms: AtomicU64,
}

impl FrameGate {
    pub const MAX_QUEUED: usize = 2;
    pub const STALL_RESET_MS: u64 = 1_500;

    pub const fn new() -> Self {
        Self { queued: AtomicUsize::new(0), last_progress_ms: AtomicU64::new(0) }
    }

    /// Whether a new frame may be queued now; counts it if so.
    pub fn try_enqueue(&self, now_ms: u64) -> bool {
        let queued = self.queued.load(Ordering::Relaxed);
        if queued >= Self::MAX_QUEUED {
            let last = self.last_progress_ms.load(Ordering::Relaxed);
            if now_ms.saturating_sub(last) <= Self::STALL_RESET_MS {
                return false;
            }
            // Nothing written for a while: the link died with frames queued.
            self.queued.store(0, Ordering::Relaxed);
        }
        if self.queued.fetch_add(1, Ordering::Relaxed) == 0 {
            self.last_progress_ms.store(now_ms, Ordering::Relaxed);
        }
        true
    }

    /// A link writer finished writing one camera frame.
    pub fn written(&self, now_ms: u64) {
        let _ = self
            .queued
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |q| q.checked_sub(1));
        self.last_progress_ms.store(now_ms, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_30fps_camera_sends_every_frame_even_with_slow_encoding() {
        let mut p = FramePacer::default();
        let sent = (0..300).filter(|i| p.accept(i * 1000 / 30)).count();
        assert!(sent >= 295, "sent {sent} of 300");
    }

    #[test]
    fn a_60fps_camera_is_held_to_about_30() {
        let mut p = FramePacer::default();
        let sent = (0..600).filter(|i| p.accept(i * 1000 / 60)).count();
        assert!((280..=320).contains(&sent), "sent {sent} in 10 s");
    }

    #[test]
    fn device_lost_or_end_of_stream_ends_the_capture() {
        assert!(stream_ended(0x1), "MF_SOURCE_READERF_ERROR");
        assert!(stream_ended(0x2), "MF_SOURCE_READERF_ENDOFSTREAM");
        assert!(!stream_ended(0x100), "a stream tick is normal");
        assert!(!stream_ended(0));
    }

    #[test]
    fn repeated_read_errors_give_up_but_a_frame_resets_the_count() {
        let mut w = CaptureWatchdog::new(0);
        for _ in 0..CaptureWatchdog::GIVE_UP_AFTER_ERRORS - 1 {
            assert!(!w.error());
        }
        w.frame(100);
        for _ in 0..CaptureWatchdog::GIVE_UP_AFTER_ERRORS - 1 {
            assert!(!w.error());
        }
        assert!(w.error(), "a run of errors gives up");
    }

    #[test]
    fn no_frames_for_a_while_reads_idle() {
        let mut w = CaptureWatchdog::new(0);
        w.frame(1_000);
        assert!(!w.idle(1_000 + CaptureWatchdog::IDLE_MS - 1));
        assert!(w.idle(1_000 + CaptureWatchdog::IDLE_MS));
    }

    #[test]
    fn watching_means_a_frame_was_pulled_in_the_last_2_5_seconds() {
        assert!(watched(10_000, 12_000));
        assert!(!watched(10_000, 12_600), "the app stopped pulling: camera off");
        assert!(!watched(0, 12_000), "never pulled");
    }

    #[test]
    fn only_two_frames_wait_on_a_slow_link() {
        let g = FrameGate::new();
        assert!(g.try_enqueue(0));
        assert!(g.try_enqueue(10));
        assert!(!g.try_enqueue(20), "third frame dropped while two wait");
        g.written(40);
        assert!(g.try_enqueue(45), "room again once one is written");
    }

    #[test]
    fn a_dead_link_does_not_block_frames_for_good() {
        let g = FrameGate::new();
        g.try_enqueue(0);
        g.try_enqueue(0);
        assert!(!g.try_enqueue(FrameGate::STALL_RESET_MS - 1));
        assert!(g.try_enqueue(FrameGate::STALL_RESET_MS + 1), "nothing written for 1.5 s: reset");
    }
}
