//! **Every copy of the tree a script makes stays inside the build folder.**
//!
//! A shell script under the root, outside the build and tool folders, copies
//! the tree when it runs `git clone`, `git worktree add`, `git archive` into
//! a file or an extracting `tar`, a `git ls-files` listing or a `tar` of the
//! root piped to an extracting `tar`, or `cp -r`/`-a`/`-R` or `rsync` with
//! the root as a source. Each copy's destination must resolve, through the
//! script's own assignments, to a path under `<root>/target/`, the folder
//! git ignores and `cargo clean` empties. `<root>` is `$(pwd)` or `$PWD` in
//! a script that changes to the root first. A destination taken from the
//! environment, a function's argument or a command's output does not
//! resolve, and fails: the scripts refuse those destinations by not having
//! them.
//!
//! One destination outside `<root>/target/` passes: the gate's shared build
//! place, `<checkout>/target/perf-gate/src`, where `<checkout>` is the main
//! checkout, read from git as the work tree of the repository's common git
//! dir (`$(git rev-parse --path-format=absolute --git-common-dir)` with
//! `/.git` taken off its end). Every tree's gate builds there, so every
//! tree's figures are read at one path.

use std::collections::HashMap;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

/// The workspace root, two folders above this crate's manifest.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Scripts that still copy outside the build folder, each with the inbox
/// issue that moves its copy. An entry whose script no longer does fails.
const KNOWN: [(&str, &str); 1] = [("tools/scripts/check-fresh-shell.sh", "420a973fd9ac")];

/// What `<root>` resolves to while a destination is read.
const ROOT: &str = "<root>";

/// What the repository's common git dir resolves to: the main checkout's
/// `.git`.
const COMMON_GIT_DIR: &str = "<checkout>/.git";

/// The one destination outside `<root>/target/` that passes: the gate's
/// build place in the main checkout, shared by every tree.
const SHARED_GATE_PLACE: &str = "<checkout>/target/perf-gate/src";

/// One copy of the tree whose destination is not inside the build folder.
#[derive(Debug, PartialEq, Eq)]
struct Outside {
    line: NonZeroUsize,
    what: &'static str,
    why: String,
}

/// The folders the walk leaves out: git's own, and the build output and
/// tool state the repository ignores.
const SKIPPED: [&str; 4] = [".git", "target", ".devenv", ".direnv"];

/// The repository's shell scripts, relative to the root: every file under
/// it but the [`SKIPPED`] folders, named `*.sh` or starting with a shell's
/// `#!` line, in byte order. Symbolic links are not followed.
fn scripts(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(root.join(&dir)) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let rel = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() && !SKIPPED.contains(&name.as_str()) {
                dirs.push(rel);
            } else if kind.is_file()
                && (name.ends_with(".sh")
                    || fs::read(e.path()).is_ok_and(|b| {
                        let first = b.split(|&c| c == b'\n').next().unwrap_or_default();
                        first.starts_with(b"#!") && first.ends_with(b"sh")
                    }))
            {
                found.push(rel);
            }
        }
    }
    found.sort();
    found
}

/// The script's commands, one a logical line: a line ending in `\`, `|` or
/// `&&` goes on into the next, and comment lines are left out. Each comes
/// with the number of its first line.
fn logical(text: &str) -> Vec<(NonZeroUsize, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut start = NonZeroUsize::MIN;
    for (i, raw) in text.lines().enumerate() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if cur.is_empty() {
            start = NonZeroUsize::MIN.saturating_add(i);
        }
        if let Some(s) = t.strip_suffix('\\') {
            cur.push_str(s);
            cur.push(' ');
            continue;
        }
        cur.push_str(t);
        if t.ends_with('|') || t.ends_with("&&") {
            cur.push(' ');
            continue;
        }
        out.push((start, std::mem::take(&mut cur)));
    }
    if !cur.is_empty() {
        out.push((start, cur));
    }
    out
}

