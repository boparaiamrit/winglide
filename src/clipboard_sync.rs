//! Non-blocking clipboard synchronization across Windows laptops: UTF-8 text up to 256 KiB, and
//! pictures sent as PNG (lossless), or as JPEG when a photo is too big for PNG, so a screenshot of
//! a whole screen fits one encrypted frame. Deduplicated by 64-bit FNV-1a content hash and gated by
//! Win32 `GetClipboardSequenceNumber()` so unchanged clipboards take 0 locks and 0 ms.

use arboard::{Clipboard, ImageData};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::borrow::Cow;
use std::sync::mpsc::{self, Sender};
use std::thread;

pub const MAX_TEXT_BYTES: usize = 256 * 1024;
/// Largest picture held in memory as raw RGBA (a 4K x 4K or 8K x 2K screenshot).
pub const MAX_IMAGE_RAW_BYTES: usize = 64 * 1024 * 1024;
/// Widest or tallest picture we sync.
pub const MAX_IMAGE_SIDE: usize = 8192;
/// Encoded picture budget. Its base64 must keep the whole `Clipboard` frame under
/// `MAX_CLIPBOARD_FRAME` (10 MiB), which every WinGlide version enforces when reading: a bigger
/// frame would drop the link.
pub const MAX_IMAGE_ENCODED_BYTES: usize = 7 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ClipboardPayload {
    pub hash: u64,
    pub text: Option<String>,
    /// Raw RGBA (base64) from v0.10.3 and older senders. Received only, never sent.
    pub image_b64: Option<String>,
    /// PNG or JPEG file bytes (base64).
    pub image_file_b64: Option<String>,
    pub width: u32,
    pub height: u32,
}

/// Why a clipboard capture produced nothing to send.
#[derive(Debug, PartialEq, Eq)]
pub enum CaptureMiss {
    /// Another app has the clipboard open: try again at the next crossing.
    Busy,
    /// No text or picture (empty, files only, or a format we do not sync).
    Nothing,
    /// The picture is bigger than WinGlide can send in one frame.
    TooLarge { width: usize, height: usize },
}

pub enum ClipboardJob {
    CaptureForPeer {
        peer_id: String,
        reply: Box<dyn FnOnce(String, ClipboardPayload) + Send + 'static>,
    },
    ApplyFromPeer(ClipboardPayload),
}

/// Dedicated background clipboard thread so Win32 `OpenClipboard` / 4K bitmap encoding
/// NEVER blocks mouse movement or edge crossing by even 1 microsecond!
#[derive(Clone)]
pub struct ClipboardWorker {
    tx: Sender<ClipboardJob>,
}

impl ClipboardWorker {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<ClipboardJob>();
        let _ = thread::Builder::new()
            .name("winglide-clipboard".into())
            .spawn(move || {
                let mut last_seq: u32 = 0;
                let mut cached_payload: Option<ClipboardPayload> = None;
                while let Ok(job) = rx.recv() {
                    match job {
                        ClipboardJob::CaptureForPeer { peer_id, reply } => {
                            let cur_seq = clipboard_sequence_number();
                            if cur_seq != 0 && cur_seq == last_seq {
                                if let Some(cp) = &cached_payload {
                                    reply(peer_id, cp.clone());
                                }
                                continue;
                            }
                            match capture_local_clipboard() {
                                Ok(cp) => {
                                    last_seq = clipboard_sequence_number();
                                    cached_payload = Some(cp.clone());
                                    reply(peer_id, cp);
                                }
                                Err(CaptureMiss::Busy) => {}
                                Err(miss) => {
                                    // Remember the miss so this clipboard is not encoded or logged again.
                                    last_seq = cur_seq;
                                    cached_payload = None;
                                    if let CaptureMiss::TooLarge { width, height } = miss {
                                        crate::secure_input::app_log(format!(
                                            "Clipboard picture {width}x{height} is too large to send to the other laptop (over 7 MB even as JPEG); copy it as a file instead"
                                        ));
                                    }
                                }
                            }
                        }
                        ClipboardJob::ApplyFromPeer(payload) => {
                            if apply_remote_clipboard(&payload) {
                                last_seq = clipboard_sequence_number();
                                cached_payload = Some(payload);
                            }
                        }
                    }
                }
            });
        Self { tx }
    }

    pub fn capture_async<F>(&self, peer_id: String, on_ready: F)
    where
        F: FnOnce(String, ClipboardPayload) + Send + 'static,
    {
        let _ = self.tx.send(ClipboardJob::CaptureForPeer {
            peer_id,
            reply: Box::new(on_ready),
        });
    }

    pub fn apply_async(&self, payload: ClipboardPayload) {
        let _ = self.tx.send(ClipboardJob::ApplyFromPeer(payload));
    }
}

