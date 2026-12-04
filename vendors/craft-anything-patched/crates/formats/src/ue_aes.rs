//! Unreal Engine's own key handling: AES-256 in ECB mode, the way the engine encrypts a pak
//! index, an IoStore directory index and a game's files.
//!
//! Nothing here searches for a key: [`parse_key`] only turns the key a person already has (64 hex
//! digits, the way Unreal's `Crypto.json` and the game's project settings write it) into bytes,
//! and [`decrypt`] decrypts with it. The engine pads the last block with its own length (PKCS#7);
//! that padding is dropped when it is there and left alone when it isn't, and the parsers stop at
//! the lengths their own headers give.

use crate::common::FormatError;
use aes::Aes256;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, KeyInit};

/// An Unreal key is an AES-256 key: 32 bytes.
pub const KEY_LEN: usize = 32;
/// An AES block.
pub const BLOCK: usize = 16;
/// Hex digits in a key ([`KEY_LEN`] bytes).
pub const KEY_HEX: usize = KEY_LEN * 2;

/// Read a key as people and tools write it: 64 hex digits, with or without a `0x` prefix.
pub fn parse_key(text: &str) -> Result<[u8; KEY_LEN], String> {
    let t = text.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    if t.len() != KEY_HEX {
        return Err(format!("a key is {KEY_HEX} hex digits (32 bytes); this one has {}", t.len()));
    }
    let mut key = [0u8; KEY_LEN];
    for (i, byte) in key.iter_mut().enumerate() {
        let pair = t.get(i * 2..i * 2 + 2).unwrap_or_default();
        *byte = u8::from_str_radix(pair, 16).map_err(|_| format!("{pair:?} at digit {} isn't hex", i * 2 + 1))?;
    }
    Ok(key)
}

/// `data` decrypted with `key`; None when it isn't a whole number of AES blocks (so it can't be
/// what the engine encrypted with this key).
pub fn decrypt(data: &[u8], key: &[u8; KEY_LEN]) -> Option<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(BLOCK) {
        return None;
    }
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    for block in out.as_chunks_mut::<BLOCK>().0 {
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
    }
    drop_padding(&mut out);
    Some(out)
}

/// The engine's padding as a `FormatError`, for a caller that has a key and still can't read.
pub fn decrypt_or(data: &[u8], key: &[u8; KEY_LEN], what: &str) -> Result<Vec<u8>, FormatError> {
    decrypt(data, key).ok_or_else(|| FormatError::Malformed(format!("{what} is {} bytes, not a whole number of AES blocks", data.len())))
}

/// Drop the last block's padding: its length written that many times, as the engine does.
fn drop_padding(data: &mut Vec<u8>) {
    let n = usize::from(data.last().copied().unwrap_or(0));
    if (1..=BLOCK).contains(&n) && data.len() >= n && data[data.len() - n..].iter().all(|b| usize::from(*b) == n) {
        data.truncate(data.len() - n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FIPS-197 appendix C.3: AES-256 of one block.
    #[test]
    fn decrypts_the_fips_197_aes_256_vector() {
        let key = parse_key("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f").unwrap();
        let cipher = hex_to_bytes("8ea2b7ca516745bfeafc49904b496089");
        assert_eq!(decrypt(&cipher, &key).unwrap(), hex_to_bytes("00112233445566778899aabbccddeeff"));
    }

    #[test]
    fn a_key_is_64_hex_digits_with_or_without_0x() {
        assert_eq!(parse_key("0x0000000000000000000000000000000000000000000000000000000000000000").unwrap(), [0u8; 32]);
        assert!(parse_key(" 000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f ").is_ok());
        let short = parse_key("0000").unwrap_err();
        assert!(short.contains("64 hex digits"), "{short}");
        let not_hex = parse_key("zz0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f").unwrap_err();
        assert!(not_hex.contains("isn't hex"), "{not_hex}");
    }

    #[test]
    fn data_that_isnt_whole_blocks_is_not_decrypted() {
        let key = [7u8; 32];
        assert!(decrypt(&[0u8; 17], &key).is_none());
        assert!(decrypt(&[], &key).is_none());
    }

    /// A trailing block that repeats its own length is padding and goes; any other tail stays.
    #[test]
    fn only_engine_padding_is_dropped() {
        let mut padded = vec![1, 2, 3, 4];
        padded.extend_from_slice(&[12u8; 12]);
        drop_padding(&mut padded);
        assert_eq!(padded, vec![1, 2, 3, 4]);
        let mut plain = vec![9, 9, 9, 9];
        drop_padding(&mut plain);
        assert_eq!(plain, vec![9, 9, 9, 9]);
        let mut zero_tail = vec![9, 0, 0];
        drop_padding(&mut zero_tail);
        assert_eq!(zero_tail, vec![9, 0, 0]);
    }

    fn hex_to_bytes(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect()
    }
}
