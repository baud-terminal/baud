//! **`tools/scripts/bounded` on Linux, for a run.** A run is one systemd
//! scope under runs.slice, made where the run starts (`bounded --run --
//! COMMAND...`). Every test binary started inside it gets a leaf cgroup of its
//! own in that scope, bounded at `tools/budgets.toml`'s memory-max, so the
//! bound costs no systemd call for each test.
//!
//! The script builds this with plain `rustc`, std alone, as it builds
//! `bounded.rs` on macOS, and calls it with one of these verbs:
//!
//! ```text
//! bounded-linux run -- COMMAND...         make the run's scope, `enter` it, and wait
//! bounded-linux enter -- COMMAND...       inside that scope: leaf `main`, then COMMAND
//! bounded-linux leaf MIB -- PROGRAM...    a bounded leaf of the run's own, then PROGRAM
//! bounded-linux starter-unit CGROUP       the unit a run started there is bound to, for the tests
//! ```
//!
//! `enter` and `leaf` end in `exec`, so the pid, the output and the status are
//! the command's. `run` starts the scope's systemd-run as its child and waits,
//! and leaves with its status, a signal's as 128 and the signal's number.
//!
//! **The scope.** `Delegate=yes`, so the leaves under it are this file's to
//! make, and systemd removes them with the scope. `OOMPolicy=continue`, so a
//! leaf's kill ends that test alone and the run goes on. `--collect`, so a
//! failed run leaves no unit loaded. `BindsTo=` the unit the run was started
//! from, where that is a unit of the user's own systemd (none from a login's
//! session scope, which is the system's), so a stop of that unit stops the run
//! too: the scope takes the run out of its starter's cgroup, and a kill of that
//! cgroup would no longer reach it.
//! That is why `run` waits rather than execs: its own process stays in the
//! starter's unit, which would otherwise be left empty when the starter execs
//! its way into the run, and end, and stop the run as it starts.
//!
//! **A leaf.** `memory.max` is the bound, `memory.swap.max` is 0 so the bound
//! is not paged out past, and `memory.oom.group` is 1 so the kernel's kill takes
//! the leaf's whole tree, read as SIGKILL, status 137. A cgroup with processes
//! of its own cannot hand a controller to its children, so `enter` moves the
//! run's command into leaf `main` first.
//!
//! **The sweep.** A memory cgroup holds counters for every CPU, so leaves left
//! until the run ends add up. Each `leaf` first removes the leaves whose
//! process has gone; one of a live start is empty while it is set up, so a
//! leaf is never removed for being empty alone. A leaf whose test left a child
//! running stays: the kernel refuses to remove a cgroup with processes in it.
//!
//! **What it changes in what the program sees.** std's start-up opens
//! `/dev/null` on a closed standard descriptor, and its `exec` sets `SIGPIPE`
//! back to its default and empties the signal mask, so a program sees those as
//! a shell would start it and not as its harness left them. A run's command
//! has `run` for its parent. Inside a run, `BAUD_TEST_RUN_SCOPE` names the
//! scope.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

/// The guard could not guard: nothing left running. `tools/scripts/bounded`
/// names the same code.
const EXIT_REFUSED: u8 = 114;

/// The variable that names the run's scope, as [`Cgroup`] spells it.
const RUN_SCOPE: &str = "BAUD_TEST_RUN_SCOPE";

/// Where the unified cgroup hierarchy is mounted.
const MOUNT: &str = "/sys/fs/cgroup";

/// A cgroup as `/proc/<pid>/cgroup` names it: a path from the hierarchy's root,
/// starting with `/`.
#[derive(Clone, PartialEq, Eq)]
struct Cgroup(String);

impl Cgroup {
    /// The cgroup this process is in.
    fn own() -> Result<Self, String> {
        let text = fs::read_to_string("/proc/self/cgroup")
            .map_err(|e| format!("/proc/self/cgroup cannot be read: {e}"))?;
        text.lines()
            .find_map(|l| l.strip_prefix("0::"))
            .filter(|p| p.starts_with('/'))
            .map(|p| Self(p.to_owned()))
            .ok_or_else(|| "/proc/self/cgroup names no cgroup in the unified hierarchy".to_owned())
    }

    fn named(text: &str) -> Option<Self> {
        text.starts_with('/').then(|| Self(text.to_owned()))
    }

    fn folder(&self) -> PathBuf {
        PathBuf::from(format!("{MOUNT}{}", self.0))
    }

    fn child(&self, name: &str) -> Self {
        Self(format!("{}/{name}", self.0.trim_end_matches('/')))
    }

