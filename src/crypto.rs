//! Authenticated cryptography for WinGlide:
//! 1. 6-digit PIN Encrypted Key Exchange (EKE over X25519 + SHA-512 + HMAC-SHA256)
//!    - Offline dictionary attacks are impossible (ephemeral Curve25519 shares are PIN-masked).
//!    - Online guessing is capped to 1 attempt per 60-second code.
//! 2. Per-link forward-secret X25519 + pre-shared 256-bit token handshake + ChaCha20-Poly1305 AEAD frames.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256, Sha512};
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

type HmacSha256 = Hmac<Sha256>;

pub const PREAMBLE_LEN: usize = 62;
pub const LINK_MAGIC: &[u8; 5] = b"WGLID";
pub const LINK_VERSION: u8 = 0x01;

pub fn b64_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn b64_decode_exact<const N: usize>(text: &str) -> Option<[u8; N]> {
    let decoded = URL_SAFE_NO_PAD.decode(text).ok()?;
    if decoded.len() != N || URL_SAFE_NO_PAD.encode(&decoded) != text {
        return None;
    }
    decoded.try_into().ok()
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    OsRng.fill_bytes(&mut out);
    out
}

pub fn generate_machine_id() -> String {
    loop {
        let raw = random_bytes::<16>();
        if raw.iter().any(|&b| b != 0) {
            return b64_encode(&raw);
        }
    }
}

pub fn is_valid_machine_id(id: &str) -> bool {
    b64_decode_exact::<16>(id).is_some_and(|b| b.iter().any(|&x| x != 0))
}

#[allow(dead_code)]
pub fn is_valid_token(token: &str) -> bool {
    b64_decode_exact::<32>(token).is_some()
}

pub fn generate_six_digit_pin() -> String {
    let mut b = [0u8; 4];
    OsRng.fill_bytes(&mut b);
    let n = u32::from_le_bytes(b) % 1_000_000;
    format!("{n:06}")
}

#[allow(dead_code)]
pub fn generate_pair_id() -> String {
    let raw = random_bytes::<16>();
    let mut hex = String::with_capacity(32);
    for byte in raw {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn xor32(a: [u8; 32], b: [u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = a[i] ^ b[i];
    }
    out
}

fn pin_mask(role: &[u8], pair_id: &str, nonce: &[u8; 16], pin: &str) -> [u8; 32] {
    let mut h = Sha512::new();
    h.update(b"winglide-eke-mask-v1:");
    h.update(role);
    h.update(b":");
    h.update(pair_id.as_bytes());
    h.update(nonce);
    h.update(pin.as_bytes());
    let digest = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest[..32]);
    out
}

#[derive(Clone, Debug)]
pub struct PairIdentity {
    pub id: String,
    pub name: String,
    pub port: u16,
    pub hw_mac: String,
}

#[allow(clippy::too_many_arguments)]
fn derive_pair_materials(
    pair_id: &str,
    nonce: &[u8; 16],
    shared: &[u8; 32],
    pub_a: &[u8; 32],
    pub_b: &[u8; 32],
    req: &PairIdentity,
    host: &PairIdentity,
) -> ([u8; 32], [u8; 32], [u8; 32], String) {
    let mut h = Sha512::new();
    h.update(b"winglide-pair-isk-v1");
    h.update((pair_id.len() as u32).to_be_bytes());
    h.update(pair_id.as_bytes());
    h.update(nonce);
    h.update(shared);
    h.update(pub_a);
    h.update(pub_b);
    for ident in [req, host] {
        h.update((ident.id.len() as u32).to_be_bytes());
        h.update(ident.id.as_bytes());
        h.update((ident.name.len() as u32).to_be_bytes());
        h.update(ident.name.as_bytes());
        h.update(ident.port.to_be_bytes());
    }
    let isk = h.finalize();

    let mac_tag = |label: &[u8], extra: &[u8]| -> [u8; 32] {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(&isk).expect("hmac key");
        mac.update(label);
        mac.update(extra);
        mac.finalize().into_bytes().into()
    };

    let tag_b = mac_tag(b"winglide-host-confirm", pub_b);
    let tag_a = mac_tag(b"winglide-req-confirm", pub_a);
    let tag_done = mac_tag(b"winglide-pair-done", pair_id.as_bytes());

    let hk = Hkdf::<Sha256>::new(Some(nonce), &isk);
    let mut token_bytes = [0u8; 32];
    hk.expand(b"winglide-pair-token-v1", &mut token_bytes)
        .expect("hkdf expand");
    (tag_b, tag_a, tag_done, b64_encode(&token_bytes))
}

pub struct PairClientState {
    pair_id: String,
    pin: String,
    nonce: [u8; 16],
    secret_a: [u8; 32],
    pub_a: [u8; 32],
    req_ident: PairIdentity,
}

pub struct PairClientVerified {
    pub host_ident: PairIdentity,
    pub token: String,
    pub tag_a_b64: String,
    expected_done: [u8; 32],
}

impl PairClientState {
    pub fn start(pair_id: String, pin: String, req_ident: PairIdentity) -> (Self, String, String) {
        let nonce = random_bytes::<16>();
        let secret_a = random_bytes::<32>();
        let pub_a = x25519(secret_a, X25519_BASEPOINT_BYTES);
        let masked_a = xor32(pub_a, pin_mask(b"init", &pair_id, &nonce, &pin));
        let nonce_b64 = b64_encode(&nonce);
        let share_b64 = b64_encode(&masked_a);
        (
            Self {
                pair_id,
                pin,
                nonce,
                secret_a,
                pub_a,
                req_ident,
            },
            nonce_b64,
            share_b64,
        )
    }

    pub fn verify_answer(
        self,
        masked_b_b64: &str,
        tag_b_b64: &str,
        host_ident: PairIdentity,
    ) -> Result<PairClientVerified, &'static str> {
        if !is_valid_machine_id(&host_ident.id) || host_ident.id == self.req_ident.id {
            return Err("Invalid or duplicate machine identity");
        }
        let masked_b = b64_decode_exact::<32>(masked_b_b64).ok_or("Invalid peer share")?;
        let got_tag_b = b64_decode_exact::<32>(tag_b_b64).ok_or("Invalid confirmation tag")?;
        let pub_b = xor32(masked_b, pin_mask(b"resp", &self.pair_id, &self.nonce, &self.pin));
        let shared = x25519(self.secret_a, pub_b);
        if shared.iter().all(|&b| b == 0) {
            return Err("Rejected low-order Curve25519 point");
        }
        let (expected_b, tag_a, expected_done, token) = derive_pair_materials(
            &self.pair_id,
            &self.nonce,
            &shared,
            &self.pub_a,
            &pub_b,
            &self.req_ident,
            &host_ident,
        );
        if !constant_time_eq(&got_tag_b, &expected_b) {
            return Err("Wrong 6-digit pairing code");
        }
        Ok(PairClientVerified {
            host_ident,
            token,
            tag_a_b64: b64_encode(&tag_a),
            expected_done,
        })
    }
}

