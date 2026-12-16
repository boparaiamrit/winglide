//! What the sending PC must mute or restore so only the receiving PC's speaker plays.
//!
//! While this PC streams its sound to a peer's speaker, its own default speaker is muted so the
//! sound is not heard twice, out of sync. Muting once is not enough: a volume key or the Sound
//! settings unmute it, and plugging in headphones moves the sound to a new default speaker that
//! was never muted (seen on AMRITPAL-PREDAT, 12 Dec 2026). This plan is re-checked a few times a
//! second, and only a speaker WinGlide muted itself is ever unmuted.
//!
//! Which speaker WinGlide muted is also written to a marker file (`MARKER_FILE` in the data
//! folder) before it mutes, and removed after it unmutes. Until 16 Dec 2026 it lived only in
//! memory: a crash, a kill, an update replacing the exe or a Windows shutdown in the middle of a
//! share left the speaker muted, and because `plan` leaves an already-muted speaker alone, the next
//! run treated that mute as the user's and never undid it. On start, `recover` decides what the
//! marker means.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/speaker_mute.rs`.

/// File in WinGlide's data folder naming the speaker WinGlide muted.
pub const MARKER_FILE: &str = "speaker-muted-by-winglide.txt";

/// The marker file's contents for a speaker endpoint id.
pub fn marker_text(endpoint_id: &str) -> String {
    format!("{}\n", endpoint_id.trim())
}

/// The playback endpoint id a marker file names, if it names one.
pub fn parse_marker(text: &str) -> Option<String> {
    let id = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    // Playback endpoint ids start `{0.0.0.`; recording ones `{0.0.1.`.
    (id.starts_with("{0.0.0.") && id.ends_with('}')).then(|| id.to_string())
}

/// What to do on start about a speaker WinGlide may have left muted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// No marker: nothing of ours.
    Nothing,
    /// Our speaker is still muted: unmute it, then delete the marker.
    Unmute(String),
    /// Our speaker is no longer muted: just delete the marker.
    ForgetMarker,
    /// Our speaker is not plugged in: keep the marker until it comes back.
    KeepMarker,
}

/// `marker` is the speaker the marker names, `muted_now` whether that speaker is muted now
/// (`None` when Windows cannot find it).
pub fn recover(marker: Option<&str>, muted_now: Option<bool>) -> Recovery {
    match (marker, muted_now) {
        (None, _) => Recovery::Nothing,
        (Some(id), Some(true)) => Recovery::Unmute(id.to_string()),
        (Some(_), Some(false)) => Recovery::ForgetMarker,
        (Some(_), None) => Recovery::KeepMarker,
    }
}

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

    const REALTEK: &str = "{0.0.0.00000000}.{58d00480-33e9-4e23-891e-39f0570e839f}";

    #[test]
    fn the_marker_round_trips_a_speaker_id() {
        assert_eq!(parse_marker(&marker_text(REALTEK)).as_deref(), Some(REALTEK));
        assert_eq!(parse_marker(&format!("  {REALTEK}\r\n")).as_deref(), Some(REALTEK));
    }

    #[test]
    fn a_marker_that_names_no_speaker_is_ignored() {
        assert_eq!(parse_marker(""), None);
        assert_eq!(parse_marker("   \n"), None);
        assert_eq!(parse_marker("hello"), None);
        // A recording endpoint is never one WinGlide muted.
        assert_eq!(parse_marker("{0.0.1.00000000}.{9adae409-54e2-4390-b54d-e6a5529114b7}"), None);
    }

    #[test]
    fn after_a_crash_our_still_muted_speaker_is_unmuted() {
        assert_eq!(recover(Some(REALTEK), Some(true)), Recovery::Unmute(REALTEK.into()));
    }

    #[test]
    fn a_speaker_already_unmuted_only_loses_the_marker() {
        assert_eq!(recover(Some(REALTEK), Some(false)), Recovery::ForgetMarker);
    }

    #[test]
    fn an_unplugged_speaker_keeps_the_marker_until_it_returns() {
        assert_eq!(recover(Some(REALTEK), None), Recovery::KeepMarker);
    }

    #[test]
    fn no_marker_means_no_speaker_of_ours() {
        assert_eq!(recover(None, Some(true)), Recovery::Nothing);
        assert_eq!(recover(None, None), Recovery::Nothing);
    }

    #[test]
    fn no_default_speaker_means_nothing_to_mute() {
        assert!(plan(None, None, true).is_empty());
        // Our speaker unplugged: nothing is playing locally, keep ownership until it returns.
        assert!(plan(Some("spk"), None, true).is_empty());
    }
}
