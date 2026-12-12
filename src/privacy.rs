//! Who may turn this PC's microphone and webcam on, and who may command WinGlide locally.
//!
//! Audit, 12 Dec 2026: a paired PC's request switched this PC's mic or webcam sharing on with no
//! local check (and saved it), and any program on this PC could do the same through the control
//! port on 127.0.0.1. Now a peer may turn sharing on only if this PC allows it, turning it off is
//! always allowed, the control port needs a per-run token, and the tray shows when the mic or
//! webcam is being sent.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/privacy.rs`.

/// Whether a paired PC's request to change this PC's mic or webcam sharing is obeyed.
pub fn peer_may_change(allowed: bool, turning_on: bool) -> bool {
    allowed || !turning_on
}

/// The "let paired laptops turn on my mic/webcam" setting on first run of a version that has it:
/// on if this PC was already sharing (so an existing setup keeps working), off otherwise.
pub fn initial_allow(existing: Option<bool>, already_sharing: bool) -> bool {
    existing.unwrap_or(already_sharing)
}

/// Control-port commands anyone on this PC may send: bring the window up, open a page.
fn is_open_command(cmd: &str) -> bool {
    cmd.is_empty() || cmd.starts_with("go ")
}

/// Checks a control-port message, `"<token> <command>"`, and returns the command to run.
/// A bare connect (empty message) and opening a page need no token.
pub fn authorize<'a>(msg: &'a str, token: &str) -> Option<&'a str> {
    let msg = msg.trim();
    if is_open_command(msg) {
        return Some(msg);
    }
    let (given, cmd) = msg.split_once(' ')?;
    (!token.is_empty() && given == token).then(|| cmd.trim())
}

/// The tray tooltip line while this PC's mic or webcam is being sent.
pub fn live_tip(mic: bool, cam: bool) -> Option<&'static str> {
    match (mic, cam) {
        (true, true) => Some("Your microphone and webcam are being shared"),
        (true, false) => Some("Your microphone is being shared"),
        (false, true) => Some("Your webcam is being shared"),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "k3y5ecret";

    #[test]
    fn a_peer_cannot_turn_the_mic_or_webcam_on_without_permission() {
        assert!(!peer_may_change(false, true));
        assert!(peer_may_change(true, true));
    }

    #[test]
    fn a_peer_can_always_turn_sharing_off() {
        assert!(peer_may_change(false, false));
        assert!(peer_may_change(true, false));
    }

    #[test]
    fn existing_setups_keep_working_and_new_ones_start_closed() {
        assert!(initial_allow(None, true), "was already sharing");
        assert!(!initial_allow(None, false), "was not sharing");
        assert!(!initial_allow(Some(false), true), "a choice once made is kept");
        assert!(initial_allow(Some(true), false));
    }

    #[test]
    fn commands_without_the_token_are_refused() {
        assert_eq!(authorize("reload-all", T), None);
        assert_eq!(authorize("pull-mic always_stream", T), None);
        assert_eq!(authorize("wrong share-speaker on", T), None);
        assert_eq!(authorize("diag", T), None, "diagnostics include logs");
    }

    #[test]
    fn commands_with_the_token_run() {
        assert_eq!(authorize("k3y5ecret reload-all", T), Some("reload-all"));
        assert_eq!(authorize("k3y5ecret pull-mic always_stream\n", T), Some("pull-mic always_stream"));
        assert_eq!(authorize("k3y5ecret diag", T), Some("diag"));
    }

    #[test]
    fn showing_the_window_needs_no_token() {
        assert_eq!(authorize("", T), Some(""));
        assert_eq!(authorize("go system", T), Some("go system"));
    }

    #[test]
    fn an_empty_token_never_matches() {
        assert_eq!(authorize(" reload", ""), None);
        assert_eq!(authorize("reload", ""), None);
    }

    #[test]
    fn the_tray_says_what_is_being_sent() {
        assert_eq!(live_tip(false, false), None);
        assert_eq!(live_tip(true, false), Some("Your microphone is being shared"));
        assert_eq!(live_tip(false, true), Some("Your webcam is being shared"));
        assert_eq!(live_tip(true, true), Some("Your microphone and webcam are being shared"));
    }
}
