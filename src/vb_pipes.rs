//! Which of VB-Cable's playback endpoints WinGlide keeps on, turns off or turns back on.
//!
//! VB-Cable has two playback endpoints on one driver device (`ROOT\MEDIA\000n`): `CABLE Input`,
//! the stereo pipe WinGlide plays the other laptop's microphone into (it comes out of
//! `WinGlide Mic`), and `CABLE In 16ch`, which WinGlide turns off. On 17 Dec 2026
//! (AMRITPAL-PREDAT) the shared microphone went silent after VB-Cable was reinstalled: at
//! 08:05:18 `CABLE Input` was turned off while `CABLE In 16ch` stayed on, then the install script
//! turned `CABLE In 16ch` off by name, and no pipe was left. WinGlide's clean-up counted every
//! VB-Cable endpoint it could not prove was the 16-channel one as a stereo pipe, could not tell
//! the two apart by driver device (they share one), kept the first in registry order and turned
//! the other off. Nothing ever turned a pipe back on, so Audio Repair could only report
//! "VB-Cable: 0 pipe" for an hour and a half. This module decides; `audio_bridge.rs` reads
//! Windows and applies.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/vb_pipes.rs`.

/// `DeviceState` of an endpoint under `MMDevices\Audio\Render\{guid}`: on.
pub const DEVICE_STATE_ACTIVE: u32 = 0x0000_0001;
/// What `SetEndpointVisibility(false)` and WinGlide's install script leave: present, but off.
pub const DEVICE_STATE_HIDDEN: u32 = 0x1000_0001;

/// Whether Windows offers the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    On,
    Off,
}

/// `On` or `Off` for a present endpoint; `None` for one that is gone or unplugged.
pub fn shown_from_device_state(state: u32) -> Option<Shown> {
    match state {
        DEVICE_STATE_ACTIVE => Some(Shown::On),
        DEVICE_STATE_HIDDEN => Some(Shown::Off),
        _ => None,
    }
}

/// One of VB-Cable's playback endpoints, as read off Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeEndpoint {
    /// `{0.0.0.00000000}.{guid}`
    pub id: String,
    /// The endpoint's own name (`CABLE Input`); empty while Windows has not written it.
    pub desc: String,
    /// The device's name (`VB-Audio Virtual Cable`, or `Internal — Keep Real Speakers Selected`
    /// once WinGlide has labelled its pipe).
    pub iface: String,
    /// The driver device it belongs to (`{1}.ROOT\MEDIA\0002`).
    pub pnp: Option<String>,
    pub shown: Shown,
    /// Channels of its mix format, when Windows could tell (an endpoint that is off cannot be
    /// opened). VB-Cable 3.3.1.7 stores a stereo format for `CABLE In 16ch` too, so this catches
    /// only a 16-channel endpoint someone set to more than two channels.
    pub channels: Option<u16>,
    /// `PKEY_AudioEndpoint_FormFactor`, which the driver declares and Windows keeps while the
    /// endpoint is off: `CABLE Input` is speakers, `CABLE In 16ch` a line output.
    pub form_factor: Option<u32>,
}

/// `PKEY_AudioEndpoint_FormFactor` values (`EndpointFormFactor`). Only a line output changes a
/// decision; speakers is named for the tests.
#[cfg_attr(not(test), allow(dead_code))]
pub const FORM_FACTOR_SPEAKERS: u32 = 1;
pub const FORM_FACTOR_LINE_LEVEL: u32 = 2;

/// What an endpoint is, from what Windows says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeKind {
    /// The stereo pipe (`CABLE Input`, or a name WinGlide gave it).
    Stereo,
    /// `CABLE In 16ch`, by name or by a mix format wider than stereo.
    Wide,
    /// Not enough is known yet (no name, no format): left alone.
    Unknown,
}

