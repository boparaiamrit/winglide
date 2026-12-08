//! Non-blocking clipboard synchronization across Windows laptops (UTF-8 text up to 256 KiB and
//! RGBA images up to 4 MiB raw, deduplicated by 64-bit FNV-1a content hash and gated by
//! Win32 `GetClipboardSequenceNumber()` so unchanged clipboards take 0 locks and 0 ms).

use arboard::{Clipboard, ImageData};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::borrow::Cow;
use std::sync::mpsc::{self, Sender};
use std::thread;

pub const MAX_TEXT_BYTES: usize = 256 * 1024;
pub const MAX_IMAGE_RAW_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ClipboardPayload {
    pub hash: u64,
    pub text: Option<String>,
    pub image_b64: Option<String>,
    pub width: u32,
    pub height: u32,
}

pub enum ClipboardJob {
    CaptureForPeer {
        peer_id: String,
        reply: Box<dyn FnOnce(String, ClipboardPayload) + Send + 'static>,
    },
    ApplyFromPeer(ClipboardPayload),
}

/// Dedicated background clipboard thread so Win32 `OpenClipboard` / 4K bitmap hashing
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
                            if let Some(cp) = capture_local_clipboard() {
                                last_seq = clipboard_sequence_number();
                                cached_payload = Some(cp.clone());
                                reply(peer_id, cp);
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

#[cfg(target_os = "macos")]
pub fn clipboard_sequence_number() -> u32 {
    use objc2_app_kit::NSPasteboard;
    let pb = NSPasteboard::generalPasteboard();
    (pb.changeCount() as u64 & 0xFFFF_FFFF) as u32
}

#[cfg(not(any(windows, target_os = "macos")))]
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

pub fn capture_local_clipboard() -> Option<ClipboardPayload> {
    #[cfg(target_os = "macos")]
    if !crate::file_beam::read_clipboard_hdrop().is_empty() {
        // Finder puts both file URLs and the bare filename string on NSPasteboard;
        // let `sync_clipboard_files` transfer the actual file/folder instead of clobbering with text.
        return None;
    }

    let mut cb = Clipboard::new().ok()?;
    let text = cb
        .get_text()
        .ok()
        .filter(|t| !t.is_empty() && t.len() <= MAX_TEXT_BYTES);

    let mut image_b64 = None;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut img_hash_bytes: Vec<u8> = Vec::new();

    if text.is_none()
        && let Ok(img) = cb.get_image()
    {
        let raw = img.bytes.as_ref();
        if !raw.is_empty()
            && raw.len() <= MAX_IMAGE_RAW_BYTES
            && img.width > 0
            && img.height > 0
            && img.width <= 8192
            && img.height <= 8192
        {
            width = img.width as u32;
            height = img.height as u32;
            img_hash_bytes.extend_from_slice(&width.to_le_bytes());
            img_hash_bytes.extend_from_slice(&height.to_le_bytes());
            img_hash_bytes.extend_from_slice(raw);
            image_b64 = Some(STANDARD.encode(raw));
        }
    }

    if text.is_none() && image_b64.is_none() {
        return None;
    }

    let hash = fnv1a_64(&[
        text.as_deref().unwrap_or("").as_bytes(),
        &img_hash_bytes,
    ]);

    Some(ClipboardPayload {
        hash,
        text,
        image_b64,
        width,
        height,
    })
}

pub fn apply_remote_clipboard(payload: &ClipboardPayload) -> bool {
    let Ok(mut cb) = Clipboard::new() else {
        return false;
    };
    let mut applied = false;
    if let Some(b64) = &payload.image_b64
        && payload.width > 0
        && payload.height > 0
        && let Ok(raw) = STANDARD.decode(b64)
        && raw.len()
            == (payload.width as usize)
                .saturating_mul(payload.height as usize)
                .saturating_mul(4)
    {
        let _ = cb.set_image(ImageData {
            width: payload.width as usize,
            height: payload.height as usize,
            bytes: Cow::Owned(raw),
        });
        applied = true;
    }
    if let Some(text) = &payload.text
        && !text.is_empty()
        && text.len() <= MAX_TEXT_BYTES
    {
        let _ = cb.set_text(text.clone());
        applied = true;
    }
    applied
}
