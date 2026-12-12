//! Which microphone Windows uses by default while a peer's microphone is shared into this PC.
//!
//! While a peer's mic plays into the WinGlide mic (the VB-Cable capture endpoint), Windows'
//! default recording device is switched to it so Teams or Zoom hear the peer, then switched back.
//! Before 0.10.8 this went wrong three ways (audit, 12 Dec 2026): Refresh and "Select in Windows"
//! pinned the WinGlide mic for good, so apps went silent once the peer left; quitting, reloading
//! or crashing never gave Windows its own mic back; and only one of Windows' three default roles
//! was remembered. This module decides; `mesh.rs` applies the actions.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/mic_default.rs`.

/// Windows' default recording device for each role: console, multimedia, communications.
pub type MicRoles = [Option<String>; 3];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicAction {
    None,
    /// Make this endpoint (the WinGlide mic) the default for every role.
    SelectVirtual(String),
    /// Put these roles back; a `None` role is left alone.
    Restore(MicRoles),
}

/// How long "Use <peer>'s mic" keeps the WinGlide mic selected while waiting for its first sound.
pub const PIN_GRACE_MS: u64 = 5_000;
/// After a restart or a crash, how long to wait for the shared mic to come back before Windows
/// gets its own mic back.
pub const RESUME_GRACE_MS: u64 = 8_000;
/// How long the shared mic keeps running after its link drops (a link moving from Wi-Fi to
/// Ethernet drops it for about a second).
pub const MIC_STOP_GRACE_MS: u64 = 5_000;

#[derive(Debug, Default, Clone)]
pub struct MicDefaultPolicy {
    /// The user's own mics, saved when WinGlide switched to its mic.
    saved: Option<MicRoles>,
    pinned: bool,
    pin_deadline_ms: Option<u64>,
    user_kept_own: bool,
}

impl MicDefaultPolicy {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Picks up after a restart or a crash with the mics saved before it: the WinGlide mic stays
    /// selected for `RESUME_GRACE_MS` while the stream comes back, then the saved mics return.
    pub fn resume(saved: Option<MicRoles>, now_ms: u64) -> Self {
        let pinned = saved.is_some();
        Self {
            saved,
            pinned,
            pin_deadline_ms: pinned.then_some(now_ms + RESUME_GRACE_MS),
            user_kept_own: false,
        }
    }

    /// The user's own mics while WinGlide's mic is selected, to persist across a crash.
    pub fn saved(&self) -> Option<&MicRoles> {
        self.saved.as_ref()
    }

    /// "Use <peer>'s mic" was turned on.
    pub fn pin(&mut self, now_ms: u64) {
        self.pinned = true;
        self.pin_deadline_ms = Some(now_ms + PIN_GRACE_MS);
        self.user_kept_own = false;
    }

    /// "Use <peer>'s mic" was turned off.
    pub fn unpin(&mut self) {
        self.pinned = false;
        self.pin_deadline_ms = None;
    }

    /// The user chose `id` as Windows' default mic from WinGlide.
    pub fn user_selected(&mut self, id: &str, virtual_id: Option<&str>, now_ms: u64) {
        if virtual_id.is_some_and(|v| v.eq_ignore_ascii_case(id)) {
            self.pin(now_ms);
        } else {
            // Their own mic: respect it until this stream ends, with nothing of ours to restore.
            self.unpin();
            self.user_kept_own = true;
            self.saved = None;
        }
    }

