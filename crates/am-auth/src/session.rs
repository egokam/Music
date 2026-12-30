//! GrandSlam session blob (`spd`).
//!
//! The `complete` answer carries the account session encrypted with the SRP session key:
//! AES-CBC with keys derived by HMAC-SHA256, PKCS#7 padding, plist inside.

use aes::cipher::{BlockDecrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::AuthError;

fn bad(what: impl Into<String>) -> AuthError {
    AuthError::Unexpected(200, what.into())
}

fn hmac(key: &[u8], label: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    mac.update(label);
    mac.finalize().into_bytes().to_vec()
}

/// Decrypts the blob with `session_key`, returning the plist text.
pub fn decrypt(blob: &[u8], session_key: &[u8]) -> Result<Vec<u8>, AuthError> {
    if blob.is_empty() || !blob.len().is_multiple_of(16) {
        return Err(bad("spd is not a multiple of 16 bytes"));
    }
    let key = hmac(session_key, b"extra data key:");
    let iv = hmac(session_key, b"extra data iv:");
    let cipher = aes::Aes256::new_from_slice(&key).map_err(|_| bad("spd key"))?;
    let mut out = Vec::with_capacity(blob.len());
    let mut previous = [0u8; 16];
    previous.copy_from_slice(&iv[..16]);
    for offset in (0..blob.len()).step_by(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(&blob[offset..offset + 16]);
        cipher.decrypt_block((&mut block).into());
        for index in 0..16 {
            out.push(block[index] ^ previous[index]);
        }
        previous.copy_from_slice(&blob[offset..offset + 16]);
    }
    if out.is_empty() {
        return Err(bad("empty spd"));
    }
    let pad = out[out.len() - 1] as usize;
    if pad == 0 || pad > 16 || out.len() < pad {
        return Err(bad("invalid spd padding"));
    }
    if out[out.len() - pad..]
        .iter()
        .any(|byte| *byte as usize != pad)
    {
        return Err(bad("invalid spd padding"));
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// The parts of the account session we need to continue.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub dsid: Option<String>,
    pub adsid: Option<String>,
    #[allow(dead_code)]
    pub pet: Option<String>,
    /// Token used to authorise the two-factor step.
    pub gs_idms_token: Option<String>,
    pub status_code: Option<i64>,
}

/// Reads a `<key>name</key>` value from the plist text, without a full parser.
fn value_after(text: &str, key: &str, tags: &[&str]) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let mut from = 0;
    while let Some(found) = text[from..].find(&marker) {
        let start = from + found + marker.len();
        let rest = &text[start..];
        for tag in tags {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            if let Some(value) = rest.trim_start().strip_prefix(&open) {
                if let Some(end) = value.find(&close) {
                    let raw = value[..end].trim();
                    if !raw.is_empty() {
                        return Some(raw.to_string());
                    }
                }
            }
        }
        from = start;
    }
    None
}

impl Session {
    /// Parses the decrypted plist. The token lives under `com.apple.gs.idms.pet`.
    pub fn parse(text: &[u8]) -> Result<Self, AuthError> {
        let body = String::from_utf8_lossy(text).to_string();
        let pet_region = body
            .find("<key>com.apple.gs.idms.pet</key>")
            .map(|start| &body[start..])
            .unwrap_or("");
        Ok(Self {
            dsid: value_after(&body, "DsPrsId", &["string", "integer"]),
            adsid: value_after(&body, "adsid", &["string", "integer"]),
            pet: value_after(pet_region, "token", &["string"]),
            gs_idms_token: value_after(&body, "GsIdmsToken", &["string"]),
            status_code: value_after(&body, "status-code", &["integer"])
                .and_then(|value| value.parse().ok()),
        })
    }
}

/// Decrypts and parses in one step.
pub fn open(blob: &[u8], session_key: &[u8]) -> Result<Session, AuthError> {
    let clear = decrypt(blob, session_key)?;
    Session::parse(&clear)
}
