//! **`Term::return_to_ground` drops what is in flight and keeps the rest**:
//! a half-read sequence, string or character, and a half-decoded image,
//! go; the screen, the cursor and the modes stay; the next bytes parse
//! from ground.

mod support;

use baud_core::*;
use baud_domain::ImageBudget;

/// The terminal fed `before`, returned to ground, then fed `after`, beside
/// one fed `same` whole: the two screens and cursors are one.
fn grounded_reads_as(before: &[u8], after: &[u8], same: &[u8]) {
    let ws = support::CORPUS;
    let mut s = Owned::new(&ws);
    let mut t = Term::new(s.storage(), &ws);
    support::feed(&mut t, before);
    let (cursor, shown) = (t.cursor(), t.cursor_visible());
    t.return_to_ground();
    assert_eq!(t.cursor(), cursor, "{before:?}: the cursor kept");
    assert_eq!(t.cursor_visible(), shown, "{before:?}: the modes kept");
    support::feed(&mut t, after);
    let mut r_s = Owned::new(&ws);
    let mut r = Term::new(r_s.storage(), &ws);
    support::feed(&mut r, same);
    assert_eq!(support::screen(&t), support::screen(&r), "{before:?}");
    assert_eq!(t.cursor(), r.cursor(), "{before:?}");
}

/// **A half-read `CSI`, `OSC` and UTF-8 character are dropped**: what
/// follows is text, as if they had never begun.
#[test]
fn a_half_read_sequence_string_or_character_is_dropped() {
    let hidden = b"\x1b[?25l";
    for (cut, rest, whole) in [
        (&b"ab\x1b[3"[..], &b"1mX"[..], &b"ab1mX"[..]),
        (b"ab\x1b]2;ti", b"X", b"abX"),
        (b"ab\xe2\x82", b"X", b"abX"),
    ] {
        let before = [&hidden[..], cut].concat();
        let same = [&hidden[..], whole].concat();
        grounded_reads_as(&before, rest, &same);
    }
}

/// **A half-decoded Sixel is dropped, not placed**: the `ST` after the
/// return ends nothing, so no image is placed, and the cursor stays.
#[test]
fn a_half_decoded_sixel_is_dropped_not_placed() {
    let ws = support::CORPUS;
    let mut s = Owned::new(&ws).with_images(ImageBudget::of(64 * 48 + 64));
    let mut t = Term::new(s.storage(), &ws);
    support::feed(&mut t, b"\x1bPq#0;2;100;0;0#0~~~~");
    let cursor = t.cursor();
    t.return_to_ground();
    support::feed(&mut t, b"\x1b\\");
    assert_eq!(t.images().placements().count(), 0, "a placed image");
    assert_eq!(t.cursor(), cursor);
}

/// **A kitty upload in parts is dropped**: its first chunk, the return,
/// then its last chunk: the last finishes no upload, so no image is placed.
#[test]
fn a_kitty_upload_in_parts_is_dropped() {
    let ws = support::CORPUS;
    let mut s = Owned::new(&ws).with_images(ImageBudget::of(64 * 48 + 64));
    let mut t = Term::new(s.storage(), &ws);
    support::feed(&mut t, b"\x1b_Ga=T,f=24,s=1,v=2,m=1;AAAA\x1b\\");
    t.return_to_ground();
    support::feed(&mut t, b"\x1b_Gm=0;AAAA\x1b\\");
    assert_eq!(t.images().placements().count(), 0, "a placed image");
}
