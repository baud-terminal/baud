//! **The image path's counts** (`ImageTraffic`): each moves on the graphics
//! command that makes its event and on no other -- an animation advance,
//! a jump back, an edit refused for space, an eviction for a slot and one
//! for room in the arena -- and `Term::image_traffic` reads the store's.

use baud_core::*;
use baud_domain::{ImageBudget, ImageMotion, ImagePx, KittyId};

fn feed(t: &mut Term<'_>, bytes: &[u8]) -> Vec<u8> {
    let _ = t.feed_slot(
        &mut <[u8]>::to_vec(bytes),
        BytePos::ZERO,
        baud_domain::HostTime::ZERO,
    );
    while t.decode_step(baud_domain::DecodeBudget::ALL) == baud_domain::DecodeProgress::More {}
    let replies = t.reply().to_vec();
    t.clear_reply();
    replies
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for q in data.chunks(3) {
        let mut b = [0u8; 3];
        b[..q.len()].copy_from_slice(q);
        let n = u32::from_be_bytes([0, b[0], b[1], b[2]]);
        for k in 0..4 {
            match k <= q.len() {
                true => out.push(B64[usize::try_from((n >> (18 - 6 * k)) & 63).unwrap()]),
                false => out.push(b'='),
            }
        }
    }
    out
}

fn apc(ctrl: &str, payload: &[u8]) -> Vec<u8> {
    let mut v = b"\x1b_G".to_vec();
    v.extend_from_slice(ctrl.as_bytes());
    if !payload.is_empty() {
        v.push(b';');
        v.extend_from_slice(payload);
    }
    v.extend_from_slice(b"\x1b\\");
    v
}

