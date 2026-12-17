//! **A slot refilled at once feeds as a fresh one**: the parser keeps no
//! byte of a slot past its feed but the placement's look-back tail, so a
//! read refilled into the same slot, at once, draws the screen fresh
//! buffers draw, at every read size and across the look-back's 32 bytes.

mod support;

use baud_core::*;
use baud_domain::HostTime;
use support::{screen, with_term};

const SIZE: WinSize = WinSize {
    ws_row: 6,
    ws_col: 20,
};

/// Text, a placed cursor hidden across reads, UTF-8 and a wide character,
/// an SGR and an erase: the look-back and the open states a split leaves.
const BYTES: &[u8] = "\x1b[31mhello \u{4e2d}\u{6587} w\u{e9}rld\x1b[0m\r\n\x1b[3;7H\x1b[?25l\
abcdefghijklmnopqrstuvwxyz0123456789\x1b[2K\x1b[4;1Hlast \u{1f600} line\x1b[?25h"
    .as_bytes();

/// The screen after `BYTES` in reads of `read` bytes, each in a buffer
/// of its own.
fn fresh(read: usize) -> Vec<PackedCell> {
    with_term(&SIZE, |t| {
        for piece in BYTES.chunks(read) {
            let mut own = piece.to_vec();
            let _ = t.feed_slot(&mut own, BytePos::ZERO, HostTime::ZERO);
        }
        screen(t)
    })
}

/// The same, every read refilled into one slot as soon as the last feed
/// returned it.
fn reused(read: usize) -> Vec<PackedCell> {
    with_term(&SIZE, |t| {
        let mut slot = [0xffu8; 64];
        for piece in BYTES.chunks(read) {
            slot[..piece.len()].copy_from_slice(piece);
            let _ = t.feed_slot(&mut slot[..piece.len()], BytePos::ZERO, HostTime::ZERO);
        }
        screen(t)
    })
}

#[test]
fn a_slot_refilled_at_once_draws_what_fresh_buffers_draw() {
    for read in [1, 2, 3, 5, 7, 16, 31, 32, 33, 64] {
        assert_eq!(reused(read), fresh(read), "reads of {read}");
    }
}

#[test]
fn a_read_fed_in_parts_from_its_own_numbering_draws_it_whole() {
    let whole = fresh(BYTES.len());
    for cut in [1, 9, 31, 32, 33, 70] {
        let parts = with_term(&SIZE, |t| {
            let mut slot = BYTES.to_vec();
            let _ = t.feed_slot(&mut slot[..cut], BytePos::ZERO, HostTime::ZERO);
            let _ = t.feed_slot(&mut slot, BytePos::from_index(cut), HostTime::ZERO);
            screen(t)
        });
        assert_eq!(parts, whole, "cut at {cut}");
    }
}
