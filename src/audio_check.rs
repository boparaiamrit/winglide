//! What Audio Repair and the host audio check decide, from facts read off Windows.
//!
//! On 16 Dec 2026 (AMRITPAL-PREDAT) Audio Repair logged "Repaired" seven times while Chrome and
//! System sounds stayed muted in the Windows volume mixer: it only looked at the VB-Cable pipes,
//! so the user heard nothing and WinGlide said all was well. WinGlide also counted any device with
//! "virtual audio" in its name (SteelSeries Sonar, NVIDIA) as its own cable, which its clean-up
//! may disable and its default-speaker repair switches away from. And it restarted Windows audio
//! while other apps were playing. This module decides; `audio_bridge.rs` and `helpers_cleanup.rs`
//! read Windows and apply.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/audio_check.rs`.

/// True for an endpoint of the VB-Audio Virtual Cable driver WinGlide installs, under the
/// driver's names or the names WinGlide gives it. `desc` is the endpoint's own name
/// (`CABLE Input`), `iface` the device's (`VB-Audio Virtual Cable`). Other virtual devices
/// (SteelSeries Sonar, NVIDIA, VoiceMeeter, Steam, VB-Audio's other products) are never WinGlide's.
pub fn is_vb_cable_endpoint(desc: &str, iface: &str) -> bool {
    let d = desc.trim().to_ascii_lowercase();
    let i = iface.trim().to_ascii_lowercase();
    i == "vb-audio virtual cable"
        || i == "shared laptop microphone"
        // WinGlide's own label for the pipe; its dash can read back garbled.
        || i.contains("keep real speakers selected")
        || d.starts_with("cable input")
        || d.starts_with("cable output")
        || d.starts_with("cable in 16")
        || d.starts_with("winglide internal audio pipe")
        || d.starts_with("winglide audio bridge")
        || d.starts_with("winglide mic")
        || d.starts_with("winglide shared mic")
}

/// What Repair found and did, read off Windows after it ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairFindings {
    /// Windows' default playback device, `None` when there is none.
    pub output: Option<String>,
    pub output_muted: bool,
    /// WinGlide muted it on purpose, because this PC's sound is playing on a peer's speaker.
    pub output_muted_for_streaming: bool,
    /// The default playback device is WinGlide's own pipe, not a speaker.
    pub output_is_vb_cable: bool,
    /// Apps Repair unmuted in the Windows volume mixer.
    pub apps_unmuted: Vec<String>,
    /// Apps still muted in the volume mixer after Repair tried.
    pub apps_still_muted: Vec<String>,
    pub vb_pipes: usize,
    pub vb_mics: usize,
    /// VB-Cable pipes Repair found off and turned back on, by name.
    pub pipes_turned_on: Vec<String>,
}

/// One line for the log and the UI. It says "Audio OK" only when nothing is left wrong, and never
/// claims a repair it did not make.
pub fn repair_summary(f: &RepairFindings) -> String {
    let mut wrong: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    match f.output.as_deref() {
        None => wrong.push("Windows has no playback device selected".into()),
        Some(name) if f.output_is_vb_cable => wrong.push(format!(
            "Windows plays into '{name}', WinGlide's internal pipe, not a speaker"
        )),
        Some(name) if f.output_muted && f.output_muted_for_streaming => notes.push(format!(
            "'{name}' is muted on purpose while this PC's sound plays on the other laptop"
        )),
        Some(name) if f.output_muted => {
            wrong.push(format!("'{name}' is muted (use Unmute speaker)"))
        }
        Some(_) => {}
    }
    if !f.apps_still_muted.is_empty() {
        wrong.push(format!(
            "still muted in the volume mixer: {}",
            f.apps_still_muted.join(", ")
        ));
    }
    if f.vb_mics > 0 && f.vb_pipes == 0 {
        wrong.push(
            "WinGlide Mic has no pipe to play into, so the other laptop's microphone is silent (VB-Cable's CABLE Input is off)"
                .into(),
        );
    }
    if !f.apps_unmuted.is_empty() {
        notes.push(format!(
            "unmuted in the volume mixer: {}",
            f.apps_unmuted.join(", ")
        ));
    }
    if !f.pipes_turned_on.is_empty() {
        notes.push(format!(
            "turned the shared-mic pipe back on: {}",
            f.pipes_turned_on.join(", ")
        ));
    }
    notes.push(format!(
        "VB-Cable: {} pipe{}, {} mic{}",
        f.vb_pipes,
        if f.vb_pipes == 1 { "" } else { "s" },
        f.vb_mics,
        if f.vb_mics == 1 { "" } else { "s" }
    ));

    let head = if wrong.is_empty() {
        match f.output.as_deref() {
            Some(name) => format!("Audio OK: playing on '{name}'"),
            None => "Audio OK".into(),
        }
    } else {
        format!("Still wrong: {}", wrong.join("; "))
    };
    format!("{head}; {}", notes.join("; "))
}