/// A terminal with `words` of image memory, cells of 2x2 pixels.
fn arena<R>(words: usize, f: impl FnOnce(&mut Term<'_>) -> R) -> R {
    let ws = WinSize {
        ws_row: 24,
        ws_col: 80,
    };
    let mut owned = Owned::new(&ws).with_images(ImageBudget::of(words));
    let mut t = Term::new(owned.storage(), &ws);
    t.set_cell_size(ImagePx::of(2), ImagePx::of(2));
    f(&mut t)
}

fn opaque(seed: &mut u32, n: usize) -> Vec<u8> {
    (0..n)
        .flat_map(|_| {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_be_bytes();
            [r, g, b, 255]
        })
        .collect()
}

/// An 8x8 image, its root of 64 colours, then 47 frames of 2x2 each over
/// the one before, but frame 3, which is over the root as frame 2 is: in
/// 4096 words, kept as records.
fn rooted(t: &mut Term<'_>) {
    let mut seed = 0x9e37_79b9_u32;
    let root: Vec<u8> = (0..64u8)
        .flat_map(|i| [i * 4, 255 - i * 3, i ^ 0x5a, 255])
        .collect();
    let mut cmds = vec![
        b"\x1b[H".to_vec(),
        apc("a=T,f=32,s=8,v=8,i=1,q=1", &b64(&root)),
    ];
    for k in 2..=48u32 {
        let (x, y) = ((k * 3) % 7, (k * 5) % 7);
        let base = match k {
            3 => 1,
            _ => k - 1,
        };
        let keys = format!("a=f,f=32,s=2,v=2,x={x},y={y},c={base},i=1,q=1");
        cmds.push(apc(&keys, &b64(&opaque(&mut seed, 4))));
    }
    for c in cmds {
        let r = feed(t, &c);
        assert!(r.is_empty(), "{}", String::from_utf8_lossy(&r));
    }
    let id = t.images().kitty_image(KittyId::of(1)).unwrap();
    let words = t.images().stored_words(id).unwrap();
    assert!(words < 48 * 64, "the premise: records, {words} words");
}

/// Frame `k` made the one shown, and the tick that composes it.
fn show(t: &mut Term<'_>, k: u32) {
    assert!(feed(t, &apc(&format!("a=a,i=1,c={k},q=2"), b"")).is_empty());
    t.animate_images(baud_domain::HostTime::ZERO, ImageMotion::Hold);
}

/// **An advance composes one record**: frame 4, made over frame 3, shown
/// after frame 3 applies its own record alone, and is no jump. Fails if
/// `compose_frames` does not add what `compose` applied.
#[test]
fn an_advance_composes_one_record() {
    arena(4096, |t| {
        rooted(t);
        show(t, 3);
        let before = t.image_traffic();
        show(t, 4);
        let after = t.image_traffic();
        assert_eq!(
            after.composed().count() - before.composed().count(),
            1,
            "records composed"
        );
        assert_eq!(after.jumps(), before.jumps(), "an advance is no jump");
    });
}

/// **A jump back replays its chain, and a wrap is no jump**: from frame
/// 48 to frame 20 applies frames 20 down to the root, 20 records, a jump
/// of 20 -- the frames made records when the arena stopped holding them
/// whole are each over the one before, frame 3 too; from 48 to the first
/// applies the root alone, no jump.
/// Fails if a jump is not counted, or its records are not.
#[test]
fn a_jump_back_counts_the_records_it_replays() {
    arena(4096, |t| {
        rooted(t);
        show(t, 48);
        let before = t.image_traffic();
        show(t, 20);
        let after = t.image_traffic();
        assert_eq!(after.jumps().count() - before.jumps().count(), 1, "jumps");
        assert_eq!(
            after.jump_records().count() - before.jump_records().count(),
            20,
            "jump records"
        );
        show(t, 48);
        let before = t.image_traffic();
        show(t, 1);
        let after = t.image_traffic();
        assert_eq!(
            after.jumps(),
            before.jumps(),
            "a wrap to the first is no jump"
        );
    });
}

/// **An edit refused for space is counted**: `r=48` edits of frame 48,
/// each a record after the last, until the arena holds no more and one is
/// refused ENOSPC; one refusal, none before it. Fails if the `r=` edit's
/// refusal is not counted.
#[test]
fn an_edit_refused_for_space_is_counted() {
    arena(4096, |t| {
        rooted(t);
        let mut n = 0usize;
        loop {
            let (x, y) = (n % 6, (n / 6) % 6);
            let c = u8::try_from(n % 251).unwrap();
            let edit = apc(
                &format!("a=f,f=32,s=3,v=3,x={x},y={y},r=48,i=1,q=1"),
                &b64(&[c, 255 - c, 90, 255].repeat(9)),
            );
            let before = t.image_traffic().edit_refusals().count();
            let r = feed(t, &edit);
            let after = t.image_traffic().edit_refusals().count();
            if !r.is_empty() {
                assert!(r.windows(6).any(|w| w == b"ENOSPC"), "the premise: ENOSPC");
                assert_eq!(after - before, 1, "the refusal counted");
                break;
            }
            assert_eq!(after, before, "an edit taken is no refusal");
            n += 1;
            assert!(n < 10_000, "the premise: the arena fills");
        }
    });
}

/// **An eviction for want of a slot**: 40 one-pixel images in an
/// arena that holds them all, more than the store has slots, so each
/// eviction is for a slot and none for the arena. Fails if an eviction
/// for a slot is not counted as one.
#[test]
fn an_eviction_for_a_slot_counts_as_one() {
    arena(1 << 20, |t| {
        for i in 1..=40 {
            let put = apc(
                &format!("a=t,f=32,s=1,v=1,i={i},q=1"),
                &b64(&[9, 9, 9, 255]),
            );
            assert!(feed(t, &put).is_empty());
        }
        let evicted = t.images().images_evicted;
        assert!(evicted > 0, "the premise: evictions");
        let traffic = t.image_traffic();
        assert_eq!(
            traffic.evicted_slots().count(),
            u64::try_from(evicted).unwrap(),
            "for slots"
        );
        assert_eq!(traffic.evicted_arena().count(), 0, "for the arena");
    });
}

/// **An eviction for want of room in the arena**: two 48x48 images
/// in 4096 words, which holds one, so the second evicts the first with
/// slots free. Fails if an eviction for the arena is not counted as one.
#[test]
fn an_eviction_for_the_arena_counts_as_one() {
    arena(4096, |t| {
        let data = b64(&[7, 7, 7, 255].repeat(48 * 48));
        for i in 1..=2 {
            let put = apc(&format!("a=t,f=32,s=48,v=48,i={i},q=1"), &data);
            assert!(feed(t, &put).is_empty());
        }
        assert_eq!(t.images().images_evicted, 1, "the premise: one eviction");
        let traffic = t.image_traffic();
        assert_eq!(traffic.evicted_arena().count(), 1, "for the arena");
        assert_eq!(traffic.evicted_slots().count(), 0, "for slots");
    });
}

/// **`Term::image_traffic` is the store's**, after a jump that moved
/// three of its counts. Fails if the terminal reads anything but
/// `ImageStore::traffic`.
#[test]
fn the_terminals_traffic_is_the_stores() {
    arena(4096, |t| {
        rooted(t);
        show(t, 48);
        show(t, 20);
        assert_ne!(t.image_traffic(), ImageTraffic::ZERO, "counts moved");
        assert_eq!(t.image_traffic(), t.images().traffic());
    });
}
