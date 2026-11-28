//! `tools/scripts/perf-gate-write.sh`, the writer behind `perf-gate.sh --update`, on a trimmed
//! budgets file: what a full update writes, what `--only` rewrites and leaves alone, and each
//! refusal.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const RUSTC: &str = "rustc 1.93.0 (254b59607 2026-01-19)";

const BUDGETS: &str = r#"# The gated entries.
rustc = "rustc 1.93.0 (254b59607 2026-01-19)"

[gate.ingest]
fn = "ingest2::timed"
kind = "ingest"
inputs = "cat less"

[gate.cells]
fn = "frame::timed_cells"
kind = "other"
bench = "frame"
inputs = ["cat 1 full cells", "yes-1 1 incremental cells"]

[ingest.cat.x86_64]
ir = { value = 100, set_in = "2026-11-15, x86_64", reason = "first baseline" }
d1-64.d1mw = { lo = 10, hi = 12, set_in = "2026-11-17, x86_64", reason = "the band" }

[ingest.less.x86_64]
ir = { value = 200, set_in = "2026-11-15, x86_64", reason = "first baseline" }

[cells.cat-1-full-cells.x86_64]
ir = { value = 1000, set_in = "2026-11-28, x86_64", reason = "first pin" }
d1-64.d1mw = { value = 50, set_in = "2026-11-28, x86_64", reason = "first pin" }

[cells.yes-1-1-incremental-cells.x86_64]
ir = { value = 2000, set_in = "2026-11-28, x86_64", reason = "first pin" }

[ingest.cat.aarch64]
ir = { value = 90, set_in = "2026-11-15, aarch64", reason = "first baseline" }
"#;

/// Every entry's figures as they stand, but `cells.cat-1-full-cells`'s.
const REST: &str = "ingest.cat.x86_64\tir\t100\n\
    ingest.cat.x86_64\td1-64.d1mw\t10 12\n\
    ingest.less.x86_64\tir\t200\n\
    cells.yes-1-1-incremental-cells.x86_64\tir\t2000\n";

