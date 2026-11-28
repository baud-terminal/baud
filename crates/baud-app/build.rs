//! The one thing the app's link asks for: drop the dylibs nothing uses.
//!
//! `otool -L` on the release binary listed CoreData, CoreImage and
//! CloudKit -- pulled in by the AppKit bindings' link directives and never
//! called -- and `/nix/store/...-libiconv-109.100.2/lib/libiconv.2.dylib`:
//! the `libc` crate's Apple module carries `#[link(name = "iconv")]` for
//! bindings this binary never calls (`nm -u` finds no iconv symbol), and the
//! nix toolchain's linker resolves that name to the store's copy rather
//! than `/usr/lib`'s. That last one is an absolute path
//! into this box's nix store, so the binary, and the `.app` bundle made
//! from it, could not launch on a machine without it: a portability defect
//! wearing the shape of a launch-time row. `-dead_strip_dylibs` makes the
//! linker omit a load command whose library exports nothing the binary
//! references, which removes all four.
//!
//! A build script rather than `.cargo/config.toml`: devenv exports
//! `RUSTFLAGS`, and an environment `RUSTFLAGS` replaces every `rustflags`
//! a config file sets, so a flag there would be silently gone under the
//! shell that runs every gate. `cargo:rustc-link-arg-bins` survives it.

//!
//! **And the build's name**: `BAUD_VERSION`, `<package version>+<identifier>`,
//! the logic in `src/build_id.rs`, and `BAUD_RELEASED`, its commit's time in
//! seconds since 1970 or empty, which the About window's age line counts
//! from. It writes no file; a `rustc-env` is all the tree sees of either.
//!
//! **And the example config, held to its shape**: `config.toml.example` is
//! the file baud writes when it finds no config (`src/default_config.rs`),
//! so a line in force, a key with no comment above it, a key or section
//! given twice, or a section out of place stops the build here
//! (`src/config_example.rs`), as a pinned table that does not parse stops
//! `baud-tablegen`.

#[path = "src/build_id.rs"]
mod build_id;
// The build asks only whether the example is the right shape; the
// entries themselves are for the crate's tests (`config.rs`, `mod example`).
#[allow(dead_code)]
#[path = "src/config_example.rs"]
mod config_example;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

/// The build's identifier and its commit's time, and what Cargo should
/// rerun this for. A packager that names the commit names its time too, or
/// none: git is not asked for half of the answer.
fn identifier() -> (String, Option<SystemTime>) {
    println!("cargo:rerun-if-changed=src/build_id.rs");
    println!("cargo:rerun-if-env-changed=BAUD_GIT_REV");
    println!("cargo:rerun-if-env-changed=BAUD_GIT_TIME");
    if let Some(rev) = std::env::var("BAUD_GIT_REV").ok().filter(|r| !r.is_empty()) {
        let id = build_id::told(&rev).unwrap_or_else(|e| panic!("{e}"));
        let time = std::env::var("BAUD_GIT_TIME").map_or(Ok(None), |t| build_id::told_time(&t));
        return (id, time.unwrap_or_else(|e| panic!("{e}")));
    }
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let crate_dir = std::fs::canonicalize(&manifest).expect("the package's folder");
    // The repository found at the crate's folder; each git call below is
    // given all three variables explicitly, so a variable a hook exported
    // reaches none of them. A tree with no `.git` of its own is told its
    // commit by `BAUD_GIT_REV`, above.
    let found = read(
        &crate_dir,
        None,
        &[
            "rev-parse",
            "--absolute-git-dir",
            "--show-toplevel",
            "--git-path",
            "index",
        ],
    )
    .map(|o| o.lines().map(str::to_owned).collect::<Vec<_>>());
    let repo = match found.as_deref() {
        Some([dir, tree, index]) => Some((dir.into(), tree.into(), crate_dir.join(index))),
        _ => None,
    };
    let git = |args: &[&str]| read(&crate_dir, Some(repo.as_ref()?), args);
    match build_id::read(Path::new(&crate_dir), &git) {
        Some(read) => {
            // Canonical, as git's paths are: `CARGO_TARGET_DIR` is taken as
            // written, `..` and symbolic links included.
            let out = std::env::var("OUT_DIR").expect("cargo sets it");
            let out = std::fs::canonicalize(&out).expect("cargo made it");
            let entries = |dir: &Path| {
                std::fs::read_dir(dir).map_or_else(
                    |_| Vec::new(),
                    |entries| entries.flatten().map(|e| e.path()).collect(),
                )
            };
            for path in build_id::rerun_on(&read, &out, &|p| p.exists(), &entries) {
                println!("cargo:rerun-if-changed={}", path.display());
            }
            (read.id, read.time)
        }
        None => (build_id::UNKNOWN.to_owned(), None),
    }
}

