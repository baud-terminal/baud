//! An `OSC 5522` clipboard write, its data decoded as it arrives
//! (`[[source: kitty-clipboard]]` 100-170): opened by `type=write`, its parts
//! sent as `type=wdata`, ended by an empty `type=wdata`, and answered with
//! one packet.

use baud_core::*;
use baud_domain::{ClipboardBudget, ClipboardContent, ClipboardRefusals};

mod support;

/// The PNG signature and the start of its header chunk.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01";

/// RFC 4648 base64, padded, for building bodies.
fn b64(data: &[u8]) -> Vec<u8> {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for g in data.chunks(3) {
        let mut b = [0u8; 3];
        b[..g.len()].copy_from_slice(g);
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= g.len() {
                out.push(A[usize::try_from((n >> (18 - 6 * i)) & 63).expect("a sextet")]);
            } else {
                out.push(b'=');
            }
        }
    }
    out
}

fn osc(body: &[u8]) -> Vec<u8> {
    let mut v = b"\x1b]5522;".to_vec();
    v.extend_from_slice(body);
    v.extend_from_slice(b"\x1b\\");
    v
}

fn open() -> Vec<u8> {
    osc(b"type=write")
}

fn data(mime: &[u8], chunk: &[u8]) -> Vec<u8> {
    let mut body = b"type=wdata:mime=".to_vec();
    body.extend_from_slice(&b64(mime));
    body.push(b';');
    body.extend_from_slice(chunk);
    osc(&body)
}

fn end() -> Vec<u8> {
    osc(b"type=wdata")
}

fn answer(status: &str) -> Vec<u8> {
    format!("\x1b]5522;type=write:status={status}\x1b\\").into_bytes()
}

/// The parts `Term::clipboard` shows, `(type, octets)`.
macro_rules! shown {
    ($t:expr) => {
        $t.clipboard().map(|w| match w.content {
            ClipboardContent::Typed(p) => p
                .iter()
                .map(|p| (p.mime.essence().to_vec(), p.data.to_vec()))
                .collect::<Vec<_>>(),
            other => panic!("a write over 5522 publishes typed parts, not {other:?}"),
        })
    };
}

/// What the terminal answered, the parts it published, `(type, octets)`,
/// and what it refused.
type Seen = (Vec<u8>, Option<Vec<(Vec<u8>, Vec<u8>)>>, ClipboardRefusals);

fn run(budget: Option<ClipboardBudget>, packets: &[Vec<u8>]) -> Seen {
    let ws = support::CORPUS;
    let owned = Owned::new(&ws);
    let mut owned = match budget {
        Some(b) => owned.with_clipboard(b),
        None => owned,
    };
    let mut t = Term::new(owned.storage(), &ws);
    let bytes: Vec<u8> = packets.concat();
    support::feed(&mut t, &bytes);
    let parts = shown!(t);
    let refused = t.clipboard_refusals();
    (t.reply().to_vec(), parts, refused)
}

#[test]
fn a_png_written_over_5522_is_published_with_its_mime_type() {
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(4096)),
        &[open(), data(b"image/png", &b64(PNG)), end()],
    );
    assert_eq!(parts, Some(vec![(b"image/png".to_vec(), PNG.to_vec())]));
    assert_eq!(reply, answer("DONE"));
    assert_eq!(refused.typed, 0);
}

#[test]
fn a_second_write_while_one_is_open_answers_ebusy() {
    let (reply, parts, refused) = run(Some(ClipboardBudget::of_text(4096)), &[open(), open()]);
    assert_eq!(parts, None);
    assert_eq!(reply, answer("EBUSY"));
    assert_eq!(refused.typed, 1);
}

#[test]
fn a_write_with_no_clip_area_answers_eperm() {
    let (reply, parts, refused) = run(None, &[open(), data(b"image/png", &b64(PNG)), end()]);
    assert_eq!(parts, None, "nothing is published");
    assert_eq!(reply, answer("EPERM"), "one answer, the rest ignored");
    assert_eq!(refused.typed, 1);
}

#[test]
fn after_an_error_packets_are_ignored_until_the_next_write() {
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(4096)),
        &[
            open(),
            data(b"text/plain", b"@@@@"),
            data(b"text/plain", &b64(b"ignored")),
            end(),
            open(),
            data(b"image/png", &b64(PNG)),
            end(),
        ],
    );
    assert_eq!(parts, Some(vec![(b"image/png".to_vec(), PNG.to_vec())]));
    let mut want = answer("EINVAL");
    want.extend_from_slice(&answer("DONE"));
    assert_eq!(reply, want);
    assert_eq!(refused.typed, 1);
}

