//! Claude Code CCH (client content hash) signing — mirrors the `claudeCodeCCH` module in
//! OmniRoute (`open-sse/services/claudeCodeCCH.ts`), which mirrors what the real CLI's Bun/Zig
//! binary computes over the serialized request body.
//!
//! Algorithm: the body carries `x-anthropic-billing-header: … cch=00000;` in `system[0]`; the
//! token is `xxHash64(body_bytes, SEED) & 0xFFFFF` as 5 lowercase hex digits, swapped in for the
//! placeholder. Body length never changes, so the hash is over the placeholder form.
//!
//! xxHash64 is implemented here rather than pulled in as a crate: it is 60 lines of wrapping
//! arithmetic and the golden vectors in `tests` pin it to the reference implementation.

/// The seed the real CLI passes to xxHash64 (captured from the shipped binary).
pub const CCH_SEED: u64 = 0x6e52_736a_c806_831e;

const PRIME64_1: u64 = 0x9E37_79B1_85EB_CA87;
const PRIME64_2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const PRIME64_3: u64 = 0x1656_67B1_9E37_79F9;
const PRIME64_4: u64 = 0x85EB_CA77_C2B2_AE63;
const PRIME64_5: u64 = 0x27D4_EB2F_1656_67C5;

fn round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(PRIME64_2))
        .rotate_left(31)
        .wrapping_mul(PRIME64_1)
}

fn merge(hash: u64, acc: u64) -> u64 {
    (hash ^ round(0, acc))
        .wrapping_mul(PRIME64_1)
        .wrapping_add(PRIME64_4)
}

fn read_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(buf)
}

/// xxHash64 (seed-able), byte-compatible with the reference implementation.
pub fn xxh64(input: &[u8], seed: u64) -> u64 {
    let len = input.len();
    let mut offset = 0;
    let mut hash = if len >= 32 {
        let mut v1 = seed.wrapping_add(PRIME64_1).wrapping_add(PRIME64_2);
        let mut v2 = seed.wrapping_add(PRIME64_2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(PRIME64_1);
        while offset + 32 <= len {
            v1 = round(v1, read_u64(&input[offset..]));
            v2 = round(v2, read_u64(&input[offset + 8..]));
            v3 = round(v3, read_u64(&input[offset + 16..]));
            v4 = round(v4, read_u64(&input[offset + 24..]));
            offset += 32;
        }
        let mut hash = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        for acc in [v1, v2, v3, v4] {
            hash = merge(hash, acc);
        }
        hash
    } else {
        seed.wrapping_add(PRIME64_5)
    };
    hash = hash.wrapping_add(len as u64);
    while offset + 8 <= len {
        hash ^= round(0, read_u64(&input[offset..]));
        hash = hash
            .rotate_left(27)
            .wrapping_mul(PRIME64_1)
            .wrapping_add(PRIME64_4);
        offset += 8;
    }
    if offset + 4 <= len {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(&input[offset..offset + 4]);
        hash ^= u64::from(u32::from_le_bytes(buf)).wrapping_mul(PRIME64_1);
        hash = hash
            .rotate_left(23)
            .wrapping_mul(PRIME64_2)
            .wrapping_add(PRIME64_3);
        offset += 4;
    }
    while offset < len {
        hash ^= u64::from(input[offset]).wrapping_mul(PRIME64_5);
        hash = hash.rotate_left(11).wrapping_mul(PRIME64_1);
        offset += 1;
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(PRIME64_2);
    hash ^= hash >> 29;
    hash = hash.wrapping_mul(PRIME64_3);
    hash ^= hash >> 32;
    hash
}

/// The 5-hex-digit token for a serialized body: the low 20 bits of the seeded xxHash64.
pub fn token(body: &[u8]) -> String {
    format!("{:05x}", xxh64(body, CCH_SEED) & 0xF_FFFF)
}

fn is_hex(lower: u8) -> bool {
    lower.is_ascii_digit() || (b'a'..=b'f').contains(&lower)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Byte offset of the 5 placeholder digits after a word-boundary `cch=`.
fn placeholder_at(body: &[u8]) -> Option<usize> {
    let needle = b"cch=";
    for start in 0..body.len().saturating_sub(needle.len() - 1) {
        if &body[start..start + needle.len()] != needle {
            continue;
        }
        if start > 0 && is_word(body[start - 1]) {
            continue;
        }
        let digits = start + needle.len();
        let end = digits + 5;
        if end < body.len() && body[digits..end].iter().all(|b| is_hex(*b)) && body[end] == b';' {
            return Some(digits);
        }
    }
    None
}

/// Replace the `cch=00000;` placeholder with the computed token. A body without the placeholder
/// is returned unchanged (the billing line is only prepended on the OAuth path).
pub fn sign(body: &str) -> String {
    match placeholder_at(body.as_bytes()) {
        Some(at) => {
            let token = token(body.as_bytes());
            format!("{}{token}{}", &body[..at], &body[at + 5..])
        }
        None => body.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden vectors from the reference implementation (`xxhash-wasm` `h64Raw`, seed 0 and the
    /// CCH seed), generated 2026-10-26.
    #[test]
    fn xxh64_matches_the_reference_vectors() {
        let cases: &[(&[u8], u64)] = &[
            (b"", 0xef46_db37_51d8_e999),
            (b"a", 0xd24e_c4f1_a98c_6e5b),
            (b"abc", 0x44bc_2cf5_ad77_0999),
            (
                b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                0x406b_b8d6_3d7e_1ac0,
            ),
        ];
        for (input, want) in cases {
            assert_eq!(
                xxh64(input, 0),
                *want,
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
        // CCH seed (20 bits only, so assert the token digits instead of the full hash).
        assert_eq!(token(b""), "647ed");
        assert_eq!(token(b"a"), "6bcae");
        assert_eq!(token(b"abc"), "8cf48");
        assert_eq!(token(b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"), "e97d4");
        assert_eq!(
            token(br#"{"model":"claude-sonnet-4-5","max_tokens":8,"stream":true}"#),
            "23974"
        );
    }

    #[test]
    fn sign_swaps_only_the_placeholder_digits() {
        let body = concat!(
            r#"{"system":[{"type":"text","text":"x-anthropic-billing-header: cc_version=2.1.280.1e2; "#,
            r#"cc_entrypoint=cli; cch=00000;"}]}"#
        );
        let signed = sign(body);
        assert_eq!(
            signed.len(),
            body.len(),
            "token length must not change the body"
        );
        assert!(!signed.contains("cch=00000;"));
        let at = placeholder_at(signed.as_bytes()).expect("placeholder still parses");
        assert_eq!(&signed[at..at + 5], token(body.as_bytes()));
        // Signing again recomputes over the now-signed body: the digits move, the shape holds.
        let twice = sign(&signed);
        assert_eq!(twice.len(), body.len());
        assert!(placeholder_at(twice.as_bytes()).is_some());
    }

    #[test]
    fn sign_leaves_a_body_without_a_placeholder_alone() {
        let body = r#"{"model":"claude-sonnet-5-5"}"#;
        assert_eq!(sign(body), body);
        // A bare `cch=` without the 5 digits + `;` is not a placeholder.
        let near = r#"{"t":"cch=0000;"}"#;
        assert_eq!(sign(near), near);
        // A word character before `cch=` breaks the word boundary.
        let glued = r#"{"t":"xcch=00000;"}"#;
        assert_eq!(sign(glued), glued);
    }
}
