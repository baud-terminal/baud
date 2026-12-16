//! `cargo xtask package-linux`: the tree the package installs is the one
//! `flake.nix` installs. The flake's `postInstall`, the part a Linux build
//! runs, is run into a folder of its own, and the package's tree is
//! assembled around a stand-in binary beside it; the two must hold the same
//! files, byte for byte, `bin/baud` aside, which the flake's build installs
//! before `postInstall` runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use xtask::package_linux;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A folder under the tests' scratch directory, emptied first.
fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("package-linux-{name}"));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("a scratch folder");
    d
}

/// **The body of one indented string** (`''…''`) starting at `text`'s
/// first byte, and what follows its close. `''$` is a literal `$`, and an
/// antiquotation, `${` with no `''` before it, is refused: its value is
/// the flake's to evaluate, not this test's.
fn indented(text: &str) -> (String, &str) {
    let body = text
        .strip_prefix("''")
        .expect("an indented string opens with ''");
    let mut out = String::new();
    let mut rest = body;
    loop {
        let at = rest.find("''").expect("the indented string closes");
        let (before, after) = rest.split_at(at);
        assert!(
            !before.contains("${"),
            "postInstall interpolates a value only nix can give: {before}"
        );
        out.push_str(before);
        match after[2..].chars().next() {
            Some('$') => {
                out.push('$');
                rest = &after[3..];
            }
            Some('\'') => {
                out.push_str("''");
                rest = &after[3..];
            }
            _ => return (out, &after[2..]),
        }
    }
}

/// **What `postInstall` runs on Linux**: each of its strings, a string
/// under `lib.optionalString …isDarwin` left out and one under `…isLinux`
/// kept. Any other joint between them is refused, so a change of the
/// attribute's shape fails here rather than reading less of it.
fn post_install_on_linux(flake: &str) -> String {
    let open = "postInstall = ";
    let mut rest = &flake[flake.find(open).expect("flake.nix sets postInstall") + open.len()..];
    let mut script = String::new();
    let mut keep = true;
    loop {
        let (body, after) = indented(rest);
        if keep {
            script.push_str(&body);
            script.push('\n');
        }
        let joint = after.trim_start();
        if joint.starts_with(';') {
            return script;
        }
        let next = joint.find("''").expect("another string follows the joint");
        let words = joint[..next]
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default())
            .flat_map(str::split_whitespace)
            .collect::<Vec<_>>()
            .join(" ");
        keep = match words.as_str() {
            "+" => true,
            "+ lib.optionalString pkgs.stdenv.hostPlatform.isLinux" => true,
            "+ lib.optionalString pkgs.stdenv.hostPlatform.isDarwin" => false,
            other => panic!(
                "postInstall joins its strings with {other:?}, which this test does not read"
            ),
        };
        rest = &joint[next..];
    }
}

/// Every file under `dir`, by its path below `dir`, with its bytes.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in fs::read_dir(dir).expect("a readable folder").flatten() {
            let p = e.path();
            if e.file_type().expect("a file type").is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).expect("below the base");
                out.insert(
                    rel.to_string_lossy().into_owned(),
                    fs::read(&p).expect("a readable file"),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// **The package installs what the flake installs.** The flake's Linux
/// `postInstall` runs with `$out` a scratch folder, from the repository's
/// root as nix runs it, and `desktop-file-validate`, which only checks,
/// standing in as a no-op. The control: the run installed the desktop
/// entry and a font licence, so a script read short cannot pass by
/// installing nothing. Perturbation: drop an entry from
/// `package_linux::INSTALLED`, or install one more file in the flake, and
/// this names it.
#[test]
fn the_package_installs_what_the_flake_installs() {
    let root = root();
    let flake = fs::read_to_string(root.join("flake.nix")).expect("flake.nix");
    let script = post_install_on_linux(&flake);
    let out = scratch("flake").join("out");
    let ran = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\ndesktop-file-validate() {{ :; }}\n{script}"
        ))
        .env("out", &out)
        .current_dir(&root)
        .output()
        .expect("bash runs");
    assert!(
        ran.status.success(),
        "the flake's postInstall failed: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let flake_files = files(&out);
    for control in [
        "share/applications/org.baud.terminal.desktop",
        "share/doc/baud/fonts/built/OFL.txt",
    ] {
        assert!(
            flake_files.contains_key(control),
            "the control: the flake's run installed {control}: {:?}",
            flake_files.keys()
        );
    }

    let packaged = scratch("tree");
    let stand_in = packaged.join("stand-in");
    fs::write(&stand_in, "#!/bin/sh\n").expect("the stand-in binary");
    let tree = packaged.join("tree");
    package_linux::assemble(&root, &stand_in, &tree).expect("the tree assembles");
    let mut package_files = files(&tree);
    assert!(
        package_files.remove("bin/baud").is_some(),
        "the package carries bin/baud"
    );

    let only_flake: Vec<_> = flake_files
        .keys()
        .filter(|k| !package_files.contains_key(*k))
        .collect();
    let only_package: Vec<_> = package_files
        .keys()
        .filter(|k| !flake_files.contains_key(*k))
        .collect();
    assert!(
        only_flake.is_empty() && only_package.is_empty(),
        "installed by the flake alone: {only_flake:?}; by the package alone: {only_package:?}"
    );
    let differ: Vec<_> = flake_files
        .iter()
        .filter(|(k, v)| package_files.get(*k) != Some(*v))
        .map(|(k, _)| k)
        .collect();
    assert!(differ.is_empty(), "the same path, other bytes: {differ:?}");
}

