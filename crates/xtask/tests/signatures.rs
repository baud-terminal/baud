//! `cargo xtask signatures` fails on a commit the range adds without a good
//! signature, and reads nothing its base or boundary holds.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::repo::{Commits, Fixture, Repo as Git};
use xtask::signatures::{
    Base, Carried, Range, SIGNED_FROM, Signature, USAGE, Why, check, range_of, run,
};
use xtask::third_party::Outcome;

mod exec;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn log(lines: &[(&str, &str, &str)]) -> String {
    lines
        .iter()
        .map(|(sha, letter, subject)| format!("{sha}\0{letter}\0{subject}\n"))
        .collect()
}

/// The reasons `log` fails for, each commit read as carrying `carried`.
fn whys(log_text: &str, carried: Carried) -> Vec<Why> {
    check(log_text, &mut |_| Ok(carried))
        .expect("the log parses")
        .bad
        .iter()
        .map(|b| b.why)
        .collect()
}

#[test]
fn only_a_good_and_valid_signature_passes() {
    assert_eq!(whys(&log(&[(A, "G", "feat: a")]), Carried::Signature), []);
    for (letter, s) in [
        ("U", Signature::UnknownValidity),
        ("X", Signature::Expired),
        ("Y", Signature::ExpiredKey),
        ("R", Signature::RevokedKey),
        ("E", Signature::Unchecked),
        ("B", Signature::Bad),
    ] {
        let w = whys(&log(&[(A, letter, "feat: a")]), Carried::Signature);
        assert_eq!(w, [Why::NotGood(s)], "{letter}");
    }
}

/// git reads no signature both where a commit carries none and where gpg
/// read nothing; the object's headers tell the two apart.
#[test]
fn no_signature_read_is_unsigned_or_unread_by_what_the_commit_carries() {
    let l = log(&[(A, "N", "fix: b")]);
    assert_eq!(whys(&l, Carried::Nothing), [Why::Unsigned]);
    assert_eq!(whys(&l, Carried::Signature), [Why::Unread]);
}

#[test]
fn a_letter_git_never_gives_is_an_error_and_never_a_pass() {
    let e = check(&log(&[(A, "Q", "feat: a")]), &mut |_| Ok(Carried::Nothing))
        .expect_err("an unknown letter");
    assert!(e.contains("\"Q\""), "{e}");
    assert!(check("no fields\n", &mut |_| Ok(Carried::Nothing)).is_err());
}

#[test]
fn a_failure_is_reported_by_its_short_hash() {
    let v = check(
        &log(&[(A, "G", "feat: a"), (B, "N", "fix: b")]),
        &mut |_| Ok(Carried::Nothing),
    )
    .expect("parses");
    assert_eq!(v.commits, Commits(2));
    assert_eq!(
        v.report("development..HEAD"),
        (
            "bbbbbbbbbbbb unsigned: fix: b\n\
             signatures: development..HEAD: 2 commits, 1 not signed good\n"
                .to_string(),
            Outcome::Failed
        )
    );
}