pub fn pipe_kind(ep: &PipeEndpoint) -> PipeKind {
    let desc = ep.desc.trim().to_ascii_lowercase();
    let squeezed: String = desc.chars().filter(|c| !c.is_whitespace()).collect();
    if squeezed.contains("16ch") || ep.channels.is_some_and(|ch| ch > 2) {
        return PipeKind::Wide;
    }
    // The driver's own name for the pipe.
    if desc.starts_with("cable input") {
        return PipeKind::Stereo;
    }
    // A name WinGlide gave it. An older WinGlide could give it to the 16-channel endpoint, so it
    // counts only where the driver does not call the endpoint a line output.
    let named_by_winglide = desc.starts_with("winglide internal audio pipe")
        || desc.starts_with("winglide audio bridge")
        || ep
            .iface
            .to_ascii_lowercase()
            .contains("keep real speakers selected");
    if named_by_winglide && ep.form_factor != Some(FORM_FACTOR_LINE_LEVEL) {
        PipeKind::Stereo
    } else {
        PipeKind::Unknown
    }
}

fn has_winglide_name(ep: &PipeEndpoint) -> bool {
    let desc = ep.desc.trim().to_ascii_lowercase();
    desc.starts_with("winglide")
}

fn same_device(a: &Option<String>, b: &str) -> bool {
    a.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(b))
}

/// WinGlide's own microphone (`WinGlide Mic`, the capture side of VB-Cable). Its pipe is turned
/// back on only while it exists, and only the pipe of its driver device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinGlideMic {
    pub pnp: Option<String>,
}

/// One of VB-Cable's recording endpoints that is on (`CABLE Output`, or `WinGlide Mic (<peer>)`
/// once WinGlide has named it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicEndpoint {
    /// Its name with the device's, as Windows lists it: `WinGlide Mic (PEER) (Shared Laptop Microphone)`.
    pub name: String,
    pub pnp: Option<String>,
}

/// WinGlide's microphone: the recording endpoints WinGlide named, or all of VB-Cable's when it
/// named none. Its driver device is known only when they all sit on the same one.
pub fn winglide_mic(mics: &[MicEndpoint]) -> Option<WinGlideMic> {
    let named_by_winglide = |m: &&MicEndpoint| {
        let name = m.name.to_ascii_lowercase();
        name.starts_with("winglide") || name.contains("shared laptop microphone")
    };
    let named: Vec<&MicEndpoint> = mics.iter().filter(named_by_winglide).collect();
    let pool: Vec<&MicEndpoint> = if named.is_empty() {
        mics.iter().collect()
    } else {
        named
    };
    let first = pool.first()?;
    let pnp = first.pnp.as_deref().filter(|p| {
        pool.iter()
            .all(|m| m.pnp.as_deref().is_some_and(|q| q.eq_ignore_ascii_case(p)))
    });
    Some(WinGlideMic {
        pnp: pnp.map(str::to_string),
    })
}

/// What to change. Empty when everything is as it should be, which is every scan after the first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PipePlan {
    /// The pipe WinGlide plays a peer's microphone into.
    pub keep: Option<String>,
    /// Turn it back on: it is off.
    pub show: Option<String>,
    /// Turn off: the 16-channel endpoint, and a pipe left over from another driver device.
    pub hide: Vec<String>,
    /// Give the kept pipe WinGlide's name: it still has the driver's.
    pub rename: Option<String>,
}

