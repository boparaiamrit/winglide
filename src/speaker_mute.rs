//! What the sending PC must mute or restore so only the receiving PC's speaker plays.
//!
//! While this PC streams its sound to a peer's speaker, its own default speaker is muted so the
//! sound is not heard twice, out of sync. Muting once is not enough: a volume key or the Sound
//! settings unmute it, and plugging in headphones moves the sound to a new default speaker that
//! was never muted (seen on AMRITPAL-PREDAT, 12 Dec 2026). This plan is re-checked a few times a
//! second, and only a speaker WinGlide muted itself is ever unmuted.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/speaker_mute.rs`.

/// Endpoint ids to unmute, then mute, in that order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MutePlan {
    pub unmute: Option<String>,
    pub mute: Option<String>,
}

impl MutePlan {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.unmute.is_none() && self.mute.is_none()
    }
}

/// `ours` is the speaker WinGlide muted (if any), `default` the current default speaker and
/// whether it is muted now, `want_mute` whether the local speaker should be silent.
pub fn plan(ours: Option<&str>, default: Option<(&str, bool)>, want_mute: bool) -> MutePlan {
    let mut out = MutePlan::default();
    if !want_mute {
        out.unmute = ours.map(str::to_string);
        return out;
    }
    let Some((default_id, default_muted)) = default else {
        return out;
    };
    if let Some(ours) = ours
        && ours != default_id
    {
        out.unmute = Some(ours.to_string());
    }
    // Mute the default speaker when it is unmuted and either is ours (unmuted behind our back)
    // or is a speaker we have not touched yet.
    if !default_muted {
        out.mute = Some(default_id.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(unmute: Option<&str>, mute: Option<&str>) -> MutePlan {
        MutePlan {
            unmute: unmute.map(str::to_string),
            mute: mute.map(str::to_string),
        }
    }

    #[test]
    fn starting_a_share_mutes_the_default_speaker() {
        assert_eq!(plan(None, Some(("spk", false)), true), p(None, Some("spk")));
    }

    #[test]
    fn a_speaker_the_user_had_muted_is_left_alone() {
        // Already muted before sharing: WinGlide does not take it over, so it never unmutes it.
        assert_eq!(plan(None, Some(("spk", true)), true), MutePlan::default());
    }

    #[test]
    fn a_volume_key_unmuting_our_speaker_is_muted_again() {
        // Volume up on the sending PC unmutes its speaker: the doubled, delayed sound.
        assert_eq!(plan(Some("spk"), Some(("spk", false)), true), p(None, Some("spk")));
    }

    #[test]
    fn nothing_to_do_while_our_speaker_stays_muted() {
        assert!(plan(Some("spk"), Some(("spk", true)), true).is_empty());
    }

    #[test]
    fn a_new_default_speaker_is_muted_and_the_old_one_restored() {
        // Headphones plugged in: the sound moved to a speaker WinGlide never muted.
        assert_eq!(
            plan(Some("laptop"), Some(("headphones", false)), true),
            p(Some("laptop"), Some("headphones"))
        );
    }

    #[test]
    fn a_new_default_speaker_already_muted_only_restores_the_old_one() {
        assert_eq!(
            plan(Some("laptop"), Some(("headphones", true)), true),
            p(Some("laptop"), None)
        );
    }

    #[test]
    fn stopping_the_share_restores_only_what_we_muted() {
        assert_eq!(plan(Some("spk"), Some(("spk", true)), false), p(Some("spk"), None));
        assert!(plan(None, Some(("spk", true)), false).is_empty());
    }

    #[test]
    fn no_default_speaker_means_nothing_to_mute() {
        assert!(plan(None, None, true).is_empty());
        // Our speaker unplugged: nothing is playing locally, keep ownership until it returns.
        assert!(plan(Some("spk"), None, true).is_empty());
    }
}
