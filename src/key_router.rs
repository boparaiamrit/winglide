//! Where each captured key event goes: to this PC, to the peer being driven, or to both.
//!
//! The rule is that a key's release goes wherever its press went. Without it, a key pressed
//! here and released after the cursor crossed to the peer had its release captured and sent
//! away, so Windows kept the key held on this PC long after it was let go (seen as Left Alt
//! stuck down on AMRITPAL-SCAR16, 12 Dec 2026). The opposite case, pressed while driving the
//! peer and released after control came back, must send the release to the peer.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/key_router.rs`.

use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRoute {
    /// Pass the event to this PC.
    Local,
    /// Capture the event and send it to the peer.
    Remote,
    /// Pass the event to this PC and send it to the peer too (a release both sides saw pressed).
    Both,
}

impl KeyRoute {
    pub fn to_local(self) -> bool {
        matches!(self, KeyRoute::Local | KeyRoute::Both)
    }
    pub fn to_remote(self) -> bool {
        matches!(self, KeyRoute::Remote | KeyRoute::Both)
    }
}

/// 256-bit set of virtual-key codes, safe to share with the hook thread.
#[derive(Default)]
struct VkSet([AtomicU64; 4]);

impl VkSet {
    fn insert(&self, vk: u8) {
        self.0[(vk >> 6) as usize].fetch_or(1 << (vk & 63), Ordering::Relaxed);
    }
    /// Removes `vk` and says whether it was there.
    fn take(&self, vk: u8) -> bool {
        let bit = 1u64 << (vk & 63);
        self.0[(vk >> 6) as usize].fetch_and(!bit, Ordering::Relaxed) & bit != 0
    }
}

/// Remembers which side saw each held key go down.
#[derive(Default)]
pub struct KeyRouter {
    local: VkSet,
    remote: VkSet,
}

impl KeyRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decides where one key event goes. `redirecting` is whether the peer is being driven now.
    pub fn route(&self, vk: u16, down: bool, redirecting: bool) -> KeyRoute {
        let vk = (vk & 0xFF) as u8;
        if down {
            // Presses, and the auto-repeats of a held key, go to the active side.
            if redirecting {
                self.remote.insert(vk);
                KeyRoute::Remote
            } else {
                self.local.insert(vk);
                KeyRoute::Local
            }
        } else {
            // A release goes to every side that saw the key pressed.
            match (self.local.take(vk), self.remote.take(vk)) {
                (true, true) => KeyRoute::Both,
                (true, false) => KeyRoute::Local,
                (false, true) => KeyRoute::Remote,
                (false, false) if redirecting => KeyRoute::Remote,
                (false, false) => KeyRoute::Local,
            }
        }
    }
}

/// `VK_VOLUME_MUTE`, `VK_VOLUME_DOWN` and `VK_VOLUME_UP`.
pub fn is_volume_key(vk: u16) -> bool {
    matches!(vk, 0xAD..=0xAF)
}

/// Where a volume key should act while a speaker is shared, so it always changes the speaker
/// you are actually hearing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeKeyTarget {
    /// Not a volume key, or no shared speaker: route it like any other key.
    AsUsual,
    /// This PC plays a peer's shared sound: the key stays here, even while driving that peer.
    ThisPc,
    /// This PC's sound plays on a peer's speaker: send the key to that peer.
    SpeakerPeer,
}