/// Windows audio is restarted (it stops every app's sound for a moment, and breaks other apps'
/// own temporary mutes) only when no app is playing.
pub fn may_restart_audio(playing: &[String]) -> bool {
    playing.is_empty()
}

/// Why the restart was skipped, for the log and the uninstall report.
pub fn audio_restart_skipped_note(playing: &[String]) -> String {
    format!(
        "Left Windows audio running because {} {} playing; restart Windows to finish removing the old entries",
        playing.join(", "),
        if playing.len() == 1 { "is" } else { "are" }
    )
}

/// The VB-Cable driver's service (`VBAudioVACMME`) is set to Disabled when its removal waits for
/// a Windows restart. Installing it again on top of that is what left this PC half-installed.
pub fn vb_cable_removal_pending(service_start: Option<u32>) -> bool {
    service_start == Some(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vb_cable_endpoints_are_winglides_under_every_name() {
        assert!(is_vb_cable_endpoint("CABLE Input", "VB-Audio Virtual Cable"));
        assert!(is_vb_cable_endpoint("CABLE Output", "VB-Audio Virtual Cable"));
        assert!(is_vb_cable_endpoint("CABLE In 16 Ch", "VB-Audio Virtual Cable"));
        assert!(is_vb_cable_endpoint("CABLE In 16ch", ""));
        assert!(is_vb_cable_endpoint("WinGlide Internal Audio Pipe", "Internal \u{2014} Keep Real Speakers Selected"));
        // The em dash written by a PowerShell script reads back garbled.
        assert!(is_vb_cable_endpoint("Speakers", "Internal \u{e2}\u{20ac}\u{201d} Keep Real Speakers Selected"));
        assert!(is_vb_cable_endpoint("WinGlide Audio Bridge", "VB-Audio Virtual Cable"));
        assert!(is_vb_cable_endpoint("WinGlide Mic (AMRITPAL-SCAR16)", "Shared Laptop Microphone"));
        assert!(is_vb_cable_endpoint("WinGlide Shared Mic", "Shared Laptop Microphone"));
    }

    #[test]
    fn other_virtual_devices_are_never_winglides() {
        // Seen on AMRITPAL-PREDAT, 16 Dec 2026.
        assert!(!is_vb_cable_endpoint("SteelSeries Sonar - Gaming", "SteelSeries Sonar Virtual Audio Device"));
        assert!(!is_vb_cable_endpoint("SteelSeries Sonar - Chat", "SteelSeries Sonar Virtual Audio Device"));
        assert!(!is_vb_cable_endpoint("Speakers", "NVIDIA Virtual Audio Device (Wave Extensible) (WDM)"));
        assert!(!is_vb_cable_endpoint("VoiceMeeter Input", "VB-Audio VoiceMeeter VAIO"));
        assert!(!is_vb_cable_endpoint("Hi-Fi Cable Input", "VB-Audio Hi-Fi Cable"));
        assert!(!is_vb_cable_endpoint("Speakers", "Steam Streaming Speakers"));
        assert!(!is_vb_cable_endpoint("Speakers", "Realtek(R) Audio"));
        assert!(!is_vb_cable_endpoint("Internal Speakers", "Realtek(R) Audio"));
    }

    fn ok_findings() -> RepairFindings {
        RepairFindings {
            output: Some("Speakers (Realtek(R) Audio)".into()),
            vb_pipes: 1,
            vb_mics: 1,
            ..Default::default()
        }
    }

    #[test]
    fn nothing_wrong_reads_audio_ok_with_the_speaker_named() {
        let s = repair_summary(&ok_findings());
        assert!(s.starts_with("Audio OK"), "{s}");
        assert!(s.contains("Speakers (Realtek(R) Audio)"), "{s}");
        assert!(s.contains("VB-Cable: 1 pipe, 1 mic"), "{s}");
    }

    #[test]
    fn apps_repair_unmuted_are_named() {
        let f = RepairFindings {
            apps_unmuted: vec!["chrome".into(), "System sounds".into()],
            ..ok_findings()
        };
        let s = repair_summary(&f);
        assert!(s.starts_with("Audio OK"), "{s}");
        assert!(s.contains("unmuted in the volume mixer: chrome, System sounds"), "{s}");
    }

    #[test]
    fn an_app_still_muted_is_never_reported_as_ok() {
        let f = RepairFindings {
            apps_still_muted: vec!["chrome".into()],
            ..ok_findings()
        };
        let s = repair_summary(&f);
        assert!(s.starts_with("Still wrong"), "{s}");
        assert!(s.contains("chrome"), "{s}");
    }

    #[test]
    fn a_speaker_muted_by_someone_else_is_still_wrong() {
        let f = RepairFindings {
            output_muted: true,
            ..ok_findings()
        };
        let s = repair_summary(&f);
        assert!(s.starts_with("Still wrong"), "{s}");
        assert!(s.contains("is muted"), "{s}");
    }

    #[test]
    fn a_speaker_muted_for_streaming_is_explained_not_flagged() {
        let f = RepairFindings {
            output_muted: true,
            output_muted_for_streaming: true,
            ..ok_findings()
        };
        let s = repair_summary(&f);
        assert!(s.starts_with("Audio OK"), "{s}");
        assert!(s.contains("other laptop"), "{s}");
    }

    #[test]
    fn no_speaker_or_the_pipe_as_speaker_is_still_wrong() {
        let none = RepairFindings {
            output: None,
            ..ok_findings()
        };
        assert!(repair_summary(&none).starts_with("Still wrong"));
        let pipe = RepairFindings {
            output: Some("WinGlide Internal Audio Pipe".into()),
            output_is_vb_cable: true,
            ..ok_findings()
        };
        let s = repair_summary(&pipe);
        assert!(s.starts_with("Still wrong"), "{s}");
        assert!(s.contains("not a speaker"), "{s}");
    }

    #[test]
    fn the_summary_never_says_repaired() {
        for f in [
            ok_findings(),
            RepairFindings { apps_still_muted: vec!["chrome".into()], ..ok_findings() },
            RepairFindings { output: None, ..ok_findings() },
        ] {
            assert!(!repair_summary(&f).contains("Repaired"));
        }
    }

    #[test]
    fn a_shared_mic_with_no_pipe_is_still_wrong() {
        // 17 Dec 2026, 09:25: Repair found WinGlide Mic and no pipe, and noted "VB-Cable: 0 pipe"
        // as if all was well. The mic heard nothing.
        let f = RepairFindings {
            vb_pipes: 0,
            ..ok_findings()
        };
        let s = repair_summary(&f);
        assert!(s.starts_with("Still wrong"), "{s}");
        assert!(s.contains("WinGlide Mic has no pipe"), "{s}");
        // No VB-Cable at all is not a fault of the speaker: nothing is shared.
        let none = RepairFindings {
            vb_pipes: 0,
            vb_mics: 0,
            ..ok_findings()
        };
        assert!(repair_summary(&none).starts_with("Audio OK"));
    }

    #[test]
    fn a_pipe_turned_back_on_is_named() {
        let f = RepairFindings {
            pipes_turned_on: vec!["CABLE Input".into()],
            ..ok_findings()
        };
        let s = repair_summary(&f);
        assert!(s.starts_with("Audio OK"), "{s}");
        assert!(s.contains("turned the shared-mic pipe back on: CABLE Input"), "{s}");
    }

    #[test]
    fn audio_restarts_only_when_nothing_plays() {
        assert!(may_restart_audio(&[]));
        assert!(!may_restart_audio(&["chrome".into()]));
        let note = audio_restart_skipped_note(&["chrome".into(), "Spotify".into()]);
        assert!(note.contains("chrome, Spotify"), "{note}");
        assert!(note.contains("restart Windows"), "{note}");
    }

    #[test]
    fn a_disabled_vb_cable_service_means_a_restart_is_pending() {
        assert!(vb_cable_removal_pending(Some(4)));
        assert!(!vb_cable_removal_pending(Some(3)));
        assert!(!vb_cable_removal_pending(None));
    }
}