impl PairClientVerified {
    pub fn verify_done(&self, tag_done_b64: &str) -> Result<(), &'static str> {
        let got = b64_decode_exact::<32>(tag_done_b64).ok_or("Malformed completion receipt")?;
        if !constant_time_eq(&got, &self.expected_done) {
            return Err("Host completion tag failed verification");
        }
        Ok(())
    }
}

pub struct PairHostPending {
    pub req_ident: PairIdentity,
    pub token: String,
    expected_tag_a: [u8; 32],
    pub tag_done_b64: String,
}

pub fn host_answer_start(
    pair_id: &str,
    pin: &str,
    nonce_b64: &str,
    masked_a_b64: &str,
    req_ident: PairIdentity,
    host_ident: &PairIdentity,
) -> Result<(PairHostPending, String, String), &'static str> {
    if !is_valid_machine_id(&req_ident.id) || req_ident.id == host_ident.id {
        return Err("Invalid requester identity");
    }
    let nonce = b64_decode_exact::<16>(nonce_b64).ok_or("Invalid pairing nonce")?;
    let masked_a = b64_decode_exact::<32>(masked_a_b64).ok_or("Invalid requester share")?;
    let pub_a = xor32(masked_a, pin_mask(b"init", pair_id, &nonce, pin));

    let secret_b = random_bytes::<32>();
    let pub_b = x25519(secret_b, X25519_BASEPOINT_BYTES);
    let shared = x25519(secret_b, pub_a);
    if shared.iter().all(|&b| b == 0) {
        return Err("Rejected low-order share");
    }

    let masked_b = xor32(pub_b, pin_mask(b"resp", pair_id, &nonce, pin));
    let (tag_b, expected_tag_a, tag_done, token) = derive_pair_materials(
        pair_id, &nonce, &shared, &pub_a, &pub_b, &req_ident, host_ident,
    );

    Ok((
        PairHostPending {
            req_ident,
            token,
            expected_tag_a,
            tag_done_b64: b64_encode(&tag_done),
        },
        b64_encode(&masked_b),
        b64_encode(&tag_b),
    ))
}