pub fn volume_key_target(
    vk: u16,
    plays_peer_sound: bool,
    streams_sound_to_peer: bool,
) -> VolumeKeyTarget {
    if !is_volume_key(vk) {
        VolumeKeyTarget::AsUsual
    } else if plays_peer_sound {
        VolumeKeyTarget::ThisPc
    } else if streams_sound_to_peer {
        VolumeKeyTarget::SpeakerPeer
    } else {
        VolumeKeyTarget::AsUsual
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;

    const VK_VOLUME_MUTE: u16 = 0xAD;
    const VK_VOLUME_DOWN: u16 = 0xAE;
    const VK_VOLUME_UP: u16 = 0xAF;
    const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;

    #[test]
    fn volume_keys_stay_on_the_pc_playing_the_shared_sound() {
        for vk in [VK_VOLUME_MUTE, VK_VOLUME_DOWN, VK_VOLUME_UP] {
            assert_eq!(volume_key_target(vk, true, false), VolumeKeyTarget::ThisPc, "vk {vk:#x}");
        }
    }

    #[test]
    fn volume_keys_on_the_sending_pc_go_to_the_playing_peer() {
        for vk in [VK_VOLUME_MUTE, VK_VOLUME_DOWN, VK_VOLUME_UP] {
            assert_eq!(
                volume_key_target(vk, false, true),
                VolumeKeyTarget::SpeakerPeer,
                "vk {vk:#x}"
            );
        }
    }

    #[test]
    fn without_a_shared_speaker_volume_keys_route_as_usual() {
        assert_eq!(volume_key_target(VK_VOLUME_UP, false, false), VolumeKeyTarget::AsUsual);
    }

    #[test]
    fn other_keys_are_never_redirected_by_speaker_sharing() {
        for vk in [VK_MEDIA_PLAY_PAUSE, 0x41, 0xA4, 0xAC, 0xB0] {
            assert_eq!(volume_key_target(vk, true, false), VolumeKeyTarget::AsUsual, "vk {vk:#x}");
            assert_eq!(volume_key_target(vk, false, true), VolumeKeyTarget::AsUsual, "vk {vk:#x}");
        }
    }

    #[test]
    fn playing_here_wins_if_both_are_reported() {
        assert_eq!(volume_key_target(VK_VOLUME_DOWN, true, true), VolumeKeyTarget::ThisPc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_LMENU: u16 = 0xA4;
    const VK_LCONTROL: u16 = 0xA2;
    const VK_C: u16 = 0x43;

    #[test]
    fn pressed_here_then_cursor_crosses_release_still_reaches_this_pc() {
        // The 12 Dec bug: Alt down here, cursor crosses to the peer, Alt up.
        let r = KeyRouter::new();
        assert_eq!(r.route(VK_LMENU, true, false), KeyRoute::Local);
        assert!(r.route(VK_LMENU, false, true).to_local(), "Alt release must reach this PC");
    }

    #[test]
    fn auto_repeat_after_crossing_does_not_steal_the_release() {
        // Holding Ctrl keeps sending downs; repeats after crossing go to the peer,
        // but the release must still reach this PC, which saw the first press.
        let r = KeyRouter::new();
        assert_eq!(r.route(VK_LCONTROL, true, false), KeyRoute::Local);
        assert_eq!(r.route(VK_LCONTROL, true, true), KeyRoute::Remote);
        assert_eq!(r.route(VK_LCONTROL, false, true), KeyRoute::Both);
    }

    #[test]
    fn pressed_while_driving_peer_release_goes_to_peer_after_control_returns() {
        let r = KeyRouter::new();
        assert_eq!(r.route(VK_LCONTROL, true, true), KeyRoute::Remote);
        assert_eq!(r.route(VK_LCONTROL, false, false), KeyRoute::Remote);
    }

    #[test]
    fn plain_typing_follows_the_active_side() {
        let r = KeyRouter::new();
        assert_eq!(r.route(VK_C, true, false), KeyRoute::Local);
        assert_eq!(r.route(VK_C, false, false), KeyRoute::Local);
        assert_eq!(r.route(VK_C, true, true), KeyRoute::Remote);
        assert_eq!(r.route(VK_C, false, true), KeyRoute::Remote);
    }

    #[test]
    fn a_release_is_routed_once_then_forgotten() {
        let r = KeyRouter::new();
        r.route(VK_LMENU, true, false);
        assert_eq!(r.route(VK_LMENU, false, true), KeyRoute::Local);
        // A second, stray release has no press on record: it follows the active side.
        assert_eq!(r.route(VK_LMENU, false, true), KeyRoute::Remote);
    }

    #[test]
    fn a_lost_release_heals_on_the_next_press() {
        // The peer never got Ctrl's release (Ctrl+Alt+Del hides it from hooks).
        // The next local Ctrl press still works here, and its release also clears the peer.
        let r = KeyRouter::new();
        r.route(VK_LCONTROL, true, true);
        assert_eq!(r.route(VK_LCONTROL, true, false), KeyRoute::Local);
        assert_eq!(r.route(VK_LCONTROL, false, false), KeyRoute::Both);
        assert_eq!(r.route(VK_LCONTROL, true, false), KeyRoute::Local);
        assert_eq!(r.route(VK_LCONTROL, false, false), KeyRoute::Local);
    }

    #[test]
    fn every_virtual_key_code_is_tracked() {
        let r = KeyRouter::new();
        for vk in 0u16..=255 {
            r.route(vk, true, false);
        }
        for vk in 0u16..=255 {
            assert_eq!(r.route(vk, false, true), KeyRoute::Local, "vk {vk:#04x}");
        }
    }
}
