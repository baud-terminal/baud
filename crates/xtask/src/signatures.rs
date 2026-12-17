//! **Every commit a change adds carries a good signature.** `cargo xtask
//! signatures <base> <tip>` reads each commit `<tip>` holds and `<base>`
//! does not, a merge as well, and fails on any whose signature git does not
//! read as good and valid: `%G?`'s `G`
//! ([[source: git-2-56-1-pretty-formats]] lines 307-315).
//! With no range it reads [`BASE`]`..HEAD`: in an issue's tree, what its
//! branch adds; in the merge queue's tree, what the candidate adds, the
//! queue's own merge commit with it. `--pushed <to> <remote>` reads what a
//! push carries ([`Range::pushed`]), which the pre-push hook reads before
//! its scoped gates and its full ones alike (`tools/scripts/pre-push.sh`).
//!
//! [`SIGNED_FROM`] and every commit it holds are never read: development
//! holds unsigned commits up to it, and a range from an older commit, as a
//! push to a remote that is behind gives, would read them.
//!
//! gpg itself reads each signature (`gpg.openpgp.program`, the dev shell's
//! `gpg`), not the program git's configuration signs with, so a verdict
//! never depends on what signing needs, such as a card that must answer.
//! It reads the keyring of the user it runs as. A gpg that does not run
//! leaves git reading `N`, as for a commit with no signature
//! (`a_signature_gpg_could_not_read_is_unread`), so a commit read as `N` is
//! told apart by its object's headers: a signature is a `gpgsig` header
//! ([[source: git-2-56-1-gitformat-signature]] "Commit signatures") or a
//! `gpgsig-sha256` one, beside it or alone
//! ([[source: git-2-56-1-hash-function-transition]] "Signed Commits").

use std::io::Write;
use std::process::Stdio;

use crate::repo::{Commits, HEAD, Repo};
use crate::third_party::Outcome;

/// The newest unsigned commit development holds. It and every commit it
/// holds are not read.
pub const SIGNED_FROM: &str = "0da97e7c98a255205008a58a743208222469f040";

/// The base a run with no range reads from: the branch every change lands on.
pub const BASE: &str = "development";

/// The gpg a run reads signatures with, found on the dev shell's `PATH`.
pub const GPG: &str = "gpg";

/// What git reads of a signature a commit carries, by `%G?`'s letter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signature {
    /// `G`: good, by a key the keyring holds valid.
    Good,
    /// `U`: good, by a key whose validity the keyring does not know.
    UnknownValidity,
    /// `X`: good, and expired.
    Expired,
    /// `Y`: good, by a key that has expired.
    ExpiredKey,
    /// `R`: good, by a key that is revoked.
    RevokedKey,
    /// `E`: not checked, as for a key the keyring does not hold.
    Unchecked,
    /// `B`: bad.
    Bad,
}

impl Signature {
    /// `%G?`'s `letter`: the signature it names, `None` for `N`, which
    /// names none, and an error for any other.
    pub fn of(letter: &str) -> Result<Option<Signature>, String> {
        Ok(Some(match letter {
            "G" => Signature::Good,
            "U" => Signature::UnknownValidity,
            "X" => Signature::Expired,
            "Y" => Signature::ExpiredKey,
            "R" => Signature::RevokedKey,
            "E" => Signature::Unchecked,
            "B" => Signature::Bad,
            "N" => return Ok(None),
            other => return Err(format!("git's %G? said {other:?}, no letter it gives")),
        }))
    }

    fn says(self) -> &'static str {
        match self {
            Signature::Good => "good",
            Signature::UnknownValidity => "good, by a key of unknown validity",
            Signature::Expired => "good, and expired",
            Signature::ExpiredKey => "good, by an expired key",
            Signature::RevokedKey => "good, by a revoked key",
            Signature::Unchecked => "not checked: the keyring does not hold its key",
            Signature::Bad => "bad",
        }
    }
}

/// What a commit's object carries, read from its headers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Carried {
    /// A `gpgsig` or `gpgsig-sha256` header.
    Signature,
    /// Neither.
    Nothing,
}

