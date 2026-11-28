//! Every git spawn goes through its crate's handle, and every test that
//! reads the project's repository is on [`PROJECT_READERS`].

use std::fs;
use std::path::{Path, PathBuf};

/// A git spawn, spelled so this file holds none.
const SPAWN: &str = concat!("Command::new(", "\"git\")");

/// The files that may spawn git: xtask's `Repo`, the handles of baud-app,
/// baud-core and baud-domain, build.rs's read-only helper, and the object
/// scan, which names a bare repository by an explicit `--git-dir`.
const HANDLES: [&str; 7] = [
    "crates/baud-app/build.rs",
    "crates/baud-app/tests/support/git.rs",
    "crates/baud-core/tests/support/git.rs",
    "crates/baud-domain/tests/support/git.rs",
    "crates/xtask/src/forbidden/git.rs",
    "crates/xtask/src/repo.rs",
    "crates/xtask/tests/forbidden_git.rs",
];

/// What reads the project's repository: its read-only handles, and xtask
/// run in the repository's root.
const PROJECT_MARKS: [&str; 3] = [
    concat!("Git::", "project("),
    concat!("Repo::", "from_env("),
    concat!(".current_dir(", "repository())"),
];

/// The tests that read the project's repository: they run in their own
/// step, with `BAUD_GIT_DIR` and `BAUD_GIT_INDEX_FILE` naming it in an
/// export.
const PROJECT_READERS: [&str; 11] = [
    "crates/baud-app/examples/demo/readme_gif.rs",
    "crates/baud-app/examples/demo/run.rs",
    "crates/baud-app/tests/install.rs",
    "crates/baud-core/tests/coverage.rs",
    "crates/baud-core/tests/docs.rs",
    "crates/baud-domain/tests/rendition_readers.rs",
    "crates/xtask/tests/citations.rs",
    "crates/xtask/tests/code_map.rs",
    "crates/xtask/tests/features_since.rs",
    "crates/xtask/tests/no_python.rs",
    "crates/xtask/tests/third_party.rs",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the root")
}

/// Each `.rs` file under `crates/` and `tools/`, build output left out, by
/// its path from the root, sorted.
fn sources(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = vec![root.join("crates"), root.join("tools")];
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(&dir).expect("a folder") {
            let p = e.expect("an entry").path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if name != "target" && !name.starts_with('.') {
                    dirs.push(p);
                }
            } else if name.ends_with(".rs") {
                let rel = p.strip_prefix(root).expect("under the root");
                found.push(rel.to_str().expect("UTF-8 paths").to_owned());
            }
        }
    }
    found.sort();
    found
}

/// The files of `files` whose text holds any of `marks`.
fn holding(root: &Path, files: &[String], marks: &[&str]) -> Vec<String> {
    files
        .iter()
        .filter(|f| {
            let text = fs::read_to_string(root.join(f)).unwrap_or_default();
            marks.iter().any(|m| text.contains(m))
        })
        .cloned()
        .collect()
}

/// **No git spawn outside the handles**; the control: each handle holds
/// one, so the search finds what it looks for.
#[test]
fn git_runs_only_through_the_handles() {
    let root = root();
    let all = sources(&root);
    let spawns = holding(&root, &all, &[SPAWN]);
    let stray: Vec<&String> = spawns
        .iter()
        .filter(|f| !HANDLES.contains(&f.as_str()))
        .collect();
    assert!(
        stray.is_empty(),
        "git spawned outside the handles: {stray:#?}"
    );
    let handles: Vec<String> = HANDLES.iter().map(|h| (*h).to_owned()).collect();
    assert_eq!(
        holding(&root, &handles, &[SPAWN]),
        handles,
        "the control: each handle spawns git"
    );
}

/// **The project readers are exactly [`PROJECT_READERS`]**: every test or
/// example that reads the project's repository is listed, and every listed
/// file reads it. xtask's own sources and the handles are not tests.
#[test]
fn the_project_readers_are_listed() {
    let root = root();
    let tests: Vec<String> = sources(&root)
        .into_iter()
        .filter(|f| !f.starts_with("crates/xtask/src/") && !HANDLES.contains(&f.as_str()))
        .collect();
    assert_eq!(
        holding(&root, &tests, &PROJECT_MARKS),
        PROJECT_READERS,
        "the files that read the project's repository"
    );
}

/// The control for both searches: a planted spawn and a planted mark are
/// found, and a file without them is not.
#[test]
fn the_searches_find_what_is_planted() {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("git-handles");
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("scratch");
    fs::write(d.join("a.rs"), format!("let c = {SPAWN};\n")).expect("a.rs");
    fs::write(d.join("b.rs"), format!("{}&root);\n", PROJECT_MARKS[0])).expect("b.rs");
    fs::write(d.join("c.rs"), "let c = Command::new(\"cargo\");\n").expect("c.rs");
    let files: Vec<String> = ["a.rs", "b.rs", "c.rs"].map(str::to_owned).to_vec();
    assert_eq!(holding(&d, &files, &[SPAWN]), ["a.rs"]);
    assert_eq!(holding(&d, &files, &PROJECT_MARKS), ["b.rs"]);
}
