//! SPC v2 container: certificate selection, RSA-OAEP-SHA256 wrapping, AES-CBC payload.
//!
//! Header (304 bytes, big-endian):
//! `version:u32=2 | reserved:u32 | dataIV:16 | wrappedKey:256 | certHash:20 | payloadLength:u32`

use num_bigint::BigUint;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::crypto::aes128_cbc_encrypt;
use crate::rng::ByteRng;
use crate::{bad, Result};

pub const SPC_V2_VERSION: u32 = 2;
pub const SPC_V2_HEADER_LEN: usize = 304;
pub const RSA_KEY_BYTES: usize = 256;

/// The RSA-2048 leaf certificate used by the FPS key exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafCertificate {
    pub der: Vec<u8>,
    pub sha1: [u8; 20],
    pub modulus: Vec<u8>,
}

/// Reads an ASN.1 DER length, returning `(length, header_bytes)`.
fn read_length(data: &[u8]) -> Option<(usize, usize)> {
    let first = *data.first()?;
    if first < 0x80 {
        return Some((first as usize, 1));
    }
    let count = (first & 0x7f) as usize;
    if count == 0 || count > 8 || data.len() < 1 + count {
        return None;
    }
    let mut value = 0usize;
    for index in 0..count {
        value = (value << 8) | usize::from(data[1 + index]);
    }
    Some((value, 1 + count))
}

/// Splits one or more concatenated DER certificates.
pub fn split_der_certificates(bundle: &[u8]) -> Result<Vec<&[u8]>> {
    if bundle.is_empty() {
        return Err(bad("empty certificate bundle"));
    }
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < bundle.len() {
        if bundle[offset] != 0x30 {
            return Err(bad("certificate is not a DER SEQUENCE"));
        }
        let (length, header) = read_length(&bundle[offset + 1..]).ok_or(bad("bad DER length"))?;
        let end = offset
            .checked_add(1 + header)
            .and_then(|v| v.checked_add(length))
            .ok_or(bad("DER length overflow"))?;
        if end > bundle.len() {
            return Err(bad("truncated DER certificate"));
        }
        out.push(&bundle[offset..end]);
        offset = end;
    }
    Ok(out)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Extracts the RSA modulus from a DER certificate (same walk as the SAP implementation).
pub fn rsa_modulus(der: &[u8]) -> Option<Vec<u8>> {
    let position = find(
        der,
        &[
            0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01,
        ],
    )?;
    let rest = &der[position + 11..];
    let bit = find(rest, &[0x03])?;
    let after = &rest[bit + 1..];
    let (_, body_after_len) = read_length(after)?;
    let body = after.get(body_after_len..)?;
    let sequence = body.get(1..)?;
    let integer = find(sequence, &[0x02])?;
    let (length, header) = read_length(&sequence[integer + 1..])?;
    let value = sequence.get(integer + 1 + header..integer + 1 + header + length)?;
    Some(
        value
            .iter()
            .copied()
            .skip_while(|byte| *byte == 0)
            .collect(),
    )
}

/// Selects the last RSA-2048 certificate from a DER bundle.
pub fn select_leaf_cert(cert_bundle: &[u8]) -> Result<LeafCertificate> {
    let certs = split_der_certificates(cert_bundle)?;
    let mut selected: Option<LeafCertificate> = None;
    for der in certs {
        let Some(modulus) = rsa_modulus(der) else {
            continue;
        };
        if BigUint::from_bytes_be(&modulus).bits() == 2048 {
            let mut hash = Sha1::new();
            hash.update(der);
            let digest = hash.finalize();
            let mut sha1 = [0u8; 20];
            sha1.copy_from_slice(&digest);
            selected = Some(LeafCertificate {
                der: der.to_vec(),
                sha1,
                modulus,
            });
        }
    }
    selected.ok_or(bad("no RSA-2048 leaf certificate"))
}

/// SHA-1 of the selected RSA-2048 leaf certificate.
pub fn cert_sha1(cert_der: &[u8]) -> Result<[u8; 20]> {
    Ok(select_leaf_cert(cert_der)?.sha1)
}

fn mgf1_sha256(seed: &[u8], length: usize) -> Vec<u8> {
    use sha2::Digest as _;
    let mut output = Vec::with_capacity(length + 32);
    let mut counter = 0u32;
    while output.len() < length {
        let mut hash = Sha256::new();
        hash.update(seed);
        hash.update(counter.to_be_bytes());
        output.extend_from_slice(&hash.finalize());
        counter += 1;
    }
    output.truncate(length);
    output
}

/// RSA encryption (e=65537) of a big-endian block to `RSA_KEY_BYTES` bytes.
fn rsa_public_encrypt(block: &[u8], modulus: &[u8]) -> Vec<u8> {
    let value = BigUint::from_bytes_be(block);
    let m = BigUint::from_bytes_be(modulus);
    if value >= m {
        return Vec::new();
    }
    let result = value.modpow(&BigUint::from(65537u32), &m).to_bytes_be();
    let mut out = vec![0u8; RSA_KEY_BYTES];
    let start = RSA_KEY_BYTES.saturating_sub(result.len());
    out[start..].copy_from_slice(&result);
    out
}

/// RSAES-OAEP-ENCRYPT with SHA-256 and MGF1-SHA256.
pub fn rsa_oaep_sha256_encrypt(modulus: &[u8], message: &[u8], seed: &[u8; 32]) -> Result<Vec<u8>> {
    const HASH_LEN: usize = 32;
    let k = RSA_KEY_BYTES;
    if message.len() > k - 2 * HASH_LEN - 2 {
        return Err(bad("OAEP message too long"));
    }
    let label_hash = Sha256::digest(b"");
    let db_len = k - HASH_LEN - 1;
    let mut database = Vec::with_capacity(db_len);
    database.extend_from_slice(&label_hash);
    let ps_len = db_len - HASH_LEN - 1 - message.len();
    database.resize(database.len() + ps_len, 0);
    database.push(1);
    database.extend_from_slice(message);
    debug_assert_eq!(database.len(), db_len);

    let db_mask = mgf1_sha256(seed, db_len);
    for index in 0..db_len {
        database[index] ^= db_mask[index];
    }
    let seed_mask = mgf1_sha256(&database, HASH_LEN);
    let mut masked_seed = [0u8; 32];
    for index in 0..HASH_LEN {
        masked_seed[index] = seed[index] ^ seed_mask[index];
    }
    let mut encoded = Vec::with_capacity(k);
    encoded.push(0);
    encoded.extend_from_slice(&masked_seed);
    encoded.extend_from_slice(&database);
    let cipher = rsa_public_encrypt(&encoded, modulus);
    if cipher.len() != RSA_KEY_BYTES || cipher.iter().all(|b| *b == 0) {
        return Err(bad("RSA encryption failed"));
    }
    Ok(cipher)
}

/// Wraps a 16-byte SPCK with RSA-OAEP-SHA256.
pub fn wrap_spck(leaf: &LeafCertificate, spck: &[u8], rng: &mut dyn ByteRng) -> Result<Vec<u8>> {
    if spck.len() != 16 {
        return Err(bad("SPCK must be 16 bytes"));
    }
    let seed_bytes = rng.bytes(32);
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&seed_bytes);
    rsa_oaep_sha256_encrypt(&leaf.modulus, spck, &seed)
}