/// Why a commit fails.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// It carries no signature.
    Unsigned,
    /// It carries a signature, and git read none: gpg did not run, or read
    /// nothing.
    Unread,
    /// git read its signature as other than good and valid.
    NotGood(Signature),
}

impl Why {
    fn says(self) -> String {
        match self {
            Why::Unsigned => "unsigned".to_string(),
            Why::Unread => {
                "signed, and no signature was read: gpg did not run or read nothing".to_string()
            }
            Why::NotGood(s) => format!("signature {}", s.says()),
        }
    }
}

/// One commit that fails.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Bad {
    /// Its full hash.
    pub sha: String,
    /// Why it fails.
    pub why: Why,
    /// Its subject.
    pub subject: String,
}

/// What a run found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Verdict {
    /// The commits read.
    pub commits: Commits,
    /// The ones that fail, in the log's order.
    pub bad: Vec<Bad>,
}

impl Verdict {
    /// The report on `range`, as `<base>..<tip>`, and its outcome: passed
    /// when no commit fails.
    pub fn report(&self, range: &str) -> (String, Outcome) {
        let mut out = String::new();
        for b in &self.bad {
            let short: String = b.sha.chars().take(12).collect();
            out += &format!("{short} {}: {}\n", b.why.says(), b.subject);
        }
        out += &format!(
            "signatures: {range}: {} commits, {} not signed good\n",
            self.commits.0,
            self.bad.len()
        );
        let o = if self.bad.is_empty() {
            Outcome::Passed
        } else {
            Outcome::Failed
        };
        (out, o)
    }
}

/// Holds each line of `log`, git's `%H%x00%G?%x00%s`, to a good signature;
/// `carried` reads what a commit git read no signature in carries.
pub fn check(
    log: &str,
    carried: &mut dyn FnMut(&str) -> Result<Carried, String>,
) -> Result<Verdict, String> {
    let mut bad = Vec::new();
    let mut n = 0;
    for line in log.lines() {
        let mut fields = line.splitn(3, '\0');
        let (Some(sha), Some(letter), Some(subject)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(format!("a log line without its three fields: {line:?}"));
        };
        n += 1;
        let why = match Signature::of(letter)? {
            Some(Signature::Good) => continue,
            Some(s) => Why::NotGood(s),
            None => match carried(sha)? {
                Carried::Signature => Why::Unread,
                Carried::Nothing => Why::Unsigned,
            },
        };
        bad.push(Bad {
            sha: sha.to_string(),
            why,
            subject: subject.to_string(),
        });
    }
    Ok(Verdict {
        commits: Commits(n),
        bad,
    })
}

/// What a run does not read below its tip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Base<'a> {
    /// A commit and its history: what the change is added to.
    Commit(&'a str),
    /// What the remote of this name is known to hold: every commit its
    /// tracking refs hold, `--remotes=<name>`.
    Remote(&'a str),
    /// What any remote is known to hold, `--remotes`.
    EveryRemote,
}

/// The commits a run reads: `tip`'s, less those `base` or `boundary` holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Range<'a> {
    /// What is not read below the tip.
    pub base: Base<'a>,
    /// The change's last commit.
    pub tip: &'a str,
    /// A commit whose history is not read ([`SIGNED_FROM`]).
    pub boundary: &'a str,
}