    /// This cgroup is `outer` or lies below it.
    fn is_within(&self, outer: &Self) -> bool {
        self.0 == outer.0
            || self
                .0
                .strip_prefix(&outer.0)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    /// The nearest unit of the user's own systemd this cgroup lies in: the
    /// last component below `user@<uid>.service` that names a scope or a
    /// service. None for a cgroup outside it, such as a login's
    /// `session-<n>.scope` or a system service: those are units of the
    /// system's manager, and a user's scope bound to one is refused.
    fn unit(&self) -> Option<&str> {
        let components: Vec<&str> = self.0.split('/').collect();
        let manager = components
            .iter()
            .position(|c| c.starts_with("user@") && c.ends_with(".service"))?;
        components[manager + 1..]
            .iter()
            .rev()
            .find(|c| c.ends_with(".scope") || c.ends_with(".service"))
            .copied()
    }

    /// One write to a file of this cgroup's, opened without creating it: the
    /// kernel makes a cgroup's files, and one it did not make is missing.
    fn write(&self, file: &str, value: &str) -> io::Result<()> {
        use std::io::Write as _;
        fs::OpenOptions::new()
            .write(true)
            .open(self.folder().join(file))?
            .write_all(value.as_bytes())
    }
}

/// The bound a leaf is held to, from the MiB the script read.
struct Bound {
    bytes: u64,
}

impl Bound {
    fn from_mib(text: &str) -> Option<Self> {
        let mib: u64 = text.parse().ok().filter(|m| *m > 0)?;
        mib.checked_mul(1 << 20).map(|bytes| Self { bytes })
    }
}

fn refused(text: &str) -> ExitCode {
    eprintln!("bounded: {text}; the program was not run");
    ExitCode::from(EXIT_REFUSED)
}

/// `exec` of `command`, which returns only on a failure: 127 for a program not
/// found and 126 for any other, as a shell says.
fn exec(mut command: Command, program: &OsString) -> ExitCode {
    let e = command.exec();
    eprintln!("bounded: cannot run {}: {e}", program.to_string_lossy());
    ExitCode::from(if e.kind() == io::ErrorKind::NotFound {
        127
    } else {
        126
    })
}

fn command_of(words: &[OsString]) -> Option<(Command, &OsString)> {
    let (program, rest) = words.split_first()?;
    let mut command = Command::new(program);
    command.args(rest);
    Some((command, program))
}

/// Whether this systemd-run takes `--expand-environment`: without
/// `--expand-environment=no` it expands `$VAR` in the command line and writes
/// `$$` as `$`.
fn expands_environment() -> bool {
    Command::new("systemd-run")
        .arg("--help")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("--expand-environment"))
}

fn run(words: &[OsString]) -> ExitCode {
    if words.is_empty() {
        return refused("usage: bounded --run -- COMMAND...");
    }
    let me = match std::env::current_exe() {
        Ok(me) => me,
        Err(e) => return refused(&format!("this program's own path cannot be read: {e}")),
    };
    let starter = match Cgroup::own() {
        Ok(own) => own,
        Err(why) => return refused(&why),
    };
    let mut scope = Command::new("systemd-run");
    scope.args([
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--slice=runs.slice",
        "--description=a run under tools/scripts/bounded",
        "--property=Delegate=yes",
        "--property=OOMPolicy=continue",
    ]);
    if let Some(unit) = starter.unit() {
        scope.arg(format!("--property=BindsTo={unit}"));
    }
    if expands_environment() {
        scope.arg("--expand-environment=no");
    }
    scope.arg("--").arg(me).arg("enter").arg("--").args(words);
    match scope.status() {
        Ok(status) => ExitCode::from(exit_byte(status)),
        Err(e) => {
            eprintln!("bounded: cannot run systemd-run: {e}");
            ExitCode::from(if e.kind() == io::ErrorKind::NotFound {
                127
            } else {
                126
            })
        }
    }
}

/// The status a shell would read of `status`: its code, or 128 and the
/// number of the signal it died of.
fn exit_byte(status: ExitStatus) -> u8 {
    match (status.code(), status.signal()) {
        (Some(code), _) => u8::try_from(code & 0xff).unwrap_or(1),
        (None, Some(signal)) => u8::try_from(128 + signal).unwrap_or(1),
        (None, None) => 1,
    }
}

