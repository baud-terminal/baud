//! `cargo xtask <command>`: see the library's documentation for the list.
//! Paths are read from the directory it is run in, which the shells that
//! call it set to the repository's root.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use xtask::audit::{self, Audit, Failed};
use xtask::comments;
use xtask::impl_audit::Counts;
use xtask::page_text::{self, Options};
use xtask::publish::{self, Flags};
use xtask::repo::Repo;
use xtask::scan_audit::{self, Limit};
use xtask::sources;
use xtask::third_party::{self, Mode, Outcome};
use xtask::{
    changelog, citations, code_map, credits, feature_arms, feature_suites, features,
    features_since, fnv, forbidden, loop_head, no_python, paths, pdf_search, pmc, scoped_test,
    signatures, test_scope, text, vt_table,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&words) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 0 on a pass, 1 on a failure, as the scripts exited.
fn verdict(failed: Failed) -> ExitCode {
    match failed {
        Failed::No => ExitCode::SUCCESS,
        Failed::Yes => ExitCode::FAILURE,
    }
}

fn outcome(o: Outcome) -> ExitCode {
    match o {
        Outcome::Passed => ExitCode::SUCCESS,
        Outcome::Failed => ExitCode::FAILURE,
    }
}

fn run(args: &[&str]) -> Result<ExitCode, String> {
    let root = Path::new(".");
    let (tip, args) = match args {
        ["--tip", tip, rest @ ..] => (Some(*tip), rest),
        _ => (None, args),
    };
    if tip.is_some() && !matches!(args.first(), Some(&("changelog" | "code-map" | "comments"))) {
        return Err("--tip: only changelog, code-map and comments read a tip".to_string());
    }
    // The repository git's variables name, or the one found here; built
    // only by the commands that run git.
    let repo = || -> Result<Repo, String> {
        let r = Repo::from_env(root).map_err(|e| format!("the repository: {e}"))?;
        Ok(match tip {
            Some(t) => r.with_tip(t),
            None => r,
        })
    };
    let mut stdout = io::stdout().lock();
    match args {
        ["audit"] => {
            let cross = audit::Cargo {
                root: root.to_path_buf(),
            };
            let failed = Audit::new(root, &mut stdout)
                .run(&cross)
                .map_err(|e| e.to_string())?;
            Ok(verdict(failed))
        }
        ["impl-audit", file] => {
            let src = text::read_universal(Path::new(file)).map_err(|e| format!("{file}: {e}"))?;
            print!("{}", Counts::of(&src).table());
            Ok(ExitCode::SUCCESS)
        }
        ["scan-audit", rest @ ..] if rest.len() <= 1 => {
            let limit = match rest.first() {
                Some(n) => Limit(n.parse().map_err(|_| format!("not a limit: {n}"))?),
                None => audit::SCAN_LIMIT,
            };
            let src = text::read_universal(Path::new(scan_audit::PATH))
                .map_err(|e| format!("{}: {e}", scan_audit::PATH))?;
            let (report, ok) = scan_audit::report(&scan_audit::scans(&src), limit);
            print!("{report}");
            Ok(ExitCode::from(u8::from(!ok)))
        }
        ["changelog"] => {
            let o = changelog::run(
                &repo()?,
                OsStr::new("git-cliff"),
                &mut stdout,
                &mut io::stderr().lock(),
            )?;
            Ok(outcome(o))
        }
        ["changelog", context] => {
            let mut log = String::new();
            io::stdin()
                .read_to_string(&mut log)
                .map_err(|e| format!("the log: {e}"))?;
            let cliff = fs::read_to_string(context).map_err(|e| format!("{context}: {e}"))?;
            let (report, ok) = changelog::check(&log, &cliff)?.report();
            print!("{report}");
            Ok(ExitCode::from(u8::from(!ok)))
        }
        ["signatures", rest @ ..] if matches!(rest.len(), 0 | 2 | 3) => {
            let commits = |base, tip| signatures::Range {
                base: signatures::Base::Commit(base),
                tip,
                boundary: signatures::SIGNED_FROM,
            };
            let range = match rest {
                ["--pushed", to, remote] => signatures::Range::pushed(to, remote),
                [base, tip] => commits(base, tip),
                [] => commits(signatures::BASE, xtask::repo::HEAD),
                _ => {
                    return Err(
                        "usage: cargo xtask signatures [<base> <tip> | --pushed <to> <remote>]"
                            .to_string(),
                    );
                }
            };
            let o = signatures::run(
                &repo()?,
                signatures::GPG,
                range,
                &mut stdout,
                &mut io::stderr().lock(),
            )?;
            Ok(outcome(o))
        }
        ["fnv1a", src, lib, sdig, ldig] => {
            let digest = |p: &str| {
                fs::read(p)
                    .map(|b| fnv::fnv1a(&b))
                    .map_err(|e| format!("{p}: {e}"))
            };
            let (s, l) = (digest(src)?, digest(lib)?);
            fs::write(sdig, format!("{s}\n")).map_err(|e| format!("{sdig}: {e}"))?;
            fs::write(ldig, format!("{l}\n")).map_err(|e| format!("{ldig}: {e}"))?;
            println!("shaders.metal fnv-1a {s}, baud.metallib {l}");
            Ok(ExitCode::SUCCESS)
        }
        ["sources"] => {
            let o = sources::run(&repo()?, &mut stdout).map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        ["citations", rest @ ..] => {
            let o = match rest {
                [] => citations::run(&repo()?, citations::Mode::Write, &mut stdout),
                ["--check"] => citations::run(&repo()?, citations::Mode::Check, &mut stdout),
                ["--merge", fragments @ ..] if !fragments.is_empty() => {
                    citations::merge(&repo()?, fragments, &mut stdout)
                }
                _ => return Err(format!("not an option: {}", rest.join(" "))),
            }
            .map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        ["paths"] => {
            let o = paths::run(root, &mut stdout).map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        ["no-python"] => {
            let o = no_python::run(&repo()?, &mut stdout).map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        ["features", rest @ ..] if rest.len() <= 1 => {
            let mode = match rest {
                [] => features::Mode::Write,
                ["--check"] => features::Mode::Check,
                _ => return Err(format!("not an option: {}", rest.join(" "))),
            };
            let o =
                features::run(root, mode, &mut io::stderr().lock()).map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        ["feature-arms", rest @ ..] => {
            let root = fs::canonicalize(root).map_err(|e| format!("the repository: {e}"))?;
            let settings = feature_arms::Settings::from_env();
            let r = repo()?;
            let since = |rev: &str| feature_arms::since(&r, rev);
            let cargo = feature_arms::Cargo { root: root.clone() };
            let gate = feature_arms::Gate {
                root: &root,
                crates: &feature_arms::CRATES,
                settings: &settings,
                check: &cargo,
                since: &since,
            };
            let exit = feature_arms::run(&gate, rest, &mut stdout).map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["feature-suites", rest @ ..] => {
            let root = fs::canonicalize(root).map_err(|e| format!("the repository: {e}"))?;
            let cargo = feature_suites::Cargo { root: root.clone() };
            let exit =
                feature_suites::run(&root, rest, &cargo, &mut stdout).map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["scoped-test", rest @ ..] => {
            let root = fs::canonicalize(root).map_err(|e| format!("the repository: {e}"))?;
            let shell = scoped_test::Shell {
                root: root.clone(),
                repo: repo()?,
                start: Instant::now(),
            };
            let os = scoped_test::Os::this();
            let exit = scoped_test::run(rest, &root, os, &shell, &mut stdout)
                .map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["features-since", rest @ ..] => {
            let exit =
                features_since::run(&repo()?, rest, &mut stdout).map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["test-scope", rest @ ..] => {
            let exit = test_scope::run(&repo()?, rest, &mut stdout).map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit))
        }
        ["third-party", rest @ ..] if rest.len() <= 1 => {
            let mode = match rest {
                [] => Mode::Write,
                ["--check"] => Mode::Check,
                _ => return Err(format!("not an option: {}", rest.join(" "))),
            };
            let o = third_party::run(&repo()?, mode, &mut stdout).map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        ["credits", rest @ ..] if rest.len() <= 1 => {
            let mode = match rest {
                [] => credits::Mode::Write,
                ["--check"] => credits::Mode::Check,
                ["--list"] => credits::Mode::List,
                ["--crates"] => credits::Mode::Crates,
                _ => return Err(format!("not an option: {}", rest.join(" "))),
            };
            let o = credits::run(root, mode, &mut stdout).map_err(|e| e.to_string())?;
            Ok(outcome(o))
        }
        // Every argument but the five flags is ignored, as the script
        // ignored it, and what stopped the run is printed as the script's
        // `SystemExit` printed it: the message alone.
        ["publish", rest @ ..] => {
            let root = fs::canonicalize(root).map_err(|e| format!("the repository: {e}"))?;
            let cargo = publish::Cargo::from_env(&root);
            match publish::run(&root, Flags::parse(rest), &cargo, &mut stdout) {
                Ok(exit) => Ok(exit.code()),
                Err(e) => {
                    eprintln!("{e}");
                    Ok(ExitCode::FAILURE)
                }
            }
        }
        ["page-text", rest @ ..] => {
            let o = Options::parse(rest)?;
            let worst = page_text::run(root, &o, &mut stdout)?;
            Ok(ExitCode::from(worst))
        }
        ["pdf-search", rest @ ..] => {
            let exit = pdf_search::run(root, rest, &mut stdout, &mut io::stderr().lock())
                .map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["loop-head", rest @ ..] => {
            let exit = loop_head::run(rest, "objdump", &mut stdout, &mut io::stderr().lock())
                .map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["vt-table", rest @ ..] => {
            let exit = vt_table::run(rest, &mut stdout, &mut io::stderr().lock())
                .map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["pmc", rest @ ..] => {
            let exit =
                pmc::run(rest, &mut stdout, &mut io::stderr().lock()).map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["forbidden", rest @ ..] => {
            let exit = forbidden::run(rest, &mut stdout, &mut io::stderr().lock())
                .map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["code-map", rest @ ..] => {
            let exit = code_map::run(rest, &repo()?, &mut stdout).map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        ["comments", rest @ ..] => {
            let terms = env::var_os(comments::TERMS_VAR);
            let exit = comments::run(
                rest,
                &repo()?,
                terms.as_deref(),
                &mut stdout,
                &mut io::stderr().lock(),
            )
            .map_err(|e| e.to_string())?;
            Ok(ExitCode::from(exit.0))
        }
        _ => {
            eprintln!(
                "usage: cargo xtask audit | impl-audit <file> | scan-audit [limit] \
                 | changelog [<context>] | signatures [<base> <tip> | --pushed <to> <remote>] | features [--check] | features-since <rev>|--explain \
                 | feature-arms [--since <rev>] | feature-suites | scoped-test <from> <to> \
                 | fnv1a <src> <lib> <sdig> <ldig> \
                 | sources | no-python | citations [--check|--merge <tsv>...] \
                 | third-party [--check] | credits [--check|--list|--crates] | publish [--size|--verify|--release\
                 |--write-notices|--write-licences] | page-text [--key K] [--from DIR] [--save DIR] \
                 [--print] [--self-test] | pdf-search <key> [<term>...] \
                 | loop-head [--fn NAME] [--no-pageoff] A [B] | vt-table <results> [<baseline>] \
                 | pmc <export.xml> | forbidden <patterns> <controls> <file>... \
                 | comments --check <base> [-- <pathspec>...] \
                 | --tip <rev> changelog|code-map|comments ... \
                 | code-map --out <dir> [--prune <root> --keep <n>]"
            );
            Ok(ExitCode::from(2))
        }
    }
}
