//! **Every list that names crates by hand agrees with the workspace**, so a
//! new crate missing from one fails here, in seconds.
//!
//! `feature_arms::CRATES` is checked against the manifests by
//! `the_repository_passes_every_check_that_builds_nothing`; these check the
//! other two: `check-features.sh`'s copy of it, and `UNPUBLISHED`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use toml::Table;
use xtask::feature_arms::{CRATES, Floor};
use xtask::publish::{Member, UNPUBLISHED, closure};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn manifest(path: &Path) -> Table {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .parse()
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The script's `CRATES=` line names the crates `feature_arms::CRATES`
/// names, in its order, each with the same floor.
#[test]
fn the_feature_script_lists_what_feature_arms_lists() {
    let script = fs::read_to_string(root().join("tools/scripts/check-features.sh"))
        .expect("check-features.sh");
    let line = script
        .lines()
        .find_map(|l| l.strip_prefix("CRATES=\""))
        .and_then(|l| l.strip_suffix('"'))
        .expect("a CRATES=\"...\" line");
    let listed: Vec<String> = CRATES
        .iter()
        .map(|(name, Floor(min))| format!("{name}:{min}"))
        .collect();
    assert_eq!(line, listed.join(" "));
}

/// The members `baud` does not reach are the members `UNPUBLISHED` names.
#[test]
fn the_members_baud_does_not_reach_are_the_unpublished_list() {
    let root = root();
    let ws = manifest(&root.join("Cargo.toml"));
    let dirs = ws["workspace"]["members"].as_array().expect("members");
    let mut members: BTreeMap<String, Member> = BTreeMap::new();
    for d in dirs {
        let dir = d.as_str().expect("a member path").to_string();
        let m = manifest(&root.join(&dir).join("Cargo.toml"));
        let name = m["package"]["name"].as_str().expect("a name").to_string();
        members.insert(name, Member { dir, manifest: m });
    }
    let reached = closure("baud", &members);
    let unreached: BTreeSet<&str> = members
        .keys()
        .map(String::as_str)
        .filter(|n| !reached.contains(*n))
        .collect();
    let named: BTreeSet<&str> = UNPUBLISHED.into_iter().collect();
    assert_eq!(unreached, named);
}
