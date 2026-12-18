pub const FNV1A_64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub const FNV1A_64_PRIME: u64 = 0x0100_0000_01b3;

/// Feeds `bytes` into a 64-bit FNV-1a state. Start from `FNV1A_64_OFFSET`.
pub const fn fnv1a_64(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut at = 0;
    while at < bytes.len() {
        hash = (hash ^ bytes[at] as u64).wrapping_mul(FNV1A_64_PRIME);
        at += 1;
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_reference_vectors() {
        assert_eq!(fnv1a_64(FNV1A_64_OFFSET, b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(FNV1A_64_OFFSET, b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(FNV1A_64_OFFSET, b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn feeding_in_parts_equals_feeding_at_once() {
        let parts = fnv1a_64(fnv1a_64(FNV1A_64_OFFSET, b"foo"), b"bar");
        assert_eq!(parts, fnv1a_64(FNV1A_64_OFFSET, b"foobar"));
    }
}