/// One logical line's words and operators, as bash splits them at the top
/// level: quotes and `$(...)` stay inside their word, a redirection's `&`
/// stays in its word, and an unquoted `#` that starts a word ends the line.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut paren = 0u32;
    let mut chars = line.chars().peekable();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' {
                cur.extend(chars.next());
            }
            continue;
        }
        if paren > 0 {
            cur.push(c);
            match c {
                '(' => paren += 1,
                ')' => paren -= 1,
                '"' | '\'' => quote = Some(c),
                _ => {}
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '\\' => {
                cur.push(c);
                cur.extend(chars.next());
            }
            '$' if chars.peek() == Some(&'(') => {
                cur.push(c);
                cur.extend(chars.next());
                paren = 1;
            }
            '#' if cur.is_empty() => break,
            ' ' | '\t' => flush(&mut cur, &mut out),
            '&' if cur.ends_with('>') || cur.ends_with('<') => cur.push(c),
            '|' | ';' | '&' => {
                flush(&mut cur, &mut out);
                let mut op = c.to_string();
                if chars.peek() == Some(&c) {
                    op.extend(chars.next());
                }
                out.push(op);
            }
            _ => cur.push(c),
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// A command's words without its redirections.
fn plain(seg: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for w in seg {
        if std::mem::take(&mut skip) {
            continue;
        }
        let r = w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&');
        if r.starts_with('>') || r.starts_with('<') {
            skip = r.trim_start_matches(['>', '<', '&']).is_empty();
            continue;
        }
        out.push(w.clone());
    }
    out
}

/// The program a command runs, as its base name, and the words after it:
/// assignments, `exec` and grouping before it are passed over, and so is a
/// wrapper (`env`, `nice`, `taskset` and the like) before a copying tool.
fn program(seg: &[String]) -> Option<(String, Vec<String>)> {
    const PREFIX: [&str; 11] = [
        "(", "{", "!", "exec", "then", "do", "else", "if", "while", "until", "command",
    ];
    const WRAPPER: [&str; 7] = [
        "env", "nice", "ionice", "taskset", "flock", "timeout", "stdbuf",
    ];
    let w = plain(seg);
    let is_assign = |s: &str| {
        s.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_owned();
    let i = w
        .iter()
        .position(|s| !is_assign(s) && !PREFIX.contains(&s.as_str()))?;
    let mut name = base(&w[i]);
    let mut at = i;
    if WRAPPER.contains(&name.as_str()) {
        at = (i + 1..w.len())
            .find(|&j| ["git", "tar", "cp", "rsync"].contains(&base(&w[j]).as_str()))?;
        name = base(&w[at]);
    }
    Some((name, w[at + 1..].to_vec()))
}

/// The script's assignments, each variable's values as written.
fn assignments(lines: &[(NonZeroUsize, String)]) -> HashMap<String, Vec<String>> {
    let mut vars: HashMap<String, Vec<String>> = HashMap::new();
    for (_, line) in lines {
        for cmd in words(line).split(|w| [";", "&&", "||", "&", "|"].contains(&w.as_str())) {
            let mut it = cmd.iter().peekable();
            while let Some(w) = it.peek() {
                if ["local", "export", "readonly", "declare"].contains(&w.as_str())
                    || (w.starts_with('-') && w.len() > 1)
                {
                    it.next();
                    continue;
                }
                let Some((k, v)) = w.split_once('=') else {
                    break;
                };
                if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    break;
                }
                vars.entry(k.to_owned()).or_default().push(v.to_owned());
                it.next();
            }
        }
    }
    vars
}

/// How a script's words resolve: its assignments, and what its working
/// directory is, `<root>` when it changes to the root first, or why it
/// can't be known.
struct Script {
    vars: HashMap<String, Vec<String>>,
    here: Result<String, String>,
}

impl Script {
    /// What `word` can expand to, or why it can't be known.
    fn resolve(&self, word: &str, depth: u32) -> Result<Vec<String>, String> {
        if depth > 8 {
            return Err(format!("{word} is assigned too deep to follow"));
        }
        let s: String = unquote(word);
        let mut alts = vec![String::new()];
        let mut rest = s.as_str();
        while !rest.is_empty() {
            let part: Vec<String>;
            if let Some(after) = rest.strip_prefix("$(") {
                let (inner, after) =
                    closing(after).ok_or_else(|| format!("{word} has an open $("))?;
                part = self.command(inner.trim(), depth)?;
                rest = after;
            } else if let Some(after) = rest.strip_prefix("${") {
                let end = after
                    .find('}')
                    .ok_or_else(|| format!("{word} has an open ${{"))?;
                let inner = &after[..end];
                let name: String = inner
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                let values = self.var(&name, depth)?;
                // `${name%<suffix>}` with a literal suffix: each value with
                // that suffix taken off its end, when it ends with it.
                part = match inner[name.len()..].strip_prefix('%') {
                    Some(suffix)
                        if !suffix.is_empty() && !suffix.contains(['%', '$', '*', '?', '[']) =>
                    {
                        values
                            .into_iter()
                            .map(|v| v.strip_suffix(suffix).map(str::to_owned).unwrap_or(v))
                            .collect()
                    }
                    _ => values,
                };
                rest = &after[end + 1..];
            } else if let Some(after) = rest.strip_prefix('$') {
                let n = after
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after.len())
                    .max(1)
                    .min(after.len());
                part = self.var(&after[..n], depth)?;
                rest = &after[n..];
            } else {
                let n = rest.find('$').unwrap_or(rest.len());
                part = vec![rest[..n].to_owned()];
                rest = &rest[n..];
            }
            alts = alts
                .iter()
                .flat_map(|a| part.iter().map(move |p| format!("{a}{p}")))
                .take(32)
                .collect();
        }
        Ok(alts)
    }

    fn var(&self, name: &str, depth: u32) -> Result<Vec<String>, String> {
        if name == "PWD" {
            return self.here();
        }
        if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) || "@*#".contains(name) {
            return Err(format!("${name} is a function's or the script's argument"));
        }
        let Some(values) = self.vars.get(name) else {
            return Err(format!("${name} comes from the environment"));
        };
        let mut all = Vec::new();
        for v in values {
            all.extend(self.resolve(v, depth + 1)?);
        }
        Ok(all)
    }

    fn command(&self, inner: &str, depth: u32) -> Result<Vec<String>, String> {
        let w = words(inner);
        match w.first().map(String::as_str) {
            Some("pwd") => self.here(),
            Some("mktemp") => {
                let t: Vec<&String> = w[1..].iter().filter(|a| !a.starts_with('-')).collect();
                if w.iter()
                    .any(|a| a == "-t" || a.starts_with("-p") || a.starts_with("--tmpdir"))
                {
                    return Err(format!("$({inner}) is placed by TMPDIR"));
                }
                match t.as_slice() {
                    [template] => self.resolve(template, depth + 1),
                    _ => Err(format!("$({inner}) is placed by TMPDIR")),
                }
            }
            // `git [-C <dir>] rev-parse --path-format=absolute
            // --git-common-dir`, exactly: the common git dir of whichever
            // repository holds <dir>, which is its main checkout's `.git`.
            Some("git") => {
                let tail = match w.get(1).map(String::as_str) {
                    Some("-C") => w.get(3..),
                    _ => w.get(1..),
                };
                match tail {
                    Some([sub, format, dir])
                        if sub == "rev-parse"
                            && format == "--path-format=absolute"
                            && dir == "--git-common-dir" =>
                    {
                        Ok(vec![COMMON_GIT_DIR.to_owned()])
                    }
                    _ => Err(format!("$({inner}) is a command's output")),
                }
            }
            _ => Err(format!("$({inner}) is a command's output")),
        }
    }

    fn here(&self) -> Result<Vec<String>, String> {
        self.here.clone().map(|h| vec![h])
    }
}

