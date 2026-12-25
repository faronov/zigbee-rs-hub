//! Z-Stack 3's hashed Trust Center link keys: a device's key is the TCLK
//! seed (`ZCD_NV_TCLK_SEED`) rotated left by the device's seed shift
//! (`TCLKDevEntry.SeedShift_IcIndex`, 0–15) XOR its IEEE address (wire
//! order) twice. The construction is zigpy-znp's (`znp/security.py`),
//! which reads and writes Z-Stack's tables with it.

/// The key of `ieee` (wire order) under `seed` and `shift`.
pub fn hashed_key(ieee: &[u8; 8], seed: &[u8; 16], shift: u8) -> [u8; 16] {
    let mut out = [0u8; 16];
    let s = usize::from(shift % 16);
    for (i, o) in out.iter_mut().enumerate() {
        *o = seed[(i + s) % 16] ^ ieee[i % 8];
    }
    out
}

/// The seed that gives `key` for `ieee` with `shift`.
pub fn seed_of(ieee: &[u8; 8], key: &[u8; 16], shift: u8) -> [u8; 16] {
    let mut rotated = [0u8; 16];
    for (i, r) in rotated.iter_mut().enumerate() {
        *r = key[i] ^ ieee[i % 8];
    }
    let s = usize::from(shift % 16);
    let mut seed = [0u8; 16];
    for (i, b) in rotated.iter().enumerate() {
        seed[(i + s) % 16] = *b;
    }
    seed
}

/// The shift under which `seed` gives `key` for `ieee`, if any.
pub fn find_shift(ieee: &[u8; 8], key: &[u8; 16], seed: &[u8; 16]) -> Option<u8> {
    (0..16u8).find(|s| hashed_key(ieee, seed, *s) == *key)
}

/// The seed under which the most of `keys` (IEEE, key) are hashed keys:
/// `seed` itself when no candidate does better (zigpy-znp
/// `find_optimal_tclk_seed`), so a backup of another stack keeps as many
/// keys hashed as possible and the rest go to the unhashed key table. A
/// candidate has to fit two keys at least: every key fits its own seed, and
/// a hashed key counts as negotiated in the next backup.
pub fn best_seed(keys: &[([u8; 8], [u8; 16])], seed: [u8; 16]) -> [u8; 16] {
    let count = |s: &[u8; 16]| {
        keys.iter()
            .filter(|(ieee, key)| find_shift(ieee, key, s).is_some())
            .count()
    };
    let mut best = (count(&seed).max(1), seed);
    for (ieee, key) in keys {
        let candidate = seed_of(ieee, key, 0);
        let n = count(&candidate);
        if n > best.0 {
            best = (n, candidate);
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_seeds_invert() {
        let seed: [u8; 16] = core::array::from_fn(|i| 0x10 + i as u8);
        let ieee = [1, 2, 3, 4, 5, 6, 7, 8];
        for shift in 0..16 {
            let k = hashed_key(&ieee, &seed, shift);
            assert_eq!(seed_of(&ieee, &k, shift), seed);
            assert_eq!(find_shift(&ieee, &k, &seed), Some(shift));
        }
        // zigpy-znp compute_key with shift 0: seed XOR (ieee || ieee).
        assert_eq!(hashed_key(&ieee, &seed, 0)[0], 0x10 ^ 1);
        // Shift 1: the seed rotated left by one byte.
        assert_eq!(hashed_key(&ieee, &seed, 1)[0], 0x11 ^ 1);
        assert_eq!(hashed_key(&ieee, &seed, 1)[15], 0x10 ^ 8);
    }

    #[test]
    fn the_best_seed_hashes_the_most_keys() {
        let seed = [0x5A; 16];
        let a = [1u8; 8];
        let b = [2u8; 8];
        let c = [3u8; 8];
        let keys = [
            (a, hashed_key(&a, &seed, 0)),
            (b, hashed_key(&b, &seed, 3)),
            (c, [0x77; 16]),
        ];
        assert_eq!(best_seed(&keys, [0; 16]), seed);
        assert_eq!(best_seed(&keys, seed), seed);
        // An unrelated key fits its own seed: no reason to take it.
        assert_eq!(best_seed(&[(c, [0x77; 16])], [0; 16]), [0; 16]);
    }
}
