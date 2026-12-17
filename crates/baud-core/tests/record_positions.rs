//! **A read record's positions are compared, and none indexes a
//! slot** (`ReadRecord`): no mark's or folder report's `at()` appears
//! inside an index or slicing expression in the core or the app.

use std::path::Path;

/// Each `[...]` on one line whose contents call `.at()`.
fn indexed_by_at(src: &str) -> Vec<String> {
    let mut hits = Vec::new();
    for line in src.lines() {
        let mut rest = line;
        while let Some(open) = rest.find('[') {
            let inner = &rest[open + 1..];
            let Some(close) = inner.find(']') else { break };
            if inner[..close].contains(".at()") {
                hits.push(line.trim().to_owned());
            }
            rest = &inner[close + 1..];
        }
    }
    hits
}

fn walk(dir: &Path, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).expect("a source directory") {
        let p = e.expect("an entry").path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            let src = std::fs::read_to_string(&p).expect("a source file");
            for hit in indexed_by_at(&src) {
                out.push(format!("{}: {hit}", p.display()));
            }
        }
    }
}

#[test]
fn the_probe_fires_on_a_slot_indexed_by_a_position() {
    assert_eq!(indexed_by_at("let b = slot[m.at().index()..end];").len(), 1);
    assert!(indexed_by_at("let n = m.at().index() - from.index();").is_empty());
}

#[test]
fn no_record_position_indexes_a_slot() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hits = Vec::new();
    walk(&root.join("src"), &mut hits);
    walk(&root.join("../baud-app/src"), &mut hits);
    assert!(hits.is_empty(), "{hits:#?}");
}
