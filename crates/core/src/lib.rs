//! Forge-neutral core of pult: store, rules, proposals and the command/query API.
//!
//! Module layout and ownership: docs/architecture.md. Behaviour: docs/spec.md.

pub mod adoption;
pub mod api;
pub mod config;
pub mod dashboard;
pub mod deps;
pub mod domain;
pub mod filter;
pub mod forge;
pub mod generate;
pub mod merge;
pub mod owners;
pub mod rules;
pub mod secret;
pub mod sink;
pub mod store;
pub mod sync;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// `s` without control characters and bidirectional format characters (U+061C, U+200E,
/// U+200F, U+202A-U+202E, U+2066-U+2069): forge text must not reach a terminal with escape
/// sequences of its own, or reorder the text around it.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn clean_drops_control_and_bidi_characters() {
        assert_eq!(
            super::clean(
                "a\x1b[2Jb\u{202E}c\u{2066}d\u{2069}e\u{202A}f\u{200E}g\u{200F}h\u{061C}i"
            ),
            "a[2Jbcdefghi"
        );
    }
}