/// `word` with its quotes taken out, those inside `$(...)` kept.
fn unquote(word: &str) -> String {
    let mut out = String::new();
    let mut paren = 0u32;
    let mut prev = ' ';
    for c in word.chars() {
        match c {
            '(' if prev == '$' || paren > 0 => paren += 1,
            ')' if paren > 0 => paren -= 1,
            '"' | '\'' if paren == 0 => {
                prev = c;
                continue;
            }
            _ => {}
        }
        out.push(c);
        prev = c;
    }
    out
}

/// `s`, which follows a `$(`, split at the `)` that closes it: what the
/// parentheses hold, and what comes after the `)`.
fn closing(s: &str) -> Option<(&str, &str)> {
    let mut depth = 1u32;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[..i], &s[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// The options that take the next word as their value.
fn positional<'a>(args: &'a [String], valued: &[&str]) -> Vec<&'a String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if valued.contains(&a.as_str()) {
            it.next();
        } else if !a.starts_with('-') {
            out.push(a);
        }
    }
    out
}

/// A `tar`'s mode, `c` or `x` when it creates or extracts, and its `-C`.
fn tar(args: &[String]) -> (Option<char>, Option<String>) {
    let mut mode = None;
    let mut dir = None;
    let mut it = args.iter().enumerate();
    while let Some((i, a)) = it.next() {
        let letters = if let Some(l) = a.strip_prefix('-').filter(|l| !l.starts_with('-')) {
            Some(l)
        } else if i == 0 && !a.starts_with('-') {
            Some(a.as_str())
        } else {
            None
        };
        if a == "-C" || a == "--directory" {
            dir = it.next().map(|(_, d)| d.clone());
        } else if let Some(d) = a.strip_prefix("--directory=") {
            dir = Some(d.to_owned());
        } else if a == "--create" {
            mode = Some('c');
        } else if a == "--extract" || a == "--get" {
            mode = Some('x');
        } else if let Some(l) = letters {
            if l.contains('x') {
                mode = Some('x');
            } else if l.contains('c') {
                mode = Some('c');
            }
        }
    }
    (mode, dir)
}