/// Each field's verdict for the readelf text in `fixture`, in order.
fn judged(fixture: &str) -> Vec<(package_linux::Field, package_linux::Judged)> {
    package_linux::judge(&package_linux::Elf::read(fixture))
        .into_iter()
        .map(|v| (v.field, v.judged))
        .collect()
}

const ZIG_LINKED: &str = include_str!("fixtures/package-linux/zig-linked.txt");
const FLAKE_LINKED: &str = include_str!("fixtures/package-linux/flake-linked.txt");
const FOREIGN_LIBRARY: &str = include_str!("fixtures/package-linux/foreign-library.txt");

/// **The package's binary passes every field**: readelf's lines for a
/// zig-linked build at the floor, the standard interpreter, no run path,
/// glibc's own libraries and GLIBC_2.28 at most.
#[test]
fn a_binary_linked_at_the_floor_passes_every_field() {
    use package_linux::{Field, Judged};
    assert_eq!(
        judged(ZIG_LINKED),
        Field::ALL.map(|f| (f, Judged::Ok)).to_vec()
    );
}

/// **The flake's binary fails the interpreter, the run path and the glibc
/// version**, each its own: it runs through the store's interpreter, with
/// the store's libraries on its run path, and needs GLIBC_2.39. Its
/// libraries are glibc's own and libgcc_s, so that field passes.
#[test]
fn the_flake_binary_fails_the_interpreter_the_run_path_and_the_version() {
    use package_linux::{Field, Judged};
    assert_eq!(
        judged(FLAKE_LINKED),
        vec![
            (Field::Machine, Judged::Ok),
            (Field::Interpreter, Judged::Failed),
            (Field::RunPath, Judged::Failed),
            (Field::Needed, Judged::Ok),
            (Field::Glibc, Judged::Failed),
        ]
    );
}

/// **A library that is not glibc's fails the libraries' field, by name.**
/// The sample needs libpcre2 and zlib-ng beside glibc's.
#[test]
fn a_library_not_glibcs_fails_needed_and_is_named() {
    use package_linux::{Field, Judged};
    let verdicts = package_linux::judge(&package_linux::Elf::read(FOREIGN_LIBRARY));
    let needed = verdicts
        .iter()
        .find(|v| v.field == Field::Needed)
        .expect("a libraries' verdict");
    assert_eq!(needed.judged, Judged::Failed, "{needed}");
    for name in ["libpcre2-8.so.0", "libz-ng.so.2"] {
        assert!(needed.read.contains(name), "{needed}");
    }
    assert!(!needed.read.contains("libc.so.6"), "{needed}");
}

/// **glibc's versions compare part by part, as numbers**: 2.2.5 and 2.3.4
/// are older than 2.28, 2.28 is the floor, and 2.29 and 2.39 are newer; a
/// name that is not a version is none.
#[test]
fn glibc_versions_compare_part_by_part() {
    use package_linux::{FLOOR, Glibc};
    let v = |name| Glibc::parse(name).expect("a version");
    for older in ["GLIBC_2.2.5", "GLIBC_2.3.4", "GLIBC_2.17", "GLIBC_2.27"] {
        assert!(v(older) < FLOOR, "{older}");
    }
    assert!(v("GLIBC_2.28") == FLOOR);
    for newer in ["GLIBC_2.29", "GLIBC_2.39", "GLIBC_3.0"] {
        assert!(v(newer) > FLOOR, "{newer}");
    }
    for not_one in ["GLIBC_PRIVATE", "GLIBC_2..3", "GCC_3.0", "GLIBC_"] {
        assert!(Glibc::parse(not_one).is_none(), "{not_one}");
    }
}
