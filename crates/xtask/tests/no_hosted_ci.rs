//! Checks and releases run on the project's own machines: the repository
//! carries no hosted workflow and no release-bot configuration. The
//! issue and pull-request templates and the funding file are not
//! workflows and stay.

use std::fs;
use std::path::{Path, PathBuf};

/// The workspace root, two folders above this crate's manifest.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The files a release bot reads, by name at the root.
const RELEASE_BOT: [&str; 6] = [
    "release-plz.toml",
    ".release-plz.toml",
    "release-please-config.json",
    ".release-please-manifest.json",
    ".release-please-config.json",
    "release-please-config.toml",
];

/// The paths in `root` that name a hosted workflow or a release bot's
/// configuration, sorted.
fn offenders(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let workflows = root.join(".github/workflows");
    if let Ok(entries) = fs::read_dir(&workflows) {
        for e in entries.flatten() {
            found.push(format!(
                ".github/workflows/{}",
                e.file_name().to_string_lossy()
            ));
        }
    }
    for name in RELEASE_BOT {
        if root.join(name).exists() {
            found.push(name.to_owned());
        }
    }
    found.sort();
    found
}

#[test]
fn the_repository_carries_no_hosted_workflow_or_release_bot() {
    let found = offenders(&root());
    assert!(
        found.is_empty(),
        "checks and releases run on the project's own machines; remove: {found:?}"
    );
}

/// The check fires: a workflow file and a release bot's configuration
/// planted in a scratch tree are both named.
#[test]
fn a_planted_workflow_and_release_bot_are_named() {
    let d = std::env::temp_dir().join(format!("xtask-no-hosted-ci-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join(".github/workflows")).expect("scratch");
    fs::create_dir_all(d.join(".github/ISSUE_TEMPLATE")).expect("scratch");
    fs::write(d.join(".github/workflows/ci.yml"), "on: push\n").expect("workflow");
    fs::write(d.join(".github/ISSUE_TEMPLATE/bug.yml"), "name: bug\n").expect("template");
    fs::write(d.join("release-please-config.json"), "{}\n").expect("config");
    let found = offenders(&d);
    let _ = fs::remove_dir_all(&d);
    assert_eq!(
        found,
        [".github/workflows/ci.yml", "release-please-config.json"]
    );
}
