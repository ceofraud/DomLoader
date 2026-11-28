//! Nicknames: the characters IRC allows in one, and random ones that read
//! like a person's.

/// Drop the characters IRC doesn't allow in a nick.
pub fn clean(nick: &mut String) {
    nick.retain(|c| c.is_ascii_alphanumeric() || "-_[]\\`^{}|".contains(c));
}

/// Whether a [`clean`] nick can be used: it can't be empty or start with
/// a digit or dash.
pub fn is_valid(nick: &str) -> bool {
    !nick.is_empty() && !nick.starts_with(|c: char| c.is_ascii_digit() || c == '-')
}

/// A nick that reads like a person's, not like `guest1234` (which some
/// networks refuse).
pub fn generate() -> String {
    const WORDS: [&str; 12] = [
        "nova", "pixel", "ember", "quill", "orbit", "cobalt", "lumen", "drift", "maple", "vapor",
        "onyx", "tide",
    ];
    let r = random();
    format!(
        "{}{}",
        WORDS[r as usize % WORDS.len()],
        100 + (r >> 8) % 900
    )
}

/// Another nick to try when `base` is taken: it with three random digits.
pub fn variant(base: &str) -> String {
    let mut base: String = base.chars().take(12).collect();
    if base.is_empty() {
        base = "dl".into();
    }
    format!("{base}{:03}", random() % 1000)
}

/// Not cryptographic: varies nicks.
pub fn random() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nicks_are_cleaned_and_checked() {
        let mut nick = "dom loader!".to_string();
        clean(&mut nick);
        assert_eq!(nick, "domloader");
        assert!(is_valid(&nick));
        assert!(!is_valid(""));
        assert!(!is_valid("1dom"));
        assert!(!is_valid("-dom"));
        assert!(is_valid(&generate()));
    }

    #[test]
    fn a_variant_keeps_a_short_base() {
        let v = variant("averyveryverylongnick");
        assert!(v.starts_with("averyveryver") && v.len() == 15, "{v}");
        assert!(variant("").starts_with("dl"));
    }
}