#[cfg(windows)]
pub fn clipboard_sequence_number() -> u32 {
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

#[cfg(not(windows))]
pub fn clipboard_sequence_number() -> u32 {
    0
}

fn fnv1a_64(chunks: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in chunks {
        for &b in *chunk {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

pub fn capture_local_clipboard() -> Result<ClipboardPayload, CaptureMiss> {
    let mut cb = Clipboard::new().map_err(|_| CaptureMiss::Busy)?;
    let text = cb
        .get_text()
        .ok()
        .filter(|t| !t.is_empty() && t.len() <= MAX_TEXT_BYTES);
    if text.is_some() {
        return payload_from_parts(text, None);
    }
    match cb.get_image() {
        Ok(img) => payload_from_parts(None, Some(img)),
        Err(arboard::Error::ClipboardOccupied) => Err(CaptureMiss::Busy),
        Err(_) => Err(CaptureMiss::Nothing),
    }
}

/// Build what we send from the clipboard's text and picture. Text wins when both are present
/// (Office copies carry a picture of the cells as well as their text).
pub fn payload_from_parts(
    text: Option<String>,
    image: Option<ImageData<'_>>,
) -> Result<ClipboardPayload, CaptureMiss> {
    if let Some(text) = text.filter(|t| !t.is_empty() && t.len() <= MAX_TEXT_BYTES) {
        return Ok(ClipboardPayload {
            hash: fnv1a_64(&[text.as_bytes()]),
            text: Some(text),
            image_b64: None,
            image_file_b64: None,
            width: 0,
            height: 0,
        });
    }
    let img = image.ok_or(CaptureMiss::Nothing)?;
    let (w, h) = (img.width, img.height);
    let raw = img.bytes.as_ref();
    if w == 0 || h == 0 || raw.len() != w.saturating_mul(h).saturating_mul(4) {
        return Err(CaptureMiss::Nothing);
    }
    let too_large = CaptureMiss::TooLarge {
        width: w,
        height: h,
    };
    if w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE || raw.len() > MAX_IMAGE_RAW_BYTES {
        return Err(too_large);
    }
    let file = encode_image_file(w as u32, h as u32, raw).ok_or(too_large)?;
    Ok(ClipboardPayload {
        hash: fnv1a_64(&[&(w as u32).to_le_bytes(), &(h as u32).to_le_bytes(), raw]),
        text: None,
        image_b64: None,
        image_file_b64: Some(STANDARD.encode(file)),
        width: w as u32,
        height: h as u32,
    })
}

/// PNG when it fits the frame budget (screenshots, diagrams: lossless); otherwise JPEG at falling
/// quality (photos), with any transparency blended onto white since JPEG has no alpha.
fn encode_image_file(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    use image::codecs::jpeg::JpegEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder};

    let mut png = Vec::new();
    let png_ok =
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
            .write_image(rgba, width, height, ExtendedColorType::Rgba8)
            .is_ok();
    if png_ok && png.len() <= MAX_IMAGE_ENCODED_BYTES {
        return Some(png);
    }
    drop(png);

    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as u32;
            let over_white = |c: u8| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
            [over_white(p[0]), over_white(p[1]), over_white(p[2])]
        })
        .collect();
    for quality in [90u8, 80, 70] {
        let mut jpg = Vec::new();
        let ok = JpegEncoder::new_with_quality(&mut jpg, quality)
            .write_image(&rgb, width, height, ExtendedColorType::Rgb8)
            .is_ok();
        if ok && jpg.len() <= MAX_IMAGE_ENCODED_BYTES {
            return Some(jpg);
        }
    }
    None
}

/// The picture a payload carries, as RGBA: a PNG/JPEG file, or raw RGBA from an older peer.
pub fn decode_payload_image(payload: &ClipboardPayload) -> Option<ImageData<'static>> {
    if let Some(b64) = &payload.image_file_b64 {
        return decode_image_file(&STANDARD.decode(b64).ok()?);
    }
    let raw = STANDARD.decode(payload.image_b64.as_ref()?).ok()?;
    let (w, h) = (payload.width as usize, payload.height as usize);
    if w == 0 || h == 0 || raw.len() != w.saturating_mul(h).saturating_mul(4) {
        return None;
    }
    Some(ImageData {
        width: w,
        height: h,
        bytes: Cow::Owned(raw),
    })
}