#[test]
fn an_empty_range_passes_and_says_so() {
    let v = check("", &mut |_| Ok(Carried::Nothing)).expect("parses");
    assert_eq!(
        v.report("development..HEAD"),
        (
            "signatures: development..HEAD: 0 commits, 0 not signed good\n".to_string(),
            Outcome::Passed
        )
    );
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A scratch directory holding `repo/`, a git repository; `gnupg/`, a
/// keyring with one signing key; and `bin/gpg`, gpg on that keyring. Its
/// agent is stopped and the directory removed on drop.
struct Scratch {
    dir: PathBuf,
    key: String,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(self.home())
            .args(["--kill", "all"])
            .status();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Scratch {
    fn new() -> Scratch {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("xtask-signatures-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut s = Scratch {
            dir,
            key: String::new(),
        };
        fs::create_dir_all(s.repo()).expect("the repository");
        fs::create_dir_all(s.dir.join("bin")).expect("bin");
        fs::create_dir_all(s.home()).expect("the keyring");
        let mode = Command::new("chmod")
            .arg("700")
            .arg(s.home())
            .status()
            .expect("chmod");
        assert!(mode.success());
        exec::script(
            &s.gpg(),
            &format!(
                "#!/bin/sh\nexec gpg --homedir '{}' \"$@\"\n",
                s.home().display()
            ),
        );
        let made = Command::new(s.gpg())
            .args(["--batch", "--pinentry-mode", "loopback", "--passphrase", ""])
            .args(["--quick-gen-key", "test <test@example.org>", "ed25519"])
            .args(["sign", "never"])
            .output()
            .expect("gpg");
        assert!(made.status.success(), "the key: {made:?}");
        let listed = Command::new(s.gpg())
            .args(["--batch", "--with-colons", "--list-secret-keys"])
            .output()
            .expect("gpg");
        let text = String::from_utf8_lossy(&listed.stdout);
        s.key = text
            .lines()
            .find_map(|l| l.strip_prefix("fpr:"))
            .and_then(|l| l.split(':').find(|f| !f.is_empty()))
            .expect("the key's fingerprint")
            .to_string();
        s.git(&["init", "-q", "-b", "main"]);
        s
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("repo")
    }

    fn home(&self) -> PathBuf {
        self.dir.join("gnupg")
    }

    fn gpg(&self) -> PathBuf {
        self.dir.join("bin/gpg")
    }

    fn git(&self, args: &[&str]) -> String {
        let f = Fixture::at(&self.repo());
        let mut c = f.git();
        let program = format!("gpg.program={}", self.gpg().display());
        c.args(["-c", "user.name=x", "-c", "user.email=test@example.org"])
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args([
                "-c",
                &program,
                "-c",
                &format!("user.signingkey={}", self.key),
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        let out = c.output().expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// An empty commit with `subject`, signed or not; its full hash.
    fn commit(&self, subject: &str, signed: Signed) -> String {
        let sign = match signed {
            Signed::Yes => "--gpg-sign",
            Signed::No => "--no-gpg-sign",
        };
        self.git(&["commit", "-q", "--allow-empty", sign, "-m", subject]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// `run` over `base..tip`, `boundary` unread, with `gpg`: the outcome,
    /// stdout and stderr.
    fn run(&self, base: &str, tip: &str, boundary: &str, gpg: &Path) -> (Outcome, String, String) {
        let range = Range {
            base: Base::Commit(base),
            tip,
            boundary,
        };
        self.run_on(range, gpg)
    }

    /// `run` over `range` with `gpg`: the outcome, stdout and stderr.
    fn run_on(&self, range: Range<'_>, gpg: &Path) -> (Outcome, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let gpg = gpg.to_string_lossy();
        let o = run(&Git::at(&self.repo()), &gpg, range, &mut out, &mut err).expect("the run");
        let text = |b: Vec<u8>| String::from_utf8(b).expect("UTF-8");
        (o, text(out), text(err))
    }
}

#[derive(Clone, Copy)]
enum Signed {
    Yes,
    No,
}

/// **A range with one commit made with `--no-gpg-sign` fails, naming it**;
/// an unsigned commit the base holds is not read.
#[test]
fn a_range_with_one_unsigned_commit_fails_naming_it() {
    let s = Scratch::new();
    s.commit("feat: before", Signed::No);
    let base = s.commit("feat: base", Signed::Yes);
    s.commit("feat: one", Signed::Yes);
    let bare = s.commit("fix: two", Signed::No);
    s.commit("docs: three", Signed::Yes);
    let (o, out, err) = s.run(&base, "HEAD", &base, &s.gpg());
    assert_eq!(
        (o, out.as_str(), err.as_str()),
        (
            Outcome::Failed,
            format!(
                "{} unsigned: fix: two\n\
                 signatures: {base}..HEAD: 3 commits, 1 not signed good\n",
                &bare[..12]
            )
            .as_str(),
            ""
        )
    );
}

/// **A range whose every commit is signed passes**, the unsigned history
/// before its base unread.
#[test]
fn a_signed_range_passes() {
    let s = Scratch::new();
    let root = s.commit("feat: before", Signed::No);
    let base = s.commit("feat: base", Signed::No);
    s.commit("feat: one", Signed::Yes);
    s.commit("fix: two", Signed::Yes);
    let (o, out, err) = s.run(&base, "HEAD", &root, &s.gpg());
    assert_eq!(
        (o, out, err),
        (
            Outcome::Passed,
            format!("signatures: {base}..HEAD: 2 commits, 0 not signed good\n"),
            String::new()
        )
    );
}

/// A merge the range adds is read as any commit is.
#[test]
fn an_unsigned_merge_fails() {
    let s = Scratch::new();
    let base = s.commit("feat: base", Signed::Yes);
    s.git(&["checkout", "-q", "-b", "side"]);
    s.commit("fix: side", Signed::Yes);
    s.git(&["checkout", "-q", "main"]);
    s.commit("docs: main", Signed::Yes);
    s.git(&[
        "merge",
        "-q",
        "--no-ff",
        "--no-gpg-sign",
        "-m",
        "merge: side",
        "side",
    ]);
    let merge = s.git(&["rev-parse", "HEAD"]);
    let (o, out, _) = s.run(&base, "HEAD", &base, &s.gpg());
    assert_eq!(o, Outcome::Failed, "{out}");
    assert_eq!(
        out,
        format!(
            "{} unsigned: merge: side\n\
             signatures: {base}..HEAD: 3 commits, 1 not signed good\n",
            &merge[..12]
        )
    );
}

/// **The boundary and every commit it holds are not read**, whatever the
/// base: a range from before it reads only what comes after.
#[test]
fn the_boundary_s_history_is_not_read() {
    let s = Scratch::new();
    let root = s.commit("feat: root", Signed::Yes);
    s.commit("fix: old", Signed::No);
    let boundary = s.commit("fix: newest unsigned", Signed::No);
    s.commit("feat: after", Signed::Yes);
    let (o, out, _) = s.run(&root, "HEAD", &boundary, &s.gpg());
    assert_eq!(
        (o, out),
        (
            Outcome::Passed,
            format!("signatures: {root}..HEAD: 1 commits, 0 not signed good\n")
        )
    );
}

/// A gpg that does not run reads no signature, and a signed commit is then
/// said to be unread, never unsigned and never good.
#[test]
fn a_signature_gpg_could_not_read_is_unread() {
    let s = Scratch::new();
    let base = s.commit("feat: base", Signed::Yes);
    let signed = s.commit("feat: one", Signed::Yes);
    let (o, out, _) = s.run(&base, "HEAD", &base, &s.dir.join("bin/no-such-gpg"));
    assert_eq!(o, Outcome::Failed, "{out}");
    assert_eq!(
        out,
        format!(
            "{} signed, and no signature was read: gpg did not run or read nothing: feat: one\n\
             signatures: {base}..HEAD: 1 commits, 1 not signed good\n",
            &signed[..12]
        )
    );
}

#[test]
fn a_name_that_is_not_a_commit_fails_before_anything_is_read() {
    let s = Scratch::new();
    let base = s.commit("feat: base", Signed::Yes);
    for (b, t, bound) in [
        ("development", "HEAD", base.as_str()),
        (base.as_str(), "no-such-tip", base.as_str()),
        (base.as_str(), "HEAD", "no-such-boundary"),
    ] {
        let (o, out, err) = s.run(b, t, bound, &s.gpg());
        let missing = [b, t, bound]
            .into_iter()
            .find(|n| n.starts_with("no-such") || *n == "development")
            .expect("one missing name");
        assert_eq!(
            (o, out, err),
            (
                Outcome::Failed,
                String::new(),
                format!("signatures: {missing} is not a commit here\n")
            )
        );
    }
}

/// The boundary is a commit this repository holds, its tip holds it, and it
/// carries no signature, as the newest unsigned commit does.
#[test]
fn the_boundary_is_an_unsigned_commit_the_tip_holds() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = Git::from_env(&root).expect("the repository");
    let boundary = xtask::signatures::SIGNED_FROM;
    let object = repo
        .read(&["cat-file", "commit", boundary])
        .expect("a read")
        .output()
        .expect("git");
    assert!(object.status.success(), "{boundary} is a commit here");
    let text = String::from_utf8_lossy(&object.stdout);
    assert!(
        !text
            .lines()
            .take_while(|l| !l.is_empty())
            .any(|l| l.starts_with("gpgsig")),
        "{boundary} carries no signature"
    );
    let ancestors = repo
        .read(&["log", "--format=%H", "HEAD"])
        .expect("a read")
        .output()
        .expect("git");
    assert!(
        String::from_utf8_lossy(&ancestors.stdout)
            .lines()
            .any(|l| l == boundary),
        "HEAD holds {boundary}"
    );
}

/// **A host whose git shows signatures in its log reads as any other**:
/// with `log.showSignature` set, git prints gpg's words among the log's
/// lines; the run reads its format alone, and a signed range passes.
#[test]
fn a_log_that_shows_signatures_by_configuration_reads_only_its_format() {
    let s = Scratch::new();
    let base = s.commit("feat: base", Signed::Yes);
    s.commit("feat: one", Signed::Yes);
    s.git(&["config", "log.showSignature", "true"]);
    let (o, out, err) = s.run(&base, "HEAD", &base, &s.gpg());
    assert_eq!(
        (o, out, err),
        (
            Outcome::Passed,
            format!("signatures: {base}..HEAD: 1 commits, 0 not signed good\n"),
            String::new()
        )
    );
}

/// **A push's range is what its tip holds that the remote does not**:
/// prek's tip and remote name as given; with no tip, as on a run by hand,
/// `HEAD`; with no remote named, what any remote holds is not read; never
/// the boundary's history.
#[test]
fn a_push_reads_its_tip_less_what_the_remote_holds() {
    assert_eq!(
        Range::pushed("abc", "origin"),
        Range {
            base: Base::Remote("origin"),
            tip: "abc",
            boundary: SIGNED_FROM
        }
    );
    assert_eq!(
        Range::pushed("", ""),
        Range {
            base: Base::EveryRemote,
            tip: "HEAD",
            boundary: SIGNED_FROM
        }
    );
}

/// **An unsigned commit the remote does not hold fails the push; one it
/// holds is not read**, and a remote that is not named is read as holding
/// nothing.
#[test]
fn a_push_reads_each_commit_the_remote_does_not_hold() {
    let s = Scratch::new();
    let root = s.commit("feat: root", Signed::Yes);
    s.commit("fix: held unsigned", Signed::No);
    let held = s.commit("feat: held", Signed::Yes);
    s.git(&["update-ref", "refs/remotes/origin/main", &held]);
    let bare = s.commit("fix: carried unsigned", Signed::No);
    s.git(&["update-ref", "refs/remotes/other/main", &bare]);
    s.commit("feat: carried", Signed::Yes);
    let push = |base| Range {
        base,
        tip: "HEAD",
        boundary: &root,
    };
    let (o, out, err) = s.run_on(push(Base::Remote("origin")), &s.gpg());
    assert_eq!(
        (o, out, err),
        (
            Outcome::Failed,
            format!(
                "{} unsigned: fix: carried unsigned\n\
                 signatures: HEAD --not --remotes=origin: 2 commits, 1 not signed good\n",
                &bare[..12]
            ),
            String::new()
        )
    );
    let (o, out, _) = s.run_on(push(Base::EveryRemote), &s.gpg());
    assert_eq!(
        (o, out),
        (
            Outcome::Passed,
            "signatures: HEAD --not --remotes: 1 commits, 0 not signed good\n".to_string()
        )
    );
}

/// **The command line names its range**: no words, development to `HEAD`;
/// a base and a tip, in that order; `--pushed`, the tip and then the
/// remote; any other refused with the usage, so a word missing or a flag
/// taken for a base never reads a range.
#[test]
fn the_command_line_names_its_range() {
    let commits = |base, tip| Range {
        base: Base::Commit(base),
        tip,
        boundary: SIGNED_FROM,
    };
    assert_eq!(range_of(&[]), Ok(commits("development", "HEAD")));
    assert_eq!(range_of(&["a", "b"]), Ok(commits("a", "b")));
    assert_eq!(
        range_of(&["--pushed", "abc", "origin"]),
        Ok(Range {
            base: Base::Remote("origin"),
            tip: "abc",
            boundary: SIGNED_FROM
        })
    );
    assert_eq!(
        range_of(&["--pushed", "", ""]),
        Ok(Range {
            base: Base::EveryRemote,
            tip: "HEAD",
            boundary: SIGNED_FROM
        })
    );
    for words in [
        &["a"][..],
        &["--pushed"],
        &["--pushed", "abc"],
        &["--pushed", "abc", "origin", "x"],
        &["--x", "b"],
        &["a", "b", "c"],
    ] {
        assert_eq!(range_of(words), Err(USAGE.to_string()), "{words:?}");
    }
}

/// **The binary reads `--pushed`'s words in their order**: the first is the
/// tip, so a tip the repository lacks is named; a tip it holds goes on to
/// the boundary, which a scratch repository lacks; a word missing is the
/// usage.
#[test]
fn the_binary_takes_the_pushed_tip_first() {
    let s = Scratch::new();
    let head = s.commit("feat: one", Signed::Yes);
    let xtask = |words: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_xtask"));
        c.args(words).current_dir(s.repo());
        Fixture::at(&s.repo()).env(&mut c);
        let o = c.output().expect("xtask");
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    };
    assert_eq!(
        xtask(&["signatures", "--pushed", "no-such-tip", "origin"]),
        (
            Some(1),
            "signatures: no-such-tip is not a commit here\n".to_string()
        )
    );
    assert_eq!(
        xtask(&["signatures", "--pushed", &head, "origin"]),
        (
            Some(1),
            format!("signatures: {SIGNED_FROM} is not a commit here\n")
        )
    );
    assert_eq!(
        xtask(&["signatures", "--pushed", "no-such-tip"]),
        (Some(1), format!("xtask: {USAGE}\n"))
    );
}
