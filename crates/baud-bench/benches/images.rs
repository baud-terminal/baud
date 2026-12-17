//! The kitty image path, timed and counted: a recording fed a
//! `READ_CHUNK` at a time, and the decode each read deferred stepped to
//! completion before the next, as the app steps it between reads. The
//! terminal is set up as multibench's baud-core arm sets it up: 200 x 50
//! cells of 10 x 20 px, 10,000 lines of history and the app's image
//! budget, 95 MiB of pixels.
//!
//!   cargo bench -p baud-bench --bench images -- <icat|grad> <reps>
//!
//! `icat` is a logo sent as raw RGB frames under zlib, `grad` one PNG
//! under a Unicode placeholder. The counter gate's `image` tables toggle
//! [`timed`] and the stages inside it. This is its own binary so that no
//! ingest entry's loop shares a caller with it.

use baud_core::*;
use baud_domain::{DecodeBudget, DecodeProgress, Depth, ImageBudget, ImagePx};

fn recording(name: &str) -> Vec<u8> {
    let p = format!(
        "{}/../../tools/tests/recordings/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

fn main() {
    let measures = baud_bench::warm::measures_or_refuse();
    if measures == baud_bench::warm::Measures::Time {
        baud_bench::warm::refuse_while_warm();
    } else {
        baud_bench::warm::refuse_while_counting(&[]);
    }
    let mut args = baud_bench::args();
    let which = args.next().unwrap_or_else(|| "icat".into());
    let reps: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(55);
    let data = match which.as_str() {
        "icat" => recording("kitty/icat-logo-dark-140.raw"),
        "grad" => recording("kitty/grad-80x24-placeholder.raw"),
        other => recording(other),
    };
    // `BAUD_BENCH_PLANT` is the counter gate's layout arm, as `ingest2`
    // reads it: one live allocation of that many bytes, made before the
    // terminal's storage, so the heap places it elsewhere. Five digits;
    // `00000` allocates nothing. The line it prints is what the gate reads
    // back.
    let plant: Vec<u8> = match std::env::var("BAUD_BENCH_PLANT") {
        Ok(v) => {
            assert!(
                v.len() == 5 && v.bytes().all(|b| b.is_ascii_digit()),
                "BAUD_BENCH_PLANT=<five digits>, as 00200"
            );
            eprintln!("heap plant: {v} B");
            vec![0u8; v.parse::<usize>().expect("five digits")]
        }
        Err(_) => {
            eprintln!("heap plant: unset");
            Vec::new()
        }
    };
    std::hint::black_box(&plant);

    let ws = WinSize {
        ws_row: 50,
        ws_col: 200,
    };
    let mut owned = Owned::with_history(&ws, &CacheGeometry::UNKNOWN, Depth::of(10_000))
        .with_images(ImageBudget { pixels: 95 << 18 });
    let mut t = Term::new(owned.storage(), &ws);
    t.set_cell_size(ImagePx::of(10), ImagePx::of(20));
    // The slot a read lands in, made once here and lent to `timed`, so its
    // allocation and zero fill are outside the function the gate counts.
    let mut slot = vec![0u8; READ_CHUNK];
    let (fed, per_rep) = timed(&mut t, &data, &mut slot, reps);

    let mut rates: Vec<f64> = per_rep
        .iter()
        .map(|(s, n)| *n as f64 / *s / (1 << 20) as f64)
        .collect();
    rates.sort_by(|a, b| a.partial_cmp(b).expect("no NaN: every rep took time"));
    let (lo, med, hi) = (rates[0], rates[rates.len() / 2], rates[rates.len() - 1]);
    // A counting run gives no figure on the clock.
    match measures.figure(|| {
        format!("{which}: {med:.1} MB/s [{lo:.1}-{hi:.1}] over {reps} reps, {fed} bytes")
    }) {
        Some(line) => println!("{line}"),
        None => println!("{which}: counted over {reps} reps, {fed} bytes"),
    }
    let im = t.images();
    println!(
        "  images: {} placed now, {} evicted, {} images refused, {} placements refused",
        im.placements().count(),
        im.images_evicted,
        im.images_refused,
        im.placements_refused,
    );
}

/// **What a timed run gives back**: the bytes fed, and each rep's seconds
/// and bytes.
type Timed = (usize, Vec<(f64, usize)>);

/// The timed loop: `reps` passes over `data`, `READ_CHUNK` at a time,
/// each read's deferred decode stepped to completion before the next, so
/// a PNG or `o=z` image is stored inside the rep.
#[inline(never)]
fn timed(t: &mut Term<'_>, data: &[u8], slot: &mut [u8], reps: usize) -> Timed {
    let mut fed = 0usize;
    let mut per_rep = Vec::with_capacity(reps);
    for _ in 0..reps {
        let t0 = std::time::Instant::now();
        let mut at = 0usize;
        while at < data.len() {
            let n = READ_CHUNK.min(data.len() - at);
            slot[..n].copy_from_slice(&data[at..at + n]);
            let _ = t.feed_slot(&mut slot[..n], BytePos::ZERO, baud_domain::HostTime::ZERO);
            while t.decode_step(DecodeBudget::ALL) == DecodeProgress::More {}
            at += n;
            fed += n;
        }
        per_rep.push((t0.elapsed().as_secs_f64(), at));
    }
    (fed, per_rep)
}