fn decode_image_file(bytes: &[u8]) -> Option<ImageData<'static>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE as u32);
    limits.max_image_height = Some(MAX_IMAGE_SIDE as u32);
    limits.max_alloc = Some(2 * MAX_IMAGE_RAW_BYTES as u64);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.into_rgba8();
    let (w, h) = rgba.dimensions();
    Some(ImageData {
        width: w as usize,
        height: h as usize,
        bytes: Cow::Owned(rgba.into_raw()),
    })
}

pub fn apply_remote_clipboard(payload: &ClipboardPayload) -> bool {
    let Ok(mut cb) = Clipboard::new() else {
        return false;
    };
    if let Some(text) = payload
        .text
        .as_ref()
        .filter(|t| !t.is_empty() && t.len() <= MAX_TEXT_BYTES)
    {
        return cb.set_text(text.clone()).is_ok();
    }
    match decode_payload_image(payload) {
        Some(img) => cb.set_image(img).is_ok(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MAX_CLIPBOARD_FRAME, WireMsg, decode_wire_payload, encode_wire_payload};

    fn to_wire(p: &ClipboardPayload) -> WireMsg {
        WireMsg::Clipboard {
            hash: p.hash,
            text: p.text.clone(),
            image_zlib_b64: p.image_b64.clone(),
            image_file_b64: p.image_file_b64.clone(),
            width: p.width,
            height: p.height,
        }
    }

    /// Bytes `read_encrypted_msg_reuse` checks against its limit: counter + sealed payload + tag.
    fn frame_body_len(p: &ClipboardPayload) -> usize {
        let mut out = Vec::new();
        encode_wire_payload(&to_wire(p), &mut out).unwrap();
        4 + out.len() + 16
    }

    fn image(w: usize, h: usize, px: &[u8]) -> Option<ImageData<'_>> {
        Some(ImageData {
            width: w,
            height: h,
            bytes: Cow::Borrowed(px),
        })
    }

    /// A screen: title bar, side bar, rows of text strokes, a gradient footer.
    fn screenshot(w: usize, h: usize) -> Vec<u8> {
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let rgb = if y < 48 {
                    [32, 32, 40]
                } else if x < 280 {
                    [243, 243, 243]
                } else if y > h - 120 {
                    [(x * 255 / w) as u8, 120, (255 - x * 255 / w) as u8]
                } else if (y / 22) % 2 == 0 && (x / 7) % 3 != 0 && x % 640 < 520 {
                    [30, 30, 30]
                } else {
                    [255, 255, 255]
                };
                let i = (y * w + x) * 4;
                px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        px
    }

    /// A photo: smooth colour gradients with grain, which PNG cannot squeeze into one frame.
    fn photo(w: usize, h: usize) -> Vec<u8> {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let base = [
                    (x * 200 / w) as i32 + 30,
                    (y * 200 / h) as i32 + 30,
                    ((x + y) * 100 / (w + h)) as i32 + 80,
                ];
                let i = (y * w + x) * 4;
                for (c, b) in base.iter().enumerate() {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    px[i + c] = (b + (seed & 31) as i32 - 16).clamp(0, 255) as u8;
                }
                px[i + 3] = 255;
            }
        }
        px
    }

    #[test]
    fn screenshot_of_a_whole_screen_is_sent_and_arrives_pixel_exact() {
        let (w, h) = (2560, 1440);
        let px = screenshot(w, h);
        let p = payload_from_parts(None, image(w, h, &px)).expect("a 2560x1440 screenshot is sent");
        assert!(
            frame_body_len(&p) <= MAX_CLIPBOARD_FRAME,
            "frame {} B must fit the {MAX_CLIPBOARD_FRAME} B limit",
            frame_body_len(&p)
        );
        let got = decode_payload_image(&p).expect("the other laptop decodes it");
        assert_eq!((got.width, got.height), (w, h));
        assert!(
            got.bytes.as_ref() == px.as_slice(),
            "screenshots stay lossless"
        );
    }

    #[test]
    fn photo_too_big_for_png_falls_back_to_jpeg_and_still_fits_one_frame() {
        let (w, h) = (3000, 2000);
        let px = photo(w, h);
        let p = payload_from_parts(None, image(w, h, &px)).expect("a 6-megapixel photo is sent");
        let file = STANDARD
            .decode(p.image_file_b64.as_ref().expect("sent as an image file"))
            .unwrap();
        assert_eq!(&file[..3], &[0xFF, 0xD8, 0xFF], "falls back to JPEG");
        assert!(frame_body_len(&p) <= MAX_CLIPBOARD_FRAME);
        let got = decode_payload_image(&p).expect("the other laptop decodes it");
        assert_eq!((got.width, got.height), (w, h));
        let (mut err, mut n) = (0u64, 0u64);
        for (a, b) in px
            .as_chunks::<4>()
            .0
            .iter()
            .zip(got.bytes.as_chunks::<4>().0)
        {
            for c in 0..3 {
                err += (a[c] as i32 - b[c] as i32).unsigned_abs() as u64;
                n += 1;
            }
        }
        let mae = err as f64 / n as f64;
        assert!(
            mae < 12.0,
            "JPEG stays close to the photo (mean error {mae:.1})"
        );
    }

    #[test]
    fn picture_wider_than_8192_is_refused_not_sent() {
        let (w, h) = (9000, 2);
        let px = vec![255u8; w * h * 4];
        assert_eq!(
            payload_from_parts(None, image(w, h, &px)).unwrap_err(),
            CaptureMiss::TooLarge {
                width: w,
                height: h
            }
        );
    }

    #[test]
    fn text_wins_over_a_picture_of_the_same_copy() {
        let px = vec![255u8; 4 * 4 * 4];
        let p = payload_from_parts(Some("hello".into()), image(4, 4, &px)).unwrap();
        assert_eq!(p.text.as_deref(), Some("hello"));
        assert!(decode_payload_image(&p).is_none());
    }

    #[test]
    fn raw_rgba_picture_from_an_older_peer_still_applies() {
        let raw: Vec<u8> = (0..2 * 2 * 4).map(|i| i as u8).collect();
        let p = ClipboardPayload {
            hash: 1,
            text: None,
            image_b64: Some(STANDARD.encode(&raw)),
            image_file_b64: None,
            width: 2,
            height: 2,
        };
        let got = decode_payload_image(&p).expect("legacy raw picture decodes");
        assert_eq!((got.width, got.height), (2, 2));
        assert_eq!(got.bytes.as_ref(), raw.as_slice());
    }

    #[test]
    fn clipboard_frames_from_older_peers_parse_and_new_ones_roundtrip() {
        let old = br#"{"type":"clipboard","hash":7,"text":"hi"}"#;
        match decode_wire_payload(old).unwrap() {
            WireMsg::Clipboard {
                text,
                image_file_b64,
                ..
            } => {
                assert_eq!(text.as_deref(), Some("hi"));
                assert!(image_file_b64.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
        let px = screenshot(64, 64);
        let p = payload_from_parts(None, image(64, 64, &px)).unwrap();
        let mut out = Vec::new();
        encode_wire_payload(&to_wire(&p), &mut out).unwrap();
        match decode_wire_payload(&out).unwrap() {
            WireMsg::Clipboard { image_file_b64, .. } => {
                assert_eq!(image_file_b64, p.image_file_b64)
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