/// Builds a complete SPC v2 message.
pub fn build_spc(
    tllv_bytes: &[u8],
    cert_der: &[u8],
    spck: &[u8],
    data_iv: &[u8],
    rng: &mut dyn ByteRng,
) -> Result<Vec<u8>> {
    if tllv_bytes.is_empty() || !tllv_bytes.len().is_multiple_of(16) {
        return Err(bad("TLLV length must be a positive multiple of 16"));
    }
    if spck.len() != 16 || data_iv.len() != 16 {
        return Err(bad("SPCK and data IV must be 16 bytes"));
    }
    let leaf = select_leaf_cert(cert_der)?;
    let wrapped_key = wrap_spck(&leaf, spck, rng)?;
    let payload = aes128_cbc_encrypt(spck, data_iv, tllv_bytes);
    let mut header = Vec::with_capacity(SPC_V2_HEADER_LEN);
    header.extend_from_slice(&SPC_V2_VERSION.to_be_bytes());
    header.extend_from_slice(&0u32.to_be_bytes());
    header.extend_from_slice(data_iv);
    header.extend_from_slice(&wrapped_key);
    header.extend_from_slice(&leaf.sha1);
    header.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    debug_assert_eq!(header.len(), SPC_V2_HEADER_LEN);
    header.extend_from_slice(&payload);
    Ok(header)
}

/// Parsed SPC v2 header (used by self-checks and tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSpc {
    pub version: u32,
    pub reserved: u32,
    pub data_iv: [u8; 16],
    pub wrapped_key: Vec<u8>,
    pub cert_hash: [u8; 20],
    pub payload: Vec<u8>,
}

/// Validates the fixed header fields and splits the payload.
pub fn parse_spc(data: &[u8]) -> Result<ParsedSpc> {
    if data.len() < SPC_V2_HEADER_LEN {
        return Err(bad("SPC shorter than header"));
    }
    let version = u32::from_be_bytes(data[0..4].try_into().unwrap());
    let reserved = u32::from_be_bytes(data[4..8].try_into().unwrap());
    let mut data_iv = [0u8; 16];
    data_iv.copy_from_slice(&data[8..24]);
    let wrapped_key = data[24..280].to_vec();
    let mut cert_hash = [0u8; 20];
    cert_hash.copy_from_slice(&data[280..300]);
    let payload_len = u32::from_be_bytes(data[300..304].try_into().unwrap()) as usize;
    if payload_len == 0
        || !payload_len.is_multiple_of(16)
        || SPC_V2_HEADER_LEN + payload_len != data.len()
    {
        return Err(bad("SPC payload length mismatch"));
    }
    if version != SPC_V2_VERSION || reserved != 0 {
        return Err(bad("unexpected SPC version"));
    }
    let payload = data[SPC_V2_HEADER_LEN..].to_vec();
    let result = ParsedSpc {
        version,
        reserved,
        data_iv,
        wrapped_key,
        cert_hash,
        payload,
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_split_and_leaf_selection_on_real_bundle() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/fps_certbundle.der"
        );
        if let Ok(bundle) = std::fs::read(path) {
            let certs = split_der_certificates(&bundle).unwrap();
            assert!(certs.len() >= 2);
            let leaf = select_leaf_cert(&bundle).unwrap();
            assert_eq!(leaf.modulus.len(), 256);
            assert_eq!(
                leaf.sha1
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                "ff9fd86d95d8e7bd2c78f5a3f224ed27e3c489cd"
            );
            assert_eq!(leaf.der.len(), 1364);
        }
    }
}