impl<'a> Range<'a> {
    /// What a push carries, from what the pre-push hook is given: the
    /// pushed tip `to`, less what the remote named `remote` holds. prek
    /// gives both for the first ref line that pushes anything, the tip in
    /// `PRE_COMMIT_TO_REF` and the name in `PRE_COMMIT_REMOTE_NAME`
    /// ([[source: prek-0-5-5-hook-impl]] lines 240-256 and 301-382;
    /// [[source: prek-0-5-5-run]] lines 377-399). Where it gives no tip, as
    /// on a run of the hook by hand, the tip is `HEAD`; where it names no
    /// remote, what any remote holds is not read. [`SIGNED_FROM`]'s history
    /// is never read.
    pub fn pushed(to: &'a str, remote: &'a str) -> Range<'a> {
        Range {
            base: if remote.is_empty() {
                Base::EveryRemote
            } else {
                Base::Remote(remote)
            },
            tip: if to.is_empty() { HEAD } else { to },
            boundary: SIGNED_FROM,
        }
    }

    /// git's words, after `--not`, for what is not read below the tip.
    fn below(&self) -> String {
        match self.base {
            Base::Commit(c) => c.to_string(),
            Base::Remote(r) => format!("--remotes={r}"),
            Base::EveryRemote => "--remotes".to_string(),
        }
    }

    /// The range as the report names it.
    fn label(&self) -> String {
        match self.base {
            Base::Commit(c) => format!("{c}..{}", self.tip),
            Base::Remote(_) | Base::EveryRemote => {
                format!("{} --not {}", self.tip, self.below())
            }
        }
    }
}

/// The usage `cargo xtask signatures` is refused with.
pub const USAGE: &str = "usage: cargo xtask signatures [<base> <tip> | --pushed <to> <remote>]";

/// The range the command line's words after `signatures` name: none,
/// [`BASE`]`..HEAD`; `<base> <tip>`; `--pushed <to> <remote>`, as
/// [`Range::pushed`] reads them. Any other is refused with [`USAGE`].
pub fn range_of<'a>(words: &[&'a str]) -> Result<Range<'a>, String> {
    match words {
        [] => Ok(Range {
            base: Base::Commit(BASE),
            tip: HEAD,
            boundary: SIGNED_FROM,
        }),
        ["--pushed", to, remote] => Ok(Range::pushed(to, remote)),
        [base, tip] if !base.starts_with('-') => Ok(Range {
            base: Base::Commit(base),
            tip,
            boundary: SIGNED_FROM,
        }),
        _ => Err(USAGE.to_string()),
    }
}

/// `cargo xtask signatures`: `range` in `repo`, each signature read by
/// `gpg`; the report on `out`, and a name that is not a commit, or a git
/// that fails, on `err`, each a failure.
pub fn run(
    repo: &Repo,
    gpg: &str,
    range: Range<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Outcome, String> {
    let io = |e: std::io::Error| e.to_string();
    let mut commits = vec![range.tip, range.boundary];
    if let Base::Commit(c) = range.base {
        commits.insert(0, c);
    }
    for name in commits {
        let commit = format!("{name}^{{commit}}");
        if git(repo, &["rev-parse", "--verify", "--quiet", &commit]).is_err() {
            writeln!(err, "signatures: {name} is not a commit here").map_err(io)?;
            return Ok(Outcome::Failed);
        }
    }
    let program = format!("gpg.openpgp.program={gpg}");
    let below = range.below();
    let log = git(
        repo,
        &[
            "-c",
            &program,
            "log",
            "--no-show-signature",
            "--format=%H%x00%G?%x00%s",
            range.tip,
            "--not",
            &below,
            range.boundary,
        ],
    );
    let log = match log {
        Ok(l) => l,
        Err(e) => {
            writeln!(err, "signatures: git log failed: {e}").map_err(io)?;
            return Ok(Outcome::Failed);
        }
    };
    let mut carried = |sha: &str| -> Result<Carried, String> {
        let object = git(repo, &["cat-file", "commit", sha])?;
        let signed = object
            .lines()
            .take_while(|l| !l.is_empty())
            .any(|l| l.starts_with("gpgsig ") || l.starts_with("gpgsig-sha256 "));
        Ok(if signed {
            Carried::Signature
        } else {
            Carried::Nothing
        })
    };
    let verdict = check(&log, &mut carried)?;
    let (report, o) = verdict.report(&range.label());
    out.write_all(report.as_bytes()).map_err(io)?;
    Ok(o)
}

/// What `git args` prints in `repo`, or git's words where it fails.
fn git(repo: &Repo, args: &[&str]) -> Result<String, String> {
    let o = repo
        .read(args)
        .map_err(|e| e.to_string())?
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}
