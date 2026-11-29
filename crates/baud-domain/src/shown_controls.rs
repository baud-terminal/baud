//! The characters a prompt shows as U+FFFD when it shows text a program
//! sent: the C0 and C1 controls, `DEL`, and the bidi controls.

/// Whether `c` is shown as U+FFFD: a C0 or C1 control, `DEL`, or a bidi
/// control -- ALM, LRM, RLM, the embeddings and overrides with PDF, and the
/// isolates with PDI.
///
/// ```
/// use baud_domain::is_shown_as_replacement;
/// assert!(is_shown_as_replacement('\u{1b}'));
/// assert!(is_shown_as_replacement('\u{9b}'));
/// assert!(is_shown_as_replacement('\u{202e}'));
/// assert!(!is_shown_as_replacement('a'));
/// ```
pub fn is_shown_as_replacement(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}