fn enter(words: &[OsString]) -> ExitCode {
    let Some((mut command, program)) = command_of(words) else {
        return refused("usage: bounded-linux enter -- COMMAND...");
    };
    let scope = match Cgroup::own() {
        Ok(own) => own,
        Err(why) => return refused(&why),
    };
    if !scope.0.ends_with(".scope") {
        return refused(&format!("{} is not the run's scope", scope.0));
    }
    let main = scope.child("main");
    let placed = fs::create_dir(main.folder())
        .and_then(|()| main.write("cgroup.procs", &std::process::id().to_string()))
        .and_then(|()| scope.write("cgroup.subtree_control", "+memory"));
    if let Err(e) = placed {
        return refused(&format!(
            "the run's scope {} could not be set up: {e}",
            scope.0
        ));
    }
    command.env(RUN_SCOPE, &scope.0);
    exec(command, program)
}

/// The pid a leaf's name carries: `t-<pid>` or `t-<pid>-<n>`; none for any
/// other folder, `main` among them.
fn leaf_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("t-")?;
    rest.split('-').next()?.parse().ok()
}

/// Every leaf of `scope` whose process has gone, removed. A failure to remove
/// one is no failure of this start: a leaf still holding a process (EBUSY), or
/// one another start removed first (ENOENT), is left as it is.
fn sweep(scope: &Cgroup) {
    let Ok(entries) = fs::read_dir(scope.folder()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(leaf_pid) else {
            continue;
        };
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = fs::remove_dir(entry.path());
        }
    }
}

/// A new leaf under `scope` for this process: `t-<pid>`, or `t-<pid>-<n>` if a
/// process of the same pid left one earlier in the run.
fn new_leaf(scope: &Cgroup) -> io::Result<Cgroup> {
    let pid = std::process::id();
    let mut last = io::Error::other("no leaf name was free");
    for n in 0..1000 {
        let name = if n == 0 {
            format!("t-{pid}")
        } else {
            format!("t-{pid}-{n}")
        };
        let leaf = scope.child(&name);
        match fs::create_dir(leaf.folder()) {
            Ok(()) => return Ok(leaf),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// The bound written to `leaf`, and this process moved into it.
fn bound_and_join(leaf: &Cgroup, bound: &Bound) -> io::Result<()> {
    leaf.write("memory.max", &bound.bytes.to_string())?;
    match leaf.write("memory.swap.max", "0") {
        // No swap accounting in this kernel: there is no swap to page out to.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        other => other?,
    }
    leaf.write("memory.oom.group", "1")?;
    leaf.write("cgroup.procs", &std::process::id().to_string())
}

fn leaf(mib: &str, words: &[OsString]) -> ExitCode {
    let Some((command, program)) = command_of(words) else {
        return refused("usage: bounded-linux leaf MIB -- PROGRAM...");
    };
    let Some(bound) = Bound::from_mib(mib) else {
        return refused(&format!("{mib} is not a bound in MiB"));
    };
    let Some(scope) = std::env::var(RUN_SCOPE)
        .ok()
        .and_then(|s| Cgroup::named(&s))
    else {
        return refused(&format!("{RUN_SCOPE} names no cgroup"));
    };
    let own = match Cgroup::own() {
        Ok(own) => own,
        Err(why) => return refused(&why),
    };
    if !own.is_within(&scope) {
        return refused(&format!(
            "this process, in {}, is not inside the run's scope {}",
            own.0, scope.0
        ));
    }
    sweep(&scope);
    let leaf = match new_leaf(&scope) {
        Ok(leaf) => leaf,
        Err(e) => return refused(&format!("no leaf could be made in {}: {e}", scope.0)),
    };
    if let Err(e) = bound_and_join(&leaf, &bound) {
        let _ = fs::remove_dir(leaf.folder());
        return refused(&format!("the leaf {} could not be bounded: {e}", leaf.0));
    }
    exec(command, program)
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let words: Vec<&str> = args
        .iter()
        .take(3)
        .map(|a| a.to_str().unwrap_or(""))
        .collect();
    match words[..] {
        ["run", "--", ..] => run(&args[2..]),
        ["enter", "--", ..] => enter(&args[2..]),
        ["leaf", mib, "--"] => leaf(mib, &args[3..]),
        ["starter-unit", cgroup] => {
            let starter = Cgroup::named(cgroup);
            if let Some(unit) = starter.as_ref().and_then(Cgroup::unit) {
                println!("{unit}");
            }
            ExitCode::SUCCESS
        }
        _ => refused(
            "usage: bounded-linux run|enter -- COMMAND... | leaf MIB -- PROGRAM... | starter-unit CGROUP",
        ),
    }
}