#[test]
fn a_new_write_keeps_the_shown_one_until_it_opens() {
    let ws = support::CORPUS;
    let mut owned = Owned::new(&ws).with_clipboard(ClipboardBudget::of_text(4096));
    let mut t = Term::new(owned.storage(), &ws);
    support::feed(
        &mut t,
        &[open(), data(b"image/png", &b64(PNG)), end()].concat(),
    );
    let png = Some(vec![(b"image/png".to_vec(), PNG.to_vec())]);
    assert_eq!(shown!(t), png);
    support::feed(&mut t, &data(b"text/plain", &b64(b"stray")));
    assert_eq!(shown!(t), png, "a packet outside a write leaves it shown");
    support::feed(&mut t, &open());
    assert_eq!(shown!(t), None, "the next write replaces it as it opens");
    assert_eq!(t.clipboard_refusals().typed, 0);
    assert_eq!(t.clipboard_refusals().aliases_dropped, 0);
}

#[test]
fn a_write_after_a_failed_one_is_answered() {
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(4096)),
        &[
            open(),
            data(b"text/plain", b"@@@@"),
            open(),
            data(b"image/png", &b64(PNG)),
            end(),
        ],
    );
    let mut want = answer("EINVAL");
    want.extend_from_slice(&answer("DONE"));
    assert_eq!(
        reply, want,
        "the failed write answered once, the next one DONE"
    );
    assert_eq!(parts, Some(vec![(b"image/png".to_vec(), PNG.to_vec())]));
    assert_eq!(refused.typed, 1);
}

/// A PNG of `n` octets past its signature and header, the rest computed.
fn png(n: usize) -> Vec<u8> {
    let mut v = PNG.to_vec();
    v.extend((0..n).map(|i| u8::try_from(i * 31 % 251).expect("a byte")));
    v
}

/// `run`'s terminal, fed `bytes` in two pieces cut at `cut`.
fn run_cut(budget: ClipboardBudget, bytes: &[u8], cut: usize) -> Seen {
    let ws = support::CORPUS;
    let owned = Owned::new(&ws);
    let mut owned = owned.with_clipboard(budget);
    let mut t = Term::new(owned.storage(), &ws);
    let (a, b) = bytes.split_at(cut);
    support::feed(&mut t, a);
    support::feed(&mut t, b);
    let parts = shown!(t);
    let refused = t.clipboard_refusals();
    (t.reply().to_vec(), parts, refused)
}

#[test]
fn a_png_larger_than_one_osc_body_is_published_whole() {
    let img = png(2000);
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(4096)),
        &[open(), data(b"image/png", &b64(&img)), end()],
    );
    assert_eq!(parts, Some(vec![(b"image/png".to_vec(), img)]));
    assert_eq!(reply, answer("DONE"));
    assert_eq!(refused.typed, 0);
}

#[test]
fn a_quantum_split_at_a_body_boundary_decodes_whole() {
    let img = png(1200);
    let packet = data(b"image/png", &b64(&img));
    let semi = packet
        .iter()
        .skip(7)
        .position(|&c| c == b';')
        .expect("the `;` the data follows")
        + 7;
    let start = open().len() + semi + 1;
    let bytes = [open(), packet, end()].concat();
    for r in 1..4 {
        let cut = start + 4 * 120 + r;
        let (reply, parts, refused) = run_cut(ClipboardBudget::of_text(4096), &bytes, cut);
        assert_eq!(
            parts,
            Some(vec![(b"image/png".to_vec(), img.clone())]),
            "cut {r} into a quantum"
        );
        assert_eq!(reply, answer("DONE"), "cut {r} into a quantum");
        assert_eq!(refused.typed, 0);
    }
}

#[test]
fn a_wdata_past_the_clip_area_answers_efbig() {
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(64)),
        &[open(), data(b"image/png", &b64(&png(20_000))), end()],
    );
    assert_eq!(parts, None);
    assert_eq!(reply, answer("EFBIG"));
    assert_eq!(refused.typed, 1);
    assert_eq!(refused.total(), 1);
}

#[test]
fn a_packet_cut_off_then_the_end_packet_answers_einval_and_publishes_nothing() {
    let mut cut = b"\x1b]5522;type=wdata:mime=".to_vec();
    cut.extend_from_slice(&b64(b"image/png"));
    cut.push(b';');
    cut.extend_from_slice(&b64(&[7u8; 225_000]));
    let (at_cut, _, refused_at_cut) = run(
        Some(ClipboardBudget::of_text(300_000)),
        &[open(), cut.clone(), b"\x1b]52;c;aGk".to_vec()],
    );
    assert_eq!(
        at_cut,
        answer("EINVAL"),
        "the cut answers before any end packet"
    );
    assert_eq!(refused_at_cut.typed, 1);
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(300_000)),
        &[open(), cut, b"\x1b]52;c;aGk".to_vec(), end()],
    );
    assert_eq!(parts, None);
    assert_eq!(reply, answer("EINVAL"));
    assert_eq!(refused.typed, 1);
}