/// The git commands a build runs on the project's repository: all read it.
const READS: [&str; 8] = [
    "ls-files",
    "diff",
    "log",
    "rev-parse",
    "show",
    "cat-file",
    "ls-tree",
    "symbolic-ref",
];

/// What `git args` printed in `dir`, trimmed, with the inherited variables
/// taken out and `vars` (git folder, work tree, index) put in; `None` when
/// it failed or `args` is not one of [`READS`], which never runs.
fn read(dir: &Path, vars: Option<&(PathBuf, PathBuf, PathBuf)>, args: &[&str]) -> Option<String> {
    if !args.first().is_some_and(|s| READS.contains(s)) {
        return None;
    }
    let mut c = Command::new("git");
    c.current_dir(dir).args(args).stdin(Stdio::null());
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        c.env_remove(v);
    }
    if let Some((git_dir, tree, index)) = vars {
        c.env("GIT_DIR", git_dir)
            .env("GIT_WORK_TREE", tree)
            .env("GIT_INDEX_FILE", index);
    }
    let out = c.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The example config, read as the file baud writes, or the build stops.
fn example() {
    println!("cargo:rerun-if-changed=config.toml.example");
    println!("cargo:rerun-if-changed=src/config_example.rs");
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let path = Path::new(&manifest).join("config.toml.example");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    if let Err(stop) = config_example::entries(&text) {
        panic!("config.toml.example {}", stop.said());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // **A new SDK relinks the package.** The linker reads SDKROOT, and
    // AppKit lays a window out by the SDK a binary was linked against, but
    // Cargo fingerprints neither: a target built under one shell's SDK
    // kept its binaries after the shell moved to another. Naming it here
    // rebuilds this package, its tests included, when it changes;
    // `tests/macos_floor.rs` reads the linked SDK back.
    println!("cargo:rerun-if-env-changed=SDKROOT");
    example();
    let package = std::env::var("CARGO_PKG_VERSION").expect("cargo sets it");
    let (id, time) = identifier();
    println!(
        "cargo:rustc-env=BAUD_VERSION={}",
        build_id::full(&package, &id)
    );
    println!(
        "cargo:rustc-env=BAUD_RELEASED={}",
        build_id::stamp(&id, time)
    );
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // **AppKit has to be named as needed, or the strip takes it too.**
        // The Objective-C classes the app uses -- NSApplication, NSWindow,
        // the glass views -- are resolved *by name* through libobjc at run
        // time, so the linker sees no symbol referenced from AppKit and
        // `-dead_strip_dylibs` drops the framework that provides them; the
        // first stripped binary launched into "class NSWindow could not be
        // found". `-needed_framework` keeps the load command whatever the
        // linker can see. AppKit loads Foundation, CoreText and CoreVideo
        // as its own dependencies, so naming it is enough; Metal, QuartzCore,
        // IOSurface and CoreGraphics are referenced by symbol and stay.
        println!("cargo:rustc-link-arg-bins=-Wl,-needed_framework,AppKit");
        println!("cargo:rustc-link-arg-bins=-Wl,-dead_strip_dylibs");
        // **The floor travels with the crate.** `.cargo/config.toml` sets
        // the deployment target for a build in the repository, and a
        // published crate carries no `.cargo/config.toml`: `cargo install
        // baud` would link for rustc's default, macOS 11. Cargo hands a
        // build script's `rustc-env` to every rustc it runs for this
        // package, the link included, and rustc reads the variable from
        // there; `crates/baud-app/tests/macos_floor.rs` holds it to the others.
        println!("cargo:rustc-env=MACOSX_DEPLOYMENT_TARGET=26.0");
    }
}
