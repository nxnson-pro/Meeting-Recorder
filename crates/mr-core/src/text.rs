//! Text normalisation helpers shared by dedup, hallucination filtering and
//! reduce.

use unicode_normalization::UnicodeNormalization;

/// Normalises text for comparison: Unicode NFC, lowercase, punctuation and
/// symbols removed, whitespace collapsed. Vietnamese diacritics are kept
/// ("mà" and "ma" stay different).
pub fn normalize_for_compare(text: &str) -> String {
    let mapped: String = text
        .nfc()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Control characters (NUL, escapes, line breaks…) become spaces and whitespace is
/// collapsed: for text passed to native code as a prompt.
pub fn without_control_chars(text: &str) -> String {
    let mapped: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_chars_become_single_spaces() {
        assert_eq!(without_control_chars("a\0b\x1b c\r\n\td "), "a b c d");
        assert_eq!(without_control_chars("tiếng Việt"), "tiếng Việt");
        assert_eq!(without_control_chars("\0"), "");
    }

    #[test]
    fn lowercases_strips_punctuation_and_collapses_spaces() {
        assert_eq!(normalize_for_compare("  Hello,   WORLD!! "), "hello world");
    }

    #[test]
    fn keeps_vietnamese_diacritics() {
        assert_eq!(
            normalize_for_compare("Được rồi, ĐI thôi."),
            "được rồi đi thôi"
        );
        assert_ne!(normalize_for_compare("mà"), normalize_for_compare("ma"));
    }

    #[test]
    fn nfd_and_nfc_inputs_compare_equal() {
        let nfd: String = "Tiếng Việt".nfd().collect();
        assert_eq!(
            normalize_for_compare(&nfd),
            normalize_for_compare("Tiếng Việt")
        );
    }

    #[test]
    fn keeps_digits_and_treats_symbols_as_separators() {
        assert_eq!(normalize_for_compare("API v2.0 — 100%"), "api v2 0 100");
    }

    #[test]
    fn empty_and_punctuation_only_become_empty() {
        assert_eq!(normalize_for_compare(""), "");
        assert_eq!(normalize_for_compare("...!?"), "");
    }
}
