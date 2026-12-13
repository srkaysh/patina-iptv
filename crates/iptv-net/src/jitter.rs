//! Reproducible synthetic boundary delays shared with the native runtime.

/// A seed makes the fixed delay an inclusive upper bound. Use the seam's
/// own occurrence so unrelated workers cannot change its sequence.
pub fn delay_ms(
    maximum: u64,
    seed: Option<u64>,
    scenario: Option<&str>,
    operation: &str,
    phase: &str,
    surface: Option<usize>,
    occurrence: usize,
) -> u64 {
    let Some(seed) = seed else { return maximum };
    // Fixed byte encoding and FNV-1a, independent of Rust's hash implementation.
    let key = format!(
        "{seed}\0{}\0{operation}\0{phase}\0{surface:?}\0{occurrence}",
        scenario.unwrap_or_default()
    );
    let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, byte| {
        (h ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    // Mix the high bits into the low bits before reducing to the delay range.
    let mixed = (hash ^ (hash >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d049bb133111eb);
    let value = mixed ^ (mixed >> 31);
    maximum.checked_add(1).map_or(value, |range| value % range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_replay_is_keyed_by_seam_and_occurrence() {
        let sequence = |seed, phase| {
            (1..=16)
                .map(|n| delay_ms(25, seed, Some("case"), "store", phase, None, n))
                .collect::<Vec<_>>()
        };
        let delays = sequence(Some(42), "read");
        assert_eq!(delays, sequence(Some(42), "read"));
        assert_ne!(delays, sequence(Some(42), "write"));
        assert_ne!(delays, sequence(Some(43), "read"));
        assert!(delays.iter().all(|&ms| ms <= 25));
        assert!(delays.windows(2).any(|w| w[0] != w[1]));
        assert_eq!(sequence(None, "read"), vec![25; 16]);
        assert_eq!(delay_ms(0, Some(42), None, "dns", "resolve", None, 1), 0);
    }
}