/// A `wdata` packet routed past the `;` and never terminated.
fn cut_packet() -> Vec<u8> {
    let mut cut = b"\x1b]5522;type=wdata:mime=".to_vec();
    cut.extend_from_slice(&b64(b"image/png"));
    cut.push(b';');
    cut.extend_from_slice(&b64(&[7u8; 225_000]));
    cut
}

/// An `OSC 52` write of `hi` to the clipboard.
fn osc52_hi() -> Vec<u8> {
    b"\x1b]52;c;aGk=\x1b\\".to_vec()
}

/// `run`'s terminal with a 300,000-octet area, and what `Term::clipboard`
/// shows as its `Debug` text, whatever the write's kind.
fn run_shown(packets: &[Vec<u8>]) -> (Vec<u8>, Option<String>, ClipboardRefusals) {
    let ws = support::CORPUS;
    let owned = Owned::new(&ws);
    let mut owned = owned.with_clipboard(ClipboardBudget::of_text(300_000));
    let mut t = Term::new(owned.storage(), &ws);
    support::feed(&mut t, &packets.concat());
    let shown = t.clipboard().map(|w| format!("{:?}", w.content));
    let refused = t.clipboard_refusals();
    (t.reply().to_vec(), shown, refused)
}

#[test]
fn a_cut_packet_does_not_swallow_the_next_osc_52_write() {
    let (_, hi, _) = run_shown(&[osc52_hi()]);
    assert!(hi.is_some(), "an `OSC 52` write alone is published");
    let (reply, shown, refused) = run_shown(&[open(), cut_packet(), osc52_hi(), end()]);
    assert_eq!(shown, hi, "the `OSC 52` write after the cut is published");
    assert_eq!(reply, answer("EINVAL"));
    assert_eq!(refused.typed, 1);
    assert_eq!(refused.total(), 1);
}

#[test]
fn a_packet_cut_by_another_osc_answers_einval_once() {
    let title = b"\x1b]0;t\x1b\\".to_vec();
    let (reply, shown, refused) = run_shown(&[open(), cut_packet(), title, end()]);
    assert_eq!(shown, None);
    assert_eq!(reply, answer("EINVAL"));
    assert_eq!(refused.typed, 1);
    assert_eq!(refused.total(), 1);
}

#[test]
fn a_packet_cut_by_can_answers_einval_once() {
    let (_, hi, _) = run_shown(&[osc52_hi()]);
    assert!(hi.is_some(), "an `OSC 52` write alone is published");
    for cancel in [0x18u8, 0x1a] {
        let (reply, shown, refused) = run_shown(&[open(), cut_packet(), vec![cancel], end()]);
        assert_eq!(shown, None, "{cancel:#04x} then the end packet");
        assert_eq!(reply, answer("EINVAL"), "{cancel:#04x} then the end packet");
        assert_eq!(refused.typed, 1, "{cancel:#04x} then the end packet");
        let (reply, shown, refused) =
            run_shown(&[open(), cut_packet(), vec![cancel], osc52_hi(), end()]);
        assert_eq!(shown, hi, "{cancel:#04x} then an `OSC 52` write");
        assert_eq!(
            reply,
            answer("EINVAL"),
            "{cancel:#04x} then an `OSC 52` write"
        );
        assert_eq!(refused.typed, 1, "{cancel:#04x} then an `OSC 52` write");
    }
}

#[test]
fn a_packet_cut_by_another_osc_is_answered_at_the_cut() {
    let einval = answer("EINVAL");
    let (reply, parts, refused) = run(
        Some(ClipboardBudget::of_text(300_000)),
        &[open(), cut_packet(), b"\x1b]0;t\x1b\\".to_vec()],
    );
    assert_eq!(
        reply
            .windows(einval.len())
            .filter(|w| *w == einval.as_slice())
            .count(),
        1,
        "the cut is answered once, with no end packet"
    );
    assert!(reply.ends_with(&einval), "the answer follows the cut");
    assert_eq!(parts, None);
    assert_eq!(refused.typed, 1);
}

#[test]
fn a_5522_write_after_a_cut_osc_52_publishes_only_its_own_bytes() {
    let mut cut52 = b"\x1b]52;c;".to_vec();
    cut52.extend_from_slice(&b64(&[5u8; 3000]));
    cut52.push(0x18);
    let (reply, parts, _) = run(
        Some(ClipboardBudget::of_text(4096)),
        &[cut52, open(), data(b"image/png", &b64(PNG)), end()],
    );
    assert_eq!(
        parts,
        Some(vec![(b"image/png".to_vec(), PNG.to_vec())]),
        "the published part is the write's own octets"
    );
    assert!(reply.ends_with(&answer("DONE")));
}