impl PairHostPending {
    pub fn verify_confirm(&self, tag_a_b64: &str) -> Result<(), &'static str> {
        let got = b64_decode_exact::<32>(tag_a_b64).ok_or("Wrong code or cancelled")?;
        if !constant_time_eq(&got, &self.expected_tag_a) {
            return Err("Wrong 6-digit code");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Encrypted TCP Link Preamble & ChaCha20-Poly1305 Frame Ciphers
// ---------------------------------------------------------------------------

pub fn key_id_from_token(token: &str) -> [u8; 16] {
    let hk = Hkdf::<Sha256>::new(Some(b"winglide-link-v1"), token.as_bytes());
    let mut out = [0u8; 16];
    hk.expand(b"winglide-key-id", &mut out).expect("hkdf key_id");
    out
}

#[derive(Clone, Copy, Debug)]
pub struct Preamble {
    pub nonce_prefix: [u8; 8],
    pub key_id: [u8; 16],
    pub pub_share: [u8; 32],
}

impl Preamble {
    pub fn encode(&self) -> [u8; PREAMBLE_LEN] {
        let mut buf = [0u8; PREAMBLE_LEN];
        buf[0..5].copy_from_slice(LINK_MAGIC);
        buf[5] = LINK_VERSION;
        buf[6..14].copy_from_slice(&self.nonce_prefix);
        buf[14..30].copy_from_slice(&self.key_id);
        buf[30..62].copy_from_slice(&self.pub_share);
        buf
    }

    pub fn decode(buf: &[u8; PREAMBLE_LEN]) -> Result<Self, &'static str> {
        if &buf[0..5] != LINK_MAGIC {
            return Err("Not a WinGlide link preamble");
        }
        if buf[5] != LINK_VERSION {
            return Err("Protocol version mismatch");
        }
        let mut nonce_prefix = [0u8; 8];
        let mut key_id = [0u8; 16];
        let mut pub_share = [0u8; 32];
        nonce_prefix.copy_from_slice(&buf[6..14]);
        key_id.copy_from_slice(&buf[14..30]);
        pub_share.copy_from_slice(&buf[30..62]);
        Ok(Self {
            nonce_prefix,
            key_id,
            pub_share,
        })
    }
}

pub struct FrameSealer {
    cipher: ChaCha20Poly1305,
    prefix: [u8; 8],
    counter: u32,
}

pub struct FrameOpener {
    cipher: ChaCha20Poly1305,
    prefix: [u8; 8],
    expected_counter: u32,
}

impl FrameSealer {
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| "Frame counter exhausted".to_string())?;
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0..8].copy_from_slice(&self.prefix);
        nonce_bytes[8..12].copy_from_slice(&self.counter.to_be_bytes());
        let ciphertext = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
            .map_err(|_| "AEAD seal failed".to_string())?;
        let body_len = (4 + ciphertext.len()) as u32;
        let mut frame = Vec::with_capacity(4 + body_len as usize);
        frame.extend_from_slice(&body_len.to_be_bytes());
        frame.extend_from_slice(&self.counter.to_be_bytes());
        frame.extend_from_slice(&ciphertext);
        Ok(frame)
    }
}

impl FrameOpener {
    pub fn open(&mut self, counter: u32, ciphertext_and_tag: &[u8]) -> Result<Vec<u8>, String> {
        let want = self
            .expected_counter
            .checked_add(1)
            .ok_or_else(|| "Receive counter exhausted".to_string())?;
        if counter != want {
            return Err(format!("Out-of-order frame counter: got {counter}, expected {want}"));
        }
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0..8].copy_from_slice(&self.prefix);
        nonce_bytes[8..12].copy_from_slice(&counter.to_be_bytes());
        let plaintext = self
            .cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext_and_tag)
            .map_err(|_| "Frame authentication failed".to_string())?;
        self.expected_counter = want;
        Ok(plaintext)
    }
}

