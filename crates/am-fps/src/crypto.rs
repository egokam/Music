//! AES-128 block primitives shared by the SPC builder, the CKC unwrap and `cbcs`.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;

fn block(key: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(key);
    out
}

fn encrypt_block(cipher: &Aes128, input: &[u8; 16]) -> [u8; 16] {
    let mut data = GenericArray::clone_from_slice(input);
    cipher.encrypt_block(&mut data);
    let mut out = [0u8; 16];
    out.copy_from_slice(&data);
    out
}

fn decrypt_block(cipher: &Aes128, input: &[u8; 16]) -> [u8; 16] {
    let mut data = GenericArray::clone_from_slice(input);
    cipher.decrypt_block(&mut data);
    let mut out = [0u8; 16];
    out.copy_from_slice(&data);
    out
}

/// AES-128-ECB encryption of block-aligned data.
pub fn aes128_ecb_encrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&GenericArray::clone_from_slice(&block(key)));
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let block = import_block(chunk);
        out.extend_from_slice(&encrypt_block(&cipher, &block));
    }
    out
}

/// AES-128-ECB decryption of block-aligned data.
pub fn aes128_ecb_decrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&GenericArray::clone_from_slice(&block(key)));
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let block = import_block(chunk);
        out.extend_from_slice(&decrypt_block(&cipher, &block));
    }
    out
}

fn import_block(chunk: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(chunk);
    out
}

/// AES-128-CBC encryption of block-aligned plaintext (no padding).
pub fn aes128_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&GenericArray::clone_from_slice(&block(key)));
    let mut previous = block(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let plain = import_block(chunk);
        let mut xored = [0u8; 16];
        for index in 0..16 {
            xored[index] = plain[index] ^ previous[index];
        }
        previous = encrypt_block(&cipher, &xored);
        out.extend_from_slice(&previous);
    }
    out
}

/// AES-128-CBC decryption of block-aligned ciphertext (no padding).
pub fn aes128_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&GenericArray::clone_from_slice(&block(key)));
    let mut previous = block(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let ciphertext = import_block(chunk);
        let decrypted = decrypt_block(&cipher, &ciphertext);
        for index in 0..16 {
            out.push(decrypted[index] ^ previous[index]);
        }
        previous = ciphertext;
    }
    out
}

/// One raw AES-128-CBC block decryption with an explicit chaining block, used by `cbcs`.
pub fn aes128_cbc_block_decrypt(key: &[u8], previous: &[u8; 16], block_in: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes128::new(&GenericArray::clone_from_slice(&block(key)));
    let decrypted = decrypt_block(&cipher, block_in);
    let mut out = [0u8; 16];
    for index in 0..16 {
        out[index] = decrypted[index] ^ previous[index];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nist_aes_cbc_vector() {
        // NIST SP 800-38A F.2.1 CBC-AES128.Encrypt (first block) and inverse.
        let key = hex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = hex("000102030405060708090a0b0c0d0e0f");
        let plain = hex("6bc1bee22e409f96e93d7e117393172a");
        let cipher = aes128_cbc_encrypt(&key, &iv, &plain);
        assert_eq!(cipher, hex("7649abac8119b246cee98e9b12e9197d"));
        assert_eq!(aes128_cbc_decrypt(&key, &iv, &cipher), plain);
        // NIST SP 800-38A F.1.1 ECB-AES128 (first block).
        let ecb = aes128_ecb_encrypt(&hex("2b7e151628aed2a6abf7158809cf4f3c"), &plain);
        assert_eq!(ecb, hex("3ad77bb40d7a3660a89ecaf32466ef97"));
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }
}