/// Every copy of the tree in `text` whose destination doesn't resolve to a
/// path under the build folder.
fn outside(rel: &str, text: &str) -> Vec<Outside> {
    let lines = logical(text);
    let ups = match Path::new(rel).parent().map(|p| p.components().count()) {
        Some(0) | None => String::new(),
        Some(n) => format!("/{}", vec![".."; n].join("/")),
    };
    let script = Script {
        vars: assignments(&lines),
        here: if text.contains(&format!("cd \"$(dirname \"$0\"){ups}\"")) {
            Ok(ROOT.to_owned())
        } else {
            Err("the working directory, in a script that doesn't change to the root".to_owned())
        },
    };
    let is_root = |w: &str| {
        script.resolve(w, 0).is_ok_and(|a| {
            a.iter()
                .all(|p| [ROOT, "<root>/", "<root>/."].contains(&p.as_str()))
        })
    };
    let check = |line: NonZeroUsize,
                 what: &'static str,
                 dest: Option<&String>,
                 out: &mut Vec<Outside>| {
        let why = match dest {
            None => Some("no destination: the working directory".to_owned()),
            Some(d) => match script.resolve(d, 0) {
                Err(why) => Some(format!("{d}: {why}")),
                Ok(alts) => alts
                    .iter()
                    .find(|p| {
                        p.as_str() != SHARED_GATE_PLACE
                            && !p
                                .strip_prefix("<root>/target/")
                                .is_some_and(|r| !r.is_empty() && !r.split('/').any(|s| s == ".."))
                    })
                    .map(|p| {
                        format!("{d} is {p}, outside <root>/target/ and not {SHARED_GATE_PLACE}")
                    }),
            },
        };
        if let Some(why) = why {
            out.push(Outside { line, what, why });
        }
    };
    let mut out = Vec::new();
    for (line, text) in &lines {
        let w = words(text);
        for cmd in w.split(|w| [";", "&&", "||", "&"].contains(&w.as_str())) {
            let segs: Vec<Option<(String, Vec<String>)>> =
                cmd.split(|w| w == "|").map(program).collect();
            // The extracting `tar` a stream from segment `i` reaches.
            let into = |i: usize| {
                segs[i + 1..].iter().flatten().find_map(|(p, a)| {
                    let (mode, dir) = tar(a);
                    (p == "tar" && mode == Some('x')).then_some(dir)
                })
            };
            for (i, seg) in segs.iter().enumerate() {
                let Some((prog, args)) = seg else { continue };
                match prog.as_str() {
                    "git" => {
                        let rest = positional(args, &["-C", "-c"]);
                        let sub = rest.first().map(|s| s.as_str());
                        let at = args.iter().position(|a| Some(a.as_str()) == sub);
                        let tail = at.map(|n| &args[n + 1..]).unwrap_or_default();
                        match sub {
                            Some("clone") => {
                                let p = positional(
                                    tail,
                                    &[
                                        "-b",
                                        "--branch",
                                        "-o",
                                        "--origin",
                                        "-c",
                                        "--config",
                                        "--depth",
                                        "--reference",
                                        "--template",
                                        "-u",
                                        "-j",
                                        "--jobs",
                                    ],
                                );
                                check(*line, "git clone", p.get(1).copied(), &mut out);
                            }
                            Some("worktree") if tail.first().is_some_and(|a| a == "add") => {
                                let p = positional(&tail[1..], &["-b", "-B", "--reason"]);
                                check(*line, "git worktree add", p.first().copied(), &mut out);
                            }
                            Some("archive") => {
                                let file = tail.iter().enumerate().find_map(|(k, a)| {
                                    if a == "-o" || a == "--output" {
                                        tail.get(k + 1).cloned()
                                    } else {
                                        a.strip_prefix("--output=").map(str::to_owned)
                                    }
                                });
                                if let Some(f) = file {
                                    check(*line, "git archive", Some(&f), &mut out);
                                } else if let Some(dir) = into(i) {
                                    check(*line, "git archive into tar", dir.as_ref(), &mut out);
                                }
                            }
                            Some("ls-files") => {
                                if let Some(dir) = into(i) {
                                    check(
                                        *line,
                                        "the tree's files into tar",
                                        dir.as_ref(),
                                        &mut out,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    "tar" => {
                        let (mode, dir) = tar(args);
                        let from_root = mode == Some('c') && dir.as_deref().is_some_and(is_root);
                        let fed = segs[..i].iter().flatten().any(|(p, a)| {
                            p == "git" && a.iter().any(|x| x == "ls-files" || x == "archive")
                        });
                        if from_root && !fed {
                            if let Some(dir) = into(i) {
                                check(*line, "a tar of the root into tar", dir.as_ref(), &mut out);
                            }
                        }
                    }
                    "cp" | "rsync" => {
                        let deep = prog == "rsync"
                            || args.iter().any(|a| {
                                a == "--recursive"
                                    || a == "--archive"
                                    || a.strip_prefix('-').is_some_and(|l| {
                                        !l.starts_with('-') && l.contains(['r', 'R', 'a'])
                                    })
                            });
                        let p = positional(args, &["-t", "--target-directory", "-e", "--exclude"]);
                        if deep
                            && p.len() >= 2
                            && p[..p.len() - 1].iter().any(|s| is_root(s.as_str()))
                        {
                            let what = if prog == "cp" {
                                "cp of the root"
                            } else {
                                "rsync of the root"
                            };
                            check(*line, what, p.last().copied(), &mut out);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// **No script copies the tree outside the build folder**, but the known
/// ones, each still doing it until its own change moves the copy.
#[test]
fn every_copy_of_the_tree_stays_inside_the_build_folder() {
    let root = root();
    let mut named = Vec::new();
    let mut known_seen = Vec::new();
    for rel in scripts(&root) {
        let text = std::fs::read_to_string(root.join(&rel)).unwrap_or_default();
        let found = outside(&rel, &text);
        if KNOWN.iter().any(|(k, _)| *k == rel) {
            if !found.is_empty() {
                known_seen.push(rel.clone());
            }
            continue;
        }
        for o in found {
            named.push(format!("{rel}:{}: {}: {}", o.line, o.what, o.why));
        }
    }
    assert!(
        named.is_empty(),
        "copies of the tree outside <root>/target/:\n{}",
        named.join("\n")
    );
    for (k, issue) in KNOWN {
        assert!(
            known_seen.iter().any(|s| s == k),
            "{k} no longer copies outside <root>/target/: take it off KNOWN (inbox {issue})"
        );
    }
}

/// **The guard names each kind of copy outside, and passes one inside**: a
/// planted script's copies are named by line, and its commands that copy
/// nothing, or copy into the build folder, are not.
#[test]
fn a_planted_copy_outside_is_named_and_one_inside_passes() {
    let planted = r#"#!/usr/bin/env bash
cd "$(dirname "$0")/../.." || exit 1
root=$(pwd -P)
scratch=$(mktemp -d "$root/target/x.XXXXXX")
src=$scratch/tree
git -C "$root" ls-files -z |
  tar --null -C "$root" -T - -cf - | tar -C "$src" -xf -
git archive HEAD | tar -x -C "$root/target/a"
git clone -q --no-local "$root" "$scratch/clone"
cp -a "$root/" "$root/target/b"
git ls-files -z | grep -cz x
git archive HEAD | sha256sum
cp -R "$root/docs" "$HOME/docs"
podman run --rm img 2>"$scratch/log" | tar -C "$HOME/out" -x
# git clone "$root" /tmp/commented
copy() {
  git -C "$root" ls-files -z --cached |
    tar --null -C "$root" -T - -cf - | tar -C "$1" -xf -
}
tree=${GATE_TREE:-$HOME/.cache/gate}
git ls-files -z | tar --null -T - -cf - | tar -C "$tree/src" -xf -
work=$(mktemp -d "${TMPDIR:-/tmp}/w.XXXXXX")
git clone -q --no-local "$root" "$work/clone"
git archive "$rev" | tar -x -C "$work/archive"
git worktree add ../wt
git archive -o /tmp/x.tar HEAD
rsync -a "$root/" /tmp/copy
cp -R "$root" "$root/target/../copy"
tar -C "$root" -cf - . | tar -C /tmp/t -x
common=$(git -C "$root" rev-parse --path-format=absolute --git-common-dir)
checkout=${common%/.git}
git ls-files -z | tar --null -T - -cf - | tar -C "$checkout/target/perf-gate/src" -xf -
git ls-files -z | tar --null -T - -cf - | tar -C "$checkout/target/other" -xf -
git ls-files -z | tar --null -T - -cf - | tar -C "$checkout/target/perf-gate/src/x" -xf -
git ls-files -z | tar --null -T - -cf - | tar -C "$common/target/perf-gate/src" -xf -
"#;
    let got: Vec<(usize, &str)> = outside("tools/scripts/planted.sh", planted)
        .iter()
        .map(|o| (o.line.get(), o.what))
        .collect();
    assert_eq!(
        got,
        [
            (17, "the tree's files into tar"),
            (21, "the tree's files into tar"),
            (23, "git clone"),
            (24, "git archive into tar"),
            (25, "git worktree add"),
            (26, "git archive"),
            (27, "rsync of the root"),
            (28, "cp of the root"),
            (29, "a tar of the root into tar"),
            (33, "the tree's files into tar"),
            (34, "the tree's files into tar"),
            (35, "the tree's files into tar"),
        ]
    );
    let why: Vec<String> = outside("tools/scripts/planted.sh", planted)
        .into_iter()
        .map(|o| o.why)
        .collect();
    assert!(why[0].contains("argument"), "{why:?}");
    assert!(
        why[1].contains("$GATE_TREE comes from the environment"),
        "{why:?}"
    );
    assert!(
        why[2].contains("$TMPDIR comes from the environment"),
        "{why:?}"
    );
    assert!(
        why[9].contains("is <checkout>/target/other, outside <root>/target/ and not <checkout>/target/perf-gate/src"),
        "{why:?}"
    );
    let moved = planted.replace("/../..\" || exit 1", "\" || exit 1");
    assert!(
        outside("tools/scripts/planted.sh", &moved)
            .iter()
            .any(|o| o.line.get() == 6 && o.why.contains("doesn't change to the root")),
        "a script that doesn't start at the root has no <root>"
    );
}