pub fn derive_link_ciphers(
    token: &str,
    my_secret: [u8; 32],
    init_pre: &Preamble,
    resp_pre: &Preamble,
    is_initiator: bool,
) -> Result<(FrameSealer, FrameOpener), &'static str> {
    if init_pre.nonce_prefix == resp_pre.nonce_prefix {
        return Err("Duplicate link nonce prefix");
    }
    let peer_pub = if is_initiator {
        resp_pre.pub_share
    } else {
        init_pre.pub_share
    };
    let shared = x25519(my_secret, peer_pub);
    if shared.iter().all(|&b| b == 0) {
        return Err("Low-order link share");
    }

    let mut ikm = Vec::with_capacity(token.len() + 32);
    ikm.extend_from_slice(token.as_bytes());
    ikm.extend_from_slice(&shared);
    let hk = Hkdf::<Sha256>::new(Some(b"winglide-link-v1"), &ikm);

    let derive_dir = |dir: u8| -> ChaCha20Poly1305 {
        let mut info = Vec::with_capacity(112);
        info.extend_from_slice(b"winglide-frames");
        info.push(LINK_VERSION);
        info.extend_from_slice(&init_pre.key_id);
        info.extend_from_slice(&init_pre.nonce_prefix);
        info.extend_from_slice(&resp_pre.nonce_prefix);
        info.extend_from_slice(&init_pre.pub_share);
        info.extend_from_slice(&resp_pre.pub_share);
        info.push(dir);
        let mut key_bytes = [0u8; 32];
        hk.expand(&info, &mut key_bytes).expect("hkdf frame key");
        ChaCha20Poly1305::new(Key::from_slice(&key_bytes))
    };

    let c_i2r = derive_dir(0x01);
    let c_r2i = derive_dir(0x02);

    if is_initiator {
        Ok((
            FrameSealer {
                cipher: c_i2r,
                prefix: init_pre.nonce_prefix,
                counter: 0,
            },
            FrameOpener {
                cipher: c_r2i,
                prefix: resp_pre.nonce_prefix,
                expected_counter: 0,
            },
        ))
    } else {
        Ok((
            FrameSealer {
                cipher: c_r2i,
                prefix: resp_pre.nonce_prefix,
                counter: 0,
            },
            FrameOpener {
                cipher: c_i2r,
                prefix: init_pre.nonce_prefix,
                expected_counter: 0,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_digit_eke_pairing_roundtrip_and_wrong_pin_rejection() {
        let req_id = PairIdentity {
            id: generate_machine_id(),
            name: "Laptop-Left".into(),
            port: 24840,
            hw_mac: String::new(),
        };
        let host_id = PairIdentity {
            id: generate_machine_id(),
            name: "Laptop-Center".into(),
            port: 24840,
            hw_mac: String::new(),
        };
        let pair_id = generate_pair_id();
        let pin = "482910";

        let (client, nonce_b64, masked_a) =
            PairClientState::start(pair_id.clone(), pin.into(), req_id.clone());
        let (host_pending, masked_b, tag_b) =
            host_answer_start(&pair_id, pin, &nonce_b64, &masked_a, req_id.clone(), &host_id)
                .expect("host answer");

        let verified = client
            .verify_answer(&masked_b, &tag_b, host_id.clone())
            .expect("client verify");
        host_pending
            .verify_confirm(&verified.tag_a_b64)
            .expect("host confirm");
        verified
            .verify_done(&host_pending.tag_done_b64)
            .expect("client done");
        assert_eq!(verified.token, host_pending.token);
        assert!(is_valid_token(&verified.token));

        // Wrong PIN must fail verification
        let pair_id2 = generate_pair_id();
        let (bad_client, nonce2, masked_a2) =
            PairClientState::start(pair_id2.clone(), "000000".into(), req_id);
        let (_, masked_b2, tag_b2) =
            host_answer_start(&pair_id2, "999999", &nonce2, &masked_a2, bad_client.req_ident.clone(), &host_id)
                .expect("host answer 2");
        assert!(bad_client.verify_answer(&masked_b2, &tag_b2, host_id).is_err());
    }

    #[test]
    fn chacha20_link_frames_seal_open_and_reject_tamper() {
        let token = b64_encode(&random_bytes::<32>());
        let key_id = key_id_from_token(&token);
        let sec_i = random_bytes::<32>();
        let sec_r = random_bytes::<32>();
        let pre_i = Preamble {
            nonce_prefix: random_bytes::<8>(),
            key_id,
            pub_share: x25519(sec_i, X25519_BASEPOINT_BYTES),
        };
        let pre_r = Preamble {
            nonce_prefix: random_bytes::<8>(),
            key_id,
            pub_share: x25519(sec_r, X25519_BASEPOINT_BYTES),
        };
        let (mut seal_i, mut open_i) =
            derive_link_ciphers(&token, sec_i, &pre_i, &pre_r, true).unwrap();
        let (mut seal_r, mut open_r) =
            derive_link_ciphers(&token, sec_r, &pre_i, &pre_r, false).unwrap();

        let f1 = seal_i.seal(b"hello center laptop").unwrap();
        let cnt = u32::from_be_bytes(f1[4..8].try_into().unwrap());
        let plain = open_r.open(cnt, &f1[8..]).unwrap();
        assert_eq!(plain, b"hello center laptop");

        let mut f2 = seal_r.seal(b"welcome").unwrap();
        f2[10] ^= 0xFF;
        let cnt2 = u32::from_be_bytes(f2[4..8].try_into().unwrap());
        assert!(open_i.open(cnt2, &f2[8..]).is_err());
    }
}