/// Decide what to change. Every rule only acts on what is known: an endpoint with no name and no
/// format is never turned off, the pipe is never chosen by registry order, and a pipe is turned
/// off only when it belongs to a different driver device from WinGlide's microphone.
pub fn plan(endpoints: &[PipeEndpoint], mic: Option<&WinGlideMic>) -> PipePlan {
    let mut out = PipePlan::default();

    // The 16-channel endpoint: off, always, and only when it is known to be that one.
    for ep in endpoints {
        if ep.shown == Shown::On && pipe_kind(ep) == PipeKind::Wide {
            out.hide.push(ep.id.clone());
        }
    }

    // The pipe matters only while WinGlide's microphone is there to hear it.
    if let Some(mic) = mic {
        let pipes: Vec<&PipeEndpoint> = endpoints
            .iter()
            .filter(|ep| pipe_kind(ep) == PipeKind::Stereo)
            .collect();
        let kept = match mic.pnp.as_deref() {
            // The pipe of the microphone's own driver device; another device's never plays into it.
            Some(mic_pnp) => best_pipe(
                pipes
                    .iter()
                    .copied()
                    .filter(|ep| same_device(&ep.pnp, mic_pnp)),
            ),
            // Which device the microphone is on is not known: a lone pipe is its pipe, two are a guess.
            None if pipes.len() == 1 => Some(pipes[0]),
            None => None,
        };
        if let Some(kept) = kept {
            out.keep = Some(kept.id.clone());
            if kept.shown == Shown::Off {
                out.show = Some(kept.id.clone());
            }
            if kept
                .desc
                .trim()
                .to_ascii_lowercase()
                .starts_with("cable input")
            {
                out.rename = Some(kept.id.clone());
            }
            if let Some(mic_pnp) = mic.pnp.as_deref() {
                // A pipe left on by another VB-Cable driver device (a reinstall leaves one behind).
                for ep in &pipes {
                    let other_device = ep
                        .pnp
                        .as_deref()
                        .is_some_and(|p| !p.eq_ignore_ascii_case(mic_pnp));
                    if ep.shown == Shown::On && other_device {
                        out.hide.push(ep.id.clone());
                    }
                }
            }
        }
    }

    out.hide.sort_by_key(|id| id.to_ascii_lowercase());
    out.hide.dedup();
    out
}