    /// Decides once per loop. `enabled` is the "switch automatically" setting, `receiving`
    /// whether the peer's mic is playing into the WinGlide mic, `current` Windows' defaults now.
    pub fn tick(
        &mut self,
        enabled: bool,
        receiving: bool,
        virtual_id: Option<&str>,
        current: &MicRoles,
        now_ms: u64,
    ) -> MicAction {
        if receiving {
            // Sound arrived: from now on the pin lasts as long as the stream.
            self.pin_deadline_ms = None;
        } else if self.pinned && self.pin_deadline_ms.is_none_or(|d| now_ms >= d) {
            self.pinned = false;
        }
        if !receiving && !self.pinned {
            self.user_kept_own = false;
        }
        let want = !self.user_kept_own
            && virtual_id.is_some()
            && (self.pinned || (enabled && receiving));

        match (want, virtual_id, self.saved.is_some()) {
            (true, Some(v), false) => {
                if current.iter().all(|r| same(r.as_deref(), v)) {
                    // Selected by someone else: nothing of ours to restore later.
                    return MicAction::None;
                }
                self.saved = Some(current.clone().map(|r| r.filter(|id| !same(Some(id), v))));
                MicAction::SelectVirtual(v.to_string())
            }
            (false, _, true) => self.restore(virtual_id, current),
            _ => MicAction::None,
        }
    }

    /// WinGlide is quitting: what to put back now.
    pub fn on_exit(&mut self, virtual_id: Option<&str>, current: &MicRoles) -> MicAction {
        self.unpin();
        self.restore(virtual_id, current)
    }

    /// Takes the saved mics and returns the roles still on the WinGlide mic to them.
    fn restore(&mut self, virtual_id: Option<&str>, current: &MicRoles) -> MicAction {
        let (Some(saved), Some(v)) = (self.saved.take(), virtual_id) else {
            return MicAction::None;
        };
        let mut back: MicRoles = [None, None, None];
        for i in 0..3 {
            if same(current[i].as_deref(), v) {
                back[i] = saved[i].clone();
            }
        }
        if back.iter().all(Option::is_none) {
            MicAction::None
        } else {
            MicAction::Restore(back)
        }
    }
}

fn same(id: Option<&str>, other: &str) -> bool {
    id.is_some_and(|i| i.eq_ignore_ascii_case(other))
}

/// True for the VB-Cable capture endpoint WinGlide plays a peer's mic into, under its own name
/// or the name WinGlide gave it. Other virtual mics (Steam Streaming Microphone, VoiceMeeter)
/// are never renamed or selected.
pub fn is_winglide_cable_capture(desc: &str, iface: &str) -> bool {
    let d = desc.to_ascii_lowercase();
    let i = iface.to_ascii_lowercase();
    if d.contains("16ch") {
        return false;
    }
    i == "vb-audio virtual cable"
        || i == "shared laptop microphone"
        || d.starts_with("cable output")
}

/// Keeps a stream running through short gaps in what it is wanted for.
#[derive(Debug, Default)]
pub struct StopGrace {
    unwanted_since_ms: Option<u64>,
}

