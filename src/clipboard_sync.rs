//! Clipboard synchronization across Windows laptops (UTF-8 text up to 256 KiB and
//! RGBA images up to 4 MiB raw, deduplicated by 64-bit FNV-1a content hash).

use arboard::{Clipboard, ImageData};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::borrow::Cow;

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
    let mut cb = Clipboard::new().ok()?;
    let text = cb
        .get_text()
        .ok()
        .filter(|t| !t.is_empty() && t.len() <= MAX_TEXT_BYTES);

    let mut image_b64 = None;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut img_hash_bytes: Vec<u8> = Vec::new();

    if let Ok(img) = cb.get_image() {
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
        && raw.len() == (payload.width as usize).saturating_mul(payload.height as usize).saturating_mul(4)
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
