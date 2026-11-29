//! An `OSC 5522` clipboard write that fits in one body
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
