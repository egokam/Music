//! CKC container parsing and content-key unwrapping.
//!
//! Layout: `version:u32 | reserved:u32 | iv:16 | payloadLength:u32 | payload`.
//! The payload is AES-128-CBC under `AES-ECB(SHA-1(R1)[:16], antiReplaySeed)` and
//! contains TLV slabs. `EncryptedCK` holds `contentIV || AES-ECB(SK, contentKey)`.

use sha1::{Digest, Sha1};

use crate::crypto::{aes128_cbc_decrypt, aes128_ecb_decrypt, aes128_ecb_encrypt};
use crate::tables::{CKC_TAG_ENCRYPTED_CK, CKC_TAG_EXTENDED_CK, CKC_TAG_R1};
use crate::{bad, Result};

/// Parsed CKC message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CkcMessage {
    pub version: u32,
    pub reserved: u32,
    pub iv: [u8; 16],
    pub payload: Vec<u8>,
}

/// One decrypted TLV slab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slab {
    pub tag: u64,
    pub total: u32,
    pub value: Vec<u8>,
}

/// Content key and IV extracted from a CKC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CkcKey {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub r1: Vec<u8>,
    pub slabs: Vec<Slab>,
}

/// Parses the fixed CKC header.
pub fn parse_ckc(data: &[u8]) -> Result<CkcMessage> {
    if data.len() < 28 {
        return Err(bad("CKC shorter than header"));
    }
    let version = u32::from_be_bytes(data[0..4].try_into().unwrap());
    let reserved = u32::from_be_bytes(data[4..8].try_into().unwrap());
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&data[8..24]);
    let payload_len = u32::from_be_bytes(data[24..28].try_into().unwrap()) as usize;
    if !payload_len.is_multiple_of(16) || 28 + payload_len != data.len() {
        return Err(bad("CKC payload length mismatch"));
    }
    Ok(CkcMessage {
        version,
        reserved,
        iv,
        payload: data[28..].to_vec(),
    })
}

/// Parses decrypted CKC TLV slabs. `total` is the body size (value+padding).
pub fn parse_slabs(buffer: &[u8]) -> Result<Vec<Slab>> {
    let mut slabs = Vec::new();
    let mut offset = 0usize;
    while offset < buffer.len() {
        if buffer.len() - offset < 16 {
            return Err(bad("truncated CKC slab header"));
        }
        let tag = u64::from_be_bytes(buffer[offset..offset + 8].try_into().unwrap());
        let total = u32::from_be_bytes(buffer[offset + 8..offset + 12].try_into().unwrap());
        let vlen = u32::from_be_bytes(buffer[offset + 12..offset + 16].try_into().unwrap());
        if total % 16 != 0 || vlen > total {
            return Err(bad("invalid CKC slab geometry"));
        }
        let end = offset + 16 + total as usize;
        if end > buffer.len() {
            return Err(bad("CKC slab overruns the buffer"));
        }
        slabs.push(Slab {
            tag,
            total,
            value: buffer[offset + 16..offset + 16 + vlen as usize].to_vec(),
        });
        offset = end;
    }
    Ok(slabs)
}

/// Wrap key: `AES-128-ECB-ENC(SHA-1(R1)[:16], antiReplaySeed)`.
pub fn ckc_wrap_key(r1: &[u8], anti_replay_seed: &[u8]) -> Result<[u8; 16]> {
    if anti_replay_seed.len() != 16 || r1.is_empty() {
        return Err(bad("bad R1 or anti-replay seed"));
    }
    let mut hash = Sha1::new();
    hash.update(r1);
    let digest = hash.finalize();
    let encrypted = aes128_ecb_encrypt(&digest[..16], anti_replay_seed);
    let mut key = [0u8; 16];
    key.copy_from_slice(&encrypted);
    Ok(key)
}

/// Decrypts the CKC payload, verifies the R1 echo and parses its slabs.
pub fn decrypt_ckc_slabs(
    ckc: &CkcMessage,
    r1: &[u8],
    anti_replay_seed: &[u8],
) -> Result<Vec<Slab>> {
    let wrap_key = ckc_wrap_key(r1, anti_replay_seed)?;
    let plaintext = aes128_cbc_decrypt(&wrap_key, &ckc.iv, &ckc.payload);
    let slabs = parse_slabs(&plaintext)?;
    if let Some(slab) = slabs.iter().find(|slab| slab.tag == CKC_TAG_R1) {
        if slab.value != r1 {
            return Err(bad("CKC R1 does not echo the SPC R1"));
        }
    }
    Ok(slabs)
}

/// Unwraps the content key and IV from an `EncryptedCK` slab.
pub fn unwrap_ckc(
    ckc: &CkcMessage,
    r1: &[u8],
    anti_replay_seed: &[u8],
    sk: &[u8],
) -> Result<CkcKey> {
    if sk.len() != 16 {
        return Err(bad("session key must be 16 bytes"));
    }
    let slabs = decrypt_ckc_slabs(ckc, r1, anti_replay_seed)?;
    let Some(encrypted) = slabs.iter().find(|slab| slab.tag == CKC_TAG_ENCRYPTED_CK) else {
        if slabs.iter().any(|slab| slab.tag == CKC_TAG_EXTENDED_CK) {
            return Err(bad("CKC uses extended video key format"));
        }
        return Err(bad("CKC has no EncryptedCK block"));
    };
    if encrypted.value.len() != 32 {
        return Err(bad(
            "EncryptedCK must hold a 16-byte IV and a 16-byte parcel",
        ));
    }
    let content_key = aes128_ecb_decrypt(sk, &encrypted.value[16..32]);
    let mut key = [0u8; 16];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&content_key);
    iv.copy_from_slice(&encrypted.value[..16]);
    Ok(CkcKey {
        key,
        iv,
        r1: r1.to_vec(),
        slabs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_key_matches_reference() {
        // kotone.ckc.ckc_wrap_key(bytes(range(44)), bytes(range(16))).
        let r1: Vec<u8> = (0u8..44).collect();
        let seed: Vec<u8> = (0u8..16).collect();
        let got = ckc_wrap_key(&r1, &seed).unwrap();
        assert_eq!(hex(&got), "d4a36b0b984f1c7e0aa77bf41387b2a9");
    }

    #[test]
    fn unwraps_a_reference_ckc() {
        // Synthetic CKC built with kotone: R1 and EncryptedCK slabs, AES-CBC wrapped.
        let blob = unhex("0000000100000000101112131415161718191a1b1c1d1e1f00000070f3ce62318c23be8811b8b9389c8884dae419eaae85e4c0e8fb2b13af28e1cbc040ffeedff11dded90706c8bcb0cc9464f9f5407e56abaf484d2e1d5542ef1a5b03cc6cceae0fbfe86cd2f553cfe6d116e778d24eea3a53aaf9d810a1ad9989bcbc0a82c0a8edd4f018f18e173f1f5167");
        let r1: Vec<u8> = (0u8..44).collect();
        let anti: Vec<u8> = (0u8..16).collect();
        let sk: Vec<u8> = (0u8..16).collect();
        let message = parse_ckc(&blob).unwrap();
        let key = unwrap_ckc(&message, &r1, &anti, &sk).unwrap();
        assert_eq!(&key.key[..], &(16u8..32).collect::<Vec<_>>()[..]);
        assert_eq!(&key.iv[..], &(32u8..48).collect::<Vec<_>>()[..]);
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }
}