/// One pipe from several on the same driver device: the one that is on, then the one WinGlide
/// named, then the lowest id, so the answer never depends on the order Windows lists them in.
fn best_pipe<'a>(pipes: impl Iterator<Item = &'a PipeEndpoint>) -> Option<&'a PipeEndpoint> {
    pipes.min_by(|a, b| {
        let rank = |ep: &PipeEndpoint| (ep.shown != Shown::On, !has_winglide_name(ep));
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.id.to_ascii_lowercase().cmp(&b.id.to_ascii_lowercase()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = r"{1}.ROOT\MEDIA\0002";
    const OLD_DEVICE: &str = r"{1}.ROOT\MEDIA\0000";
    // The ids on AMRITPAL-PREDAT, 17 Dec 2026. In registry order the 16-channel one comes first.
    const WIDE_ID: &str = "{0.0.0.00000000}.{12a6a984-8a40-449b-b2ed-065e7eb36538}";
    const PIPE_ID: &str = "{0.0.0.00000000}.{4dca36c6-5921-44f7-a030-79d001e8e55d}";

    fn ep(id: &str, desc: &str, shown: Shown, channels: Option<u16>) -> PipeEndpoint {
        PipeEndpoint {
            id: id.into(),
            desc: desc.into(),
            iface: "VB-Audio Virtual Cable".into(),
            pnp: Some(DEVICE.into()),
            shown,
            channels,
            form_factor: None,
        }
    }

    fn with_form_factor(mut ep: PipeEndpoint, form_factor: u32) -> PipeEndpoint {
        ep.form_factor = Some(form_factor);
        ep
    }

    fn mic() -> WinGlideMic {
        WinGlideMic {
            pnp: Some(DEVICE.into()),
        }
    }

    #[test]
    fn the_device_states_windows_writes_are_read() {
        assert_eq!(shown_from_device_state(1), Some(Shown::On));
        assert_eq!(shown_from_device_state(0x1000_0001), Some(Shown::Off));
        assert_eq!(shown_from_device_state(4), None); // not present
        assert_eq!(shown_from_device_state(8), None); // unplugged
        assert_eq!(shown_from_device_state(0x1000_0004), None);
    }

    #[test]
    fn the_endpoints_are_told_apart_by_name_or_by_format() {
        assert_eq!(
            pipe_kind(&ep(PIPE_ID, "CABLE Input", Shown::On, Some(2))),
            PipeKind::Stereo
        );
        assert_eq!(
            pipe_kind(&ep(PIPE_ID, "CABLE Input", Shown::Off, None)),
            PipeKind::Stereo
        );
        assert_eq!(
            pipe_kind(&ep(PIPE_ID, "WinGlide Audio Bridge", Shown::On, None)),
            PipeKind::Stereo
        );
        assert_eq!(
            pipe_kind(&ep(
                PIPE_ID,
                "WinGlide Internal Audio Pipe",
                Shown::On,
                None
            )),
            PipeKind::Stereo
        );
        assert_eq!(
            pipe_kind(&ep(WIDE_ID, "CABLE In 16ch", Shown::On, None)),
            PipeKind::Wide
        );
        assert_eq!(
            pipe_kind(&ep(WIDE_ID, "CABLE In 16 Ch", Shown::Off, None)),
            PipeKind::Wide
        );
        // An older WinGlide named the 16-channel endpoint like the pipe; its format gives it away.
        assert_eq!(
            pipe_kind(&ep(
                WIDE_ID,
                "WinGlide Internal Audio Pipe",
                Shown::On,
                Some(16)
            )),
            PipeKind::Wide
        );
        // Mid-install, before Windows has written the names: nothing is known.
        assert_eq!(
            pipe_kind(&ep(WIDE_ID, "", Shown::On, None)),
            PipeKind::Unknown
        );
        assert_eq!(
            pipe_kind(&ep(PIPE_ID, "Speakers", Shown::On, None)),
            PipeKind::Unknown
        );
        assert_eq!(
            pipe_kind(&ep(PIPE_ID, "Speakers", Shown::On, Some(2))),
            PipeKind::Unknown
        );
    }

    #[test]
    fn the_pipe_winglide_labelled_is_known_by_its_device_label() {
        let mut renamed = ep(PIPE_ID, "Speakers", Shown::On, None);
        // The em dash written by a PowerShell script reads back garbled.
        renamed.iface = "Internal \u{e2}\u{20ac}\u{201d} Keep Real Speakers Selected".into();
        assert_eq!(pipe_kind(&renamed), PipeKind::Stereo);
    }

    #[test]
    fn the_pipe_turned_off_beside_the_16_channel_one_is_turned_back_on() {
        // 17 Dec 2026, 08:05:25: the install script found this and turned the 16-channel one off.
        let eps = [
            ep(WIDE_ID, "CABLE In 16ch", Shown::On, Some(16)),
            ep(PIPE_ID, "CABLE Input", Shown::Off, None),
        ];
        let p = plan(&eps, Some(&mic()));
        assert_eq!(p.hide, vec![WIDE_ID.to_string()]);
        assert_eq!(p.show.as_deref(), Some(PIPE_ID));
        assert_eq!(p.keep.as_deref(), Some(PIPE_ID));
        assert_eq!(p.rename.as_deref(), Some(PIPE_ID));
    }

    #[test]
    fn both_turned_off_leaves_the_16_channel_one_off_and_turns_the_pipe_on() {
        // What Audio Repair found at 09:25 on 17 Dec: "VB-Cable: 0 pipe".
        let eps = [
            ep(WIDE_ID, "CABLE In 16ch", Shown::Off, None),
            ep(PIPE_ID, "CABLE Input", Shown::Off, None),
        ];
        let p = plan(&eps, Some(&mic()));
        assert!(p.hide.is_empty(), "{p:?}");
        assert_eq!(p.show.as_deref(), Some(PIPE_ID));
    }

    #[test]
    fn mid_install_nothing_is_turned_off_on_a_guess() {
        // Neither endpoint has a name or a format yet. The old clean-up kept the first in
        // registry order (the 16-channel one) and turned `CABLE Input` off.
        let eps = [
            ep(WIDE_ID, "", Shown::On, None),
            ep(PIPE_ID, "", Shown::On, None),
        ];
        let p = plan(&eps, Some(&mic()));
        assert_eq!(p, PipePlan::default());
        // Only the pipe is known yet: it is kept, the unknown one is left alone.
        let eps = [
            ep(WIDE_ID, "", Shown::On, None),
            ep(PIPE_ID, "CABLE Input", Shown::On, Some(2)),
        ];
        let p = plan(&eps, Some(&mic()));
        assert!(p.hide.is_empty(), "{p:?}");
        assert_eq!(p.keep.as_deref(), Some(PIPE_ID));
        assert_eq!(p.show, None);
    }

    #[test]
    fn nothing_changes_once_it_is_right() {
        let eps = [
            ep(WIDE_ID, "CABLE In 16ch", Shown::Off, None),
            ep(PIPE_ID, "WinGlide Audio Bridge", Shown::On, Some(2)),
        ];
        let p = plan(&eps, Some(&mic()));
        assert_eq!(
            p,
            PipePlan {
                keep: Some(PIPE_ID.into()),
                ..PipePlan::default()
            }
        );
    }

    #[test]
    fn the_16_channel_endpoint_is_never_turned_on() {
        let eps = [ep(WIDE_ID, "CABLE In 16ch", Shown::Off, None)];
        let p = plan(&eps, Some(&mic()));
        assert_eq!(p, PipePlan::default());
        // Named like the pipe by an older WinGlide, but known to be 16 channels.
        let eps = [ep(
            WIDE_ID,
            "WinGlide Internal Audio Pipe",
            Shown::Off,
            Some(16),
        )];
        assert_eq!(plan(&eps, Some(&mic())), PipePlan::default());
    }

    #[test]
    fn without_winglides_mic_a_pipe_that_is_off_stays_off() {
        // VB-Cable put there for something else, or WinGlide's mic not set up yet.
        let eps = [
            ep(WIDE_ID, "CABLE In 16ch", Shown::Off, None),
            ep(PIPE_ID, "CABLE Input", Shown::Off, None),
        ];
        let p = plan(&eps, None);
        assert_eq!(p.show, None);
        assert!(p.hide.is_empty());
    }

    #[test]
    fn a_pipe_left_from_another_driver_device_is_turned_off_and_the_mics_own_kept() {
        let mut stale = ep(
            "{0.0.0.00000000}.{0aaa0000-0000-0000-0000-000000000000}",
            "WinGlide Internal Audio Pipe",
            Shown::On,
            Some(2),
        );
        stale.pnp = Some(OLD_DEVICE.into());
        let eps = [
            stale.clone(),
            ep(PIPE_ID, "CABLE Input", Shown::On, Some(2)),
        ];
        let p = plan(&eps, Some(&mic()));
        assert_eq!(p.keep.as_deref(), Some(PIPE_ID));
        assert_eq!(p.hide, vec![stale.id.clone()]);
        assert_eq!(p.rename.as_deref(), Some(PIPE_ID));
    }

    #[test]
    fn two_pipes_and_no_way_to_tell_which_the_mic_uses_are_both_left_on() {
        let mut other = ep(
            "{0.0.0.00000000}.{0aaa0000-0000-0000-0000-000000000000}",
            "CABLE Input",
            Shown::On,
            Some(2),
        );
        other.pnp = Some(OLD_DEVICE.into());
        let eps = [other, ep(PIPE_ID, "CABLE Input", Shown::On, Some(2))];
        let unknown_device = WinGlideMic { pnp: None };
        let p = plan(&eps, Some(&unknown_device));
        assert!(p.hide.is_empty(), "{p:?}");
    }

    #[test]
    fn a_pipe_of_another_driver_device_is_not_turned_on_for_the_mic() {
        let mut stale = ep(PIPE_ID, "CABLE Input", Shown::Off, None);
        stale.pnp = Some(OLD_DEVICE.into());
        let p = plan(&[stale], Some(&mic()));
        assert_eq!(p.show, None);
    }

    #[test]
    fn the_drivers_own_name_outranks_its_form_factor() {
        // VB-Cable 3.3.1.7 declares CABLE Input as speakers and CABLE In 16ch as a line output;
        // another version may not, and its names are the driver's own.
        let input = with_form_factor(
            ep(PIPE_ID, "CABLE Input", Shown::On, None),
            FORM_FACTOR_LINE_LEVEL,
        );
        assert_eq!(pipe_kind(&input), PipeKind::Stereo);
        let wide = with_form_factor(
            ep(WIDE_ID, "CABLE In 16ch", Shown::On, None),
            FORM_FACTOR_SPEAKERS,
        );
        assert_eq!(pipe_kind(&wide), PipeKind::Wide);
    }

    #[test]
    fn a_winglide_name_on_a_line_output_is_not_trusted() {
        // An older WinGlide could give the 16-channel endpoint the pipe's name. Its device format
        // reads stereo (both endpoints store 2 channels on AMRITPAL-PREDAT), so only the form
        // factor the driver declares tells it apart.
        let renamed_wide = with_form_factor(
            ep(WIDE_ID, "WinGlide Internal Audio Pipe", Shown::On, Some(2)),
            FORM_FACTOR_LINE_LEVEL,
        );
        assert_eq!(pipe_kind(&renamed_wide), PipeKind::Unknown);
        let pipe = with_form_factor(
            ep(PIPE_ID, "WinGlide Audio Bridge", Shown::On, Some(2)),
            FORM_FACTOR_SPEAKERS,
        );
        assert_eq!(pipe_kind(&pipe), PipeKind::Stereo);
    }

    #[test]
    fn a_hidden_16_channel_endpoint_named_like_the_pipe_is_never_turned_on() {
        let eps = [
            with_form_factor(
                ep(WIDE_ID, "WinGlide Internal Audio Pipe", Shown::Off, None),
                FORM_FACTOR_LINE_LEVEL,
            ),
            with_form_factor(
                ep(PIPE_ID, "CABLE Input", Shown::Off, None),
                FORM_FACTOR_SPEAKERS,
            ),
        ];
        let p = plan(&eps, Some(&mic()));
        assert_eq!(p.show.as_deref(), Some(PIPE_ID), "{p:?}");
        assert!(p.hide.is_empty(), "{p:?}");
    }

    fn mic_ep(name: &str, pnp: Option<&str>) -> MicEndpoint {
        MicEndpoint {
            name: name.into(),
            pnp: pnp.map(Into::into),
        }
    }

    #[test]
    fn winglides_mic_is_the_one_it_named() {
        assert_eq!(winglide_mic(&[]), None);
        let named = mic_ep(
            "WinGlide Mic (AMRITPAL-SCAR16) (Shared Laptop Microphone)",
            Some(DEVICE),
        );
        assert_eq!(winglide_mic(&[named.clone()]), Some(mic()));
        // A cable left behind by an earlier install is not the mic, whichever comes first.
        let leftover = mic_ep("CABLE Output (VB-Audio Virtual Cable)", Some(OLD_DEVICE));
        assert_eq!(
            winglide_mic(&[leftover.clone(), named.clone()]),
            Some(mic())
        );
        assert_eq!(winglide_mic(&[named, leftover]), Some(mic()));
        // Not named yet: VB-Cable's own recording endpoint is the mic.
        let fresh = mic_ep("CABLE Output (VB-Audio Virtual Cable)", Some(DEVICE));
        assert_eq!(winglide_mic(&[fresh]), Some(mic()));
    }

    #[test]
    fn two_mics_on_two_devices_leave_the_device_unknown() {
        let a = mic_ep("CABLE Output (VB-Audio Virtual Cable)", Some(DEVICE));
        let b = mic_ep("CABLE Output (VB-Audio Virtual Cable)", Some(OLD_DEVICE));
        assert_eq!(winglide_mic(&[a, b]), Some(WinGlideMic { pnp: None }));
        let unread = mic_ep("WinGlide Shared Mic (Shared Laptop Microphone)", None);
        assert_eq!(winglide_mic(&[unread]), Some(WinGlideMic { pnp: None }));
    }

    #[test]
    fn the_plan_does_not_depend_on_registry_order() {
        let a = [
            ep(WIDE_ID, "CABLE In 16ch", Shown::On, Some(16)),
            ep(PIPE_ID, "CABLE Input", Shown::Off, None),
        ];
        let b = [a[1].clone(), a[0].clone()];
        assert_eq!(plan(&a, Some(&mic())), plan(&b, Some(&mic())));
    }
}