const CAT_CELLS: &str = "[cells.cat-1-full-cells.x86_64]";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir() -> Dir {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("xtask-perf-gate-write-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("a directory");
    fs::write(d.join("perf-budgets.toml"), BUDGETS).expect("a write");
    Dir(d)
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/scripts/perf-gate-write.sh")
}

struct Ran {
    code: Option<i32>,
    out: String,
}

/// The writer over `d`'s budgets with `measured` as the run's figures, writing into a work
/// directory nothing has created.
fn write(d: &Dir, measured: &str, rustc: &str, extra: &[&str]) -> Ran {
    fs::write(d.0.join("measured.tsv"), measured).expect("a write");
    let out = Command::new("bash")
        .arg(script())
        .arg("--budgets")
        .arg(d.0.join("perf-budgets.toml"))
        .arg("--measured")
        .arg(d.0.join("measured.tsv"))
        .args([
            "--isa",
            "x86_64",
            "--rustc",
            rustc,
            "--set-in",
            "2026-11-28, x86_64",
        ])
        .arg("--out")
        .arg(written(d))
        .args(extra)
        .output()
        .expect("bash runs");
    Ran {
        code: out.status.code(),
        out: format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    }
}

fn written(d: &Dir) -> PathBuf {
    d.0.join("work/fresh/perf-budgets.toml")
}

/// The file without one entry's table.
fn without(text: &str, table: &str) -> String {
    let mut keep = Vec::new();
    let mut skip = false;
    for line in text.lines() {
        if line.starts_with('[') {
            skip = line == table;
        }
        if !skip {
            keep.push(line);
        }
    }
    keep.join("\n")
}

fn table(text: &str, table: &str) -> String {
    let mut keep = Vec::new();
    let mut on = false;
    for line in text.lines() {
        if line.starts_with('[') {
            on = line == table;
        }
        if on && !line.is_empty() {
            keep.push(line);
        }
    }
    keep.join("\n")
}

#[test]
fn an_update_into_a_fresh_work_directory_writes_the_file() {
    let d = dir();
    let measured = format!(
        "{REST}cells.cat-1-full-cells.x86_64\tir\t1000\ncells.cat-1-full-cells.x86_64\td1-64.d1mw\t50\n"
    )
    .replace("ingest.less.x86_64\tir\t200", "ingest.less.x86_64\tir\t190");
    let r = write(&d, &measured, RUSTC, &[]);
    assert_eq!(r.code, Some(0), "{}", r.out);
    let w = fs::read_to_string(written(&d)).expect("the file is written");
    assert!(w.contains("ir = { value = 190, set_in = \"2026-11-28, x86_64\", reason = \"ratchet: lowered from 200\" }"), "{w}");
    assert!(
        w.contains("[ingest.cat.aarch64]"),
        "another ISA's entry is kept: {w}"
    );
}

#[test]
fn only_rewrites_every_count_of_its_entry_and_leaves_the_rest_byte_for_byte() {
    let d = dir();
    let measured =
        "cells.cat-1-full-cells.x86_64\tir\t990\ncells.cat-1-full-cells.x86_64\td1-64.d1mw\t49\n";
    let r = write(&d, measured, RUSTC, &["--only", "cells.cat-1-full-cells"]);
    assert_eq!(r.code, Some(0), "{}", r.out);
    let w = fs::read_to_string(written(&d)).expect("the file is written");
    assert_eq!(without(&w, CAT_CELLS), without(BUDGETS, CAT_CELLS));
    assert_eq!(
        table(&w, CAT_CELLS),
        "[cells.cat-1-full-cells.x86_64]\n\
         ir = { value = 990, set_in = \"2026-11-28, x86_64\", reason = \"ratchet: lowered from 1000\" }\n\
         d1-64.d1mw = { value = 49, set_in = \"2026-11-28, x86_64\", reason = \"ratchet: lowered from 50\" }"
    );
    assert_eq!(
        w.len() - table(&w, CAT_CELLS).len(),
        BUDGETS.len() - table(BUDGETS, CAT_CELLS).len()
    );
}

#[test]
fn a_gate_name_selects_each_of_its_entries() {
    let d = dir();
    let r = write(&d, "", RUSTC, &["--resolve", "--only", "cells"]);
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert_eq!(
        r.out,
        "cells.cat-1-full-cells.x86_64\ncells.yes-1-1-incremental-cells.x86_64\n"
    );
}

#[test]
fn an_unknown_only_name_refuses() {
    let d = dir();
    let r = write(&d, "", RUSTC, &["--resolve", "--only", "cels"]);
    assert_eq!(r.code, Some(2), "{}", r.out);
    assert!(r.out.contains("cels"), "{}", r.out);
    let r = write(
        &d,
        "cells.cat-1-full-cells.x86_64\tir\t990\n",
        RUSTC,
        &["--only", "cels"],
    );
    assert_eq!(r.code, Some(2), "{}", r.out);
    assert!(!written(&d).exists());
}

#[test]
fn an_entry_whose_runs_disagreed_is_never_written() {
    let d = dir();
    let measured =
        "cells.cat-1-full-cells.x86_64\tir\t990\ncells.cat-1-full-cells.x86_64\td1-64.d1mw\t49\n";
    let r = write(
        &d,
        measured,
        RUSTC,
        &["--only", "cells.cat-1-full-cells", "--hard", "1"],
    );
    assert_eq!(r.code, Some(1), "{}", r.out);
    assert!(
        r.out.contains("failed a check no figure can answer"),
        "{}",
        r.out
    );
    assert!(!written(&d).exists());
}

#[test]
fn a_raise_needs_a_reason() {
    let d = dir();
    let measured =
        "cells.cat-1-full-cells.x86_64\tir\t1100\ncells.cat-1-full-cells.x86_64\td1-64.d1mw\t50\n";
    let r = write(&d, measured, RUSTC, &["--only", "cells.cat-1-full-cells"]);
    assert_eq!(r.code, Some(1), "{}", r.out);
    assert!(r.out.contains("a raise needs --reason"), "{}", r.out);
    assert!(!written(&d).exists());
    let r = write(
        &d,
        measured,
        RUSTC,
        &[
            "--only",
            "cells.cat-1-full-cells",
            "--reason",
            "the build grew",
        ],
    );
    assert_eq!(r.code, Some(0), "{}", r.out);
    let w = fs::read_to_string(written(&d)).expect("the file is written");
    assert!(
        w.contains(
            "ir = { value = 1100, set_in = \"2026-11-28, x86_64\", reason = \"the build grew\" }"
        ),
        "{w}"
    );
    assert!(
        w.contains(
            "d1-64.d1mw = { value = 50, set_in = \"2026-11-28, x86_64\", reason = \"first pin\" }"
        ),
        "an unchanged count keeps its line: {w}"
    );
}

#[test]
fn only_refuses_under_another_rustc() {
    let d = dir();
    let measured =
        "cells.cat-1-full-cells.x86_64\tir\t990\ncells.cat-1-full-cells.x86_64\td1-64.d1mw\t49\n";
    let r = write(
        &d,
        measured,
        "rustc 1.94.0 (aaaaaaaaa 2026-03-01)",
        &["--only", "cells.cat-1-full-cells"],
    );
    assert_eq!(r.code, Some(2), "{}", r.out);
    assert!(!written(&d).exists());
}