impl StopGrace {
    /// Whether the stream should run now: while wanted, and for `MIC_STOP_GRACE_MS` after.
    pub fn keep_running(&mut self, wanted: bool, now_ms: u64) -> bool {
        if wanted {
            self.unwanted_since_ms = None;
            return true;
        }
        let since = *self.unwanted_since_ms.get_or_insert(now_ms);
        now_ms.saturating_sub(since) < MIC_STOP_GRACE_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "{0.0.1.00000000}.{winglide}";
    const PD: &str = "{0.0.1.00000000}.{pd200x}";
    const HS: &str = "{0.0.1.00000000}.{headset}";

    fn roles(c: &str, m: &str, k: &str) -> MicRoles {
        [Some(c.into()), Some(m.into()), Some(k.into())]
    }

    #[test]
    fn receiving_a_peer_mic_selects_the_winglide_mic_and_saves_every_role() {
        let mut p = MicDefaultPolicy::new();
        let own = roles(PD, PD, HS);
        assert_eq!(p.tick(true, true, Some(V), &own, 0), MicAction::SelectVirtual(V.into()));
        assert_eq!(p.saved(), Some(&own), "the communications mic is saved too");
    }

    #[test]
    fn the_stream_ending_restores_each_role_separately() {
        let mut p = MicDefaultPolicy::new();
        p.tick(true, true, Some(V), &roles(PD, PD, HS), 0);
        let on_virtual = roles(V, V, V);
        assert_eq!(p.tick(true, true, Some(V), &on_virtual, 100), MicAction::None);
        assert_eq!(
            p.tick(true, false, Some(V), &on_virtual, 4_000),
            MicAction::Restore(roles(PD, PD, HS))
        );
        assert_eq!(p.saved(), None);
    }

    #[test]
    fn use_peer_mic_with_no_sound_gives_the_mic_back_after_the_grace() {
        // The peer slept or quit: apps must not stay on a silent mic.
        let mut p = MicDefaultPolicy::new();
        p.pin(0);
        assert_eq!(p.tick(false, false, Some(V), &roles(PD, PD, PD), 0), MicAction::SelectVirtual(V.into()));
        assert_eq!(p.tick(false, false, Some(V), &roles(V, V, V), PIN_GRACE_MS - 1), MicAction::None);
        assert_eq!(
            p.tick(false, false, Some(V), &roles(V, V, V), PIN_GRACE_MS),
            MicAction::Restore(roles(PD, PD, PD))
        );
    }

    #[test]
    fn use_peer_mic_follows_the_stream_then_lets_go_when_it_stops() {
        let mut p = MicDefaultPolicy::new();
        p.pin(0);
        p.tick(false, false, Some(V), &roles(PD, PD, PD), 0);
        // Sound arrives and keeps flowing well past the grace, with automatic switching off.
        assert_eq!(p.tick(false, true, Some(V), &roles(V, V, V), 1_000), MicAction::None);
        assert_eq!(p.tick(false, true, Some(V), &roles(V, V, V), 60_000), MicAction::None);
        assert_eq!(
            p.tick(false, false, Some(V), &roles(V, V, V), 61_000),
            MicAction::Restore(roles(PD, PD, PD))
        );
    }

    #[test]
    fn choosing_your_own_mic_is_respected_while_the_stream_continues() {
        let mut p = MicDefaultPolicy::new();
        p.tick(true, true, Some(V), &roles(PD, PD, PD), 0);
        p.user_selected(PD, Some(V), 500);
        assert_eq!(p.saved(), None, "nothing of ours left to restore");
        assert_eq!(p.tick(true, true, Some(V), &roles(PD, PD, PD), 600), MicAction::None);
        assert_eq!(p.tick(true, true, Some(V), &roles(PD, PD, PD), 30_000), MicAction::None);
        // A new stream later switches again.
        assert_eq!(p.tick(true, false, Some(V), &roles(PD, PD, PD), 31_000), MicAction::None);
        assert_eq!(p.tick(true, true, Some(V), &roles(PD, PD, PD), 40_000), MicAction::SelectVirtual(V.into()));
    }

    #[test]
    fn choosing_the_winglide_mic_pins_it_until_the_grace_ends() {
        let mut p = MicDefaultPolicy::new();
        p.user_selected(V, Some(V), 0);
        assert_eq!(p.tick(false, false, Some(V), &roles(PD, PD, PD), 0), MicAction::SelectVirtual(V.into()));
        assert_eq!(
            p.tick(false, false, Some(V), &roles(V, V, V), PIN_GRACE_MS + 1),
            MicAction::Restore(roles(PD, PD, PD))
        );
    }

    #[test]
    fn only_roles_still_on_the_winglide_mic_are_put_back() {
        // Meanwhile the user set a headset for calls in Windows: leave that alone.
        let mut p = MicDefaultPolicy::new();
        p.tick(true, true, Some(V), &roles(PD, PD, PD), 0);
        assert_eq!(
            p.tick(true, false, Some(V), &roles(V, V, HS), 5_000),
            MicAction::Restore([Some(PD.into()), Some(PD.into()), None])
        );
    }

    #[test]
    fn a_winglide_mic_already_selected_by_someone_else_is_not_saved_as_your_own() {
        let mut p = MicDefaultPolicy::new();
        assert_eq!(p.tick(true, true, Some(V), &roles(V, V, V), 0), MicAction::None);
        assert_eq!(p.saved(), None);
        assert_eq!(p.tick(true, false, Some(V), &roles(V, V, V), 5_000), MicAction::None);
    }

    #[test]
    fn nothing_switches_with_automatic_switching_off_and_no_pin() {
        let mut p = MicDefaultPolicy::new();
        assert_eq!(p.tick(false, true, Some(V), &roles(PD, PD, PD), 0), MicAction::None);
    }

    #[test]
    fn without_a_winglide_mic_nothing_switches() {
        let mut p = MicDefaultPolicy::new();
        assert_eq!(p.tick(true, true, None, &roles(PD, PD, PD), 0), MicAction::None);
    }

    #[test]
    fn after_a_crash_the_saved_mics_come_back_if_the_stream_does_not() {
        let saved = roles(PD, PD, HS);
        let mut p = MicDefaultPolicy::resume(Some(saved.clone()), 0);
        assert_eq!(p.tick(true, false, Some(V), &roles(V, V, V), RESUME_GRACE_MS - 1), MicAction::None);
        assert_eq!(
            p.tick(true, false, Some(V), &roles(V, V, V), RESUME_GRACE_MS),
            MicAction::Restore(saved)
        );
    }

    #[test]
    fn after_a_reload_a_resumed_stream_keeps_the_winglide_mic() {
        let saved = roles(PD, PD, PD);
        let mut p = MicDefaultPolicy::resume(Some(saved.clone()), 0);
        assert_eq!(p.tick(true, true, Some(V), &roles(V, V, V), 2_000), MicAction::None);
        assert_eq!(p.tick(true, true, Some(V), &roles(V, V, V), 60_000), MicAction::None);
        assert_eq!(p.saved(), Some(&saved));
    }

    #[test]
    fn quitting_puts_the_users_mics_back() {
        let mut p = MicDefaultPolicy::new();
        p.tick(true, true, Some(V), &roles(PD, PD, HS), 0);
        assert_eq!(p.on_exit(Some(V), &roles(V, V, V)), MicAction::Restore(roles(PD, PD, HS)));
        assert_eq!(p.saved(), None);
        assert_eq!(p.on_exit(Some(V), &roles(V, V, V)), MicAction::None);
    }

    #[test]
    fn only_the_vb_cable_capture_endpoint_is_winglides() {
        assert!(is_winglide_cable_capture("CABLE Output", "VB-Audio Virtual Cable"));
        assert!(is_winglide_cable_capture("WinGlide Mic (AMRITPAL-PREDAT)", "Shared Laptop Microphone"));
        assert!(is_winglide_cable_capture("WinGlide Shared Mic", "Shared Laptop Microphone"));
        assert!(!is_winglide_cable_capture("Microphone", "Steam Streaming Microphone"));
        assert!(!is_winglide_cable_capture("VoiceMeeter Output", "VB-Audio VoiceMeeter VAIO"));
        assert!(!is_winglide_cable_capture("Microphone", "PD200X Podcast Microphone"));
        assert!(!is_winglide_cable_capture("CABLE In 16ch", "VB-Audio Virtual Cable"));
    }

    #[test]
    fn a_link_moving_does_not_stop_the_mic() {
        let mut g = StopGrace::default();
        assert!(g.keep_running(true, 0));
        assert!(g.keep_running(false, 1_000), "link dropped for a move");
        assert!(g.keep_running(false, 1_000 + MIC_STOP_GRACE_MS - 1));
        assert!(g.keep_running(true, 2_500), "link back: the clock resets");
        assert!(g.keep_running(false, 3_000));
        assert!(!g.keep_running(false, 3_000 + MIC_STOP_GRACE_MS), "gone for good: stop");
    }
}
