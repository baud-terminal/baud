//! The warm build (`tools/scripts/warm.sh`) and the guard every measurement runs
//! (`baud_bench::warm`): a measurement refuses beside an unpaused watcher or
//! build and runs once it is paused, a pause stops the whole build or says it
//! did not, and so do a signal to the build and the end of the watcher's
//! shell, a build runs at the lowest priority and, on Linux, as a run admitted
//! through `team run`, every measuring `main` asks,
//! and the watcher builds exactly what `devenv test` builds. A pinned measurement is judged by the load on its
//! own cores and the GPU alone, over a machine given as text.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use baud_bench::warm::{
    self, Busy, BusyPct, Conditions, CoreSet, Cpu, Load, Machine, PAUSE, Pid, Placement, Read,
    Shares, Tick, Unresolved, Verdict, Void, Warm,
};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("baud-bench sits in the repository")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn an_unpaused_watcher_or_build_refuses_and_a_paused_one_does_not() {
    let listing = "\
  101 watchexec --shell=none --debounce 2s -- bash /r/tools/scripts/warm.sh build RUSTFLAGS='-D warnings' cargo nextest run --release --workspace --no-run
  102 bash /r/tools/scripts/warm.sh build RUSTFLAGS='-D warnings' cargo nextest run --release --workspace --no-run
  103 bash /r/tools/scripts/warm.sh pause
  104 bash /r/tools/scripts/warm.sh.orig build
  105 /usr/bin/vim /r/tools/scripts/warm.sh
  106 bash tools/scripts/warm.sh build cargo
  x07 bash /r/tools/scripts/warm.sh build cargo
";
    let r = Some(PathBuf::from("/r"));
    let expect = |pid: u32, root: &Option<PathBuf>| Warm {
        pid: Pid(pid),
        root: root.clone(),
    };

    // Nothing paused: the watcher and its build, and the relative spelling,
    // whose checkout cannot be read. Not the pause, a look-alike script, an
    // editor, or a line whose pid is not a number.
    assert_eq!(
        warm::unpaused(listing, |_| false),
        [expect(101, &r), expect(102, &r), expect(106, &None)]
    );
    // /r paused: only the one no pause can be read for is left.
    assert_eq!(
        warm::unpaused(listing, |root| root == Path::new("/r")),
        [expect(106, &None)]
    );
    // Another checkout's pause covers nothing here.
    assert_eq!(
        warm::unpaused(listing, |root| root == Path::new("/s")).len(),
        3
    );
    // A machine with no warm process lets a measurement start.
    assert_eq!(
        warm::unpaused("  1 /sbin/launchd\n  2 cargo bench\n", |_| false),
        []
    );
}

/// A build's processes are found by the variable in their environment, as
/// `/proc/<pid>/environ` spells it, whatever their command lines say.
#[test]
fn a_build_is_named_by_its_environment() {
    assert_eq!(
        warm::build_root(b"PATH=/bin\0BAUD_WARM_BUILD=/r\0HOME=/h\0"),
        Some(PathBuf::from("/r"))
    );
    assert_eq!(warm::build_root(b"PATH=/bin\0HOME=/h\0"), None);
    assert_eq!(warm::build_root(b"BAUD_WARM_BUILDX=/r\0"), None);
    assert_eq!(warm::build_root(b"X=BAUD_WARM_BUILD=/r\0"), None);
    assert_eq!(warm::build_root(b""), None);
}

/// A stand-in for team's `team run`, first on the build's PATH: it writes its
/// words to `team.args` in the scene's folder, one a line, and its pid to
/// `team.pid`, waits while `team.hold` is there, as a run waits for room, and
/// then runs what follows the first `--` as its child and waits for it. A
/// signal ends the stand-in alone and leaves that child running, the shape
/// least kind to `warm.sh build`, which has to stop the whole build all the
/// same. No test of the warm build waits on the machine's own admission.
const TEAM_STAND_IN: &str = "#!/bin/sh
dir=${0%/*}
printf '%s\\n' \"$@\" >\"$dir/../team.args\"
echo $$ >\"$dir/../team.pid\"
while [ -e \"$dir/../team.hold\" ]; do
  sleep 0.05
done
while [ \"$#\" -gt 0 ]; do
  word=$1
  shift
  if [ \"$word\" = -- ]; then
    \"$@\" &
    wait \"$!\"
    exit \"$?\"
  fi
done
exit 2
";

/// How long a scene waits for a step of its build: a start, a line, a pid.
#[cfg(target_os = "linux")]
const SCENE_WAITS: Duration = Duration::from_secs(120);

/// How long a scene waits between two reads of what it waits for.
#[cfg(target_os = "linux")]
const BETWEEN_READS: Duration = Duration::from_millis(50);

/// A copy of the scripts in a folder of its own, `warm.sh build` running a
/// fake build in it under the real `tools/scripts/bounded`, with
/// [`TEAM_STAND_IN`] for team, and everything it started killed by pid at the
/// end, whatever the test found.
struct Scene {
    dir: PathBuf,
    child: Option<Child>,
    pids: Vec<PathBuf>,
    fakes: Vec<Child>,
}

impl Drop for Scene {
    fn drop(&mut self) {
        for file in &self.pids {
            if let Ok(pid) = std::fs::read_to_string(file) {
                let _ = Command::new("kill").args(["-9", pid.trim()]).status();
            }
        }
        for child in self.fakes.iter_mut().chain(self.child.as_mut()) {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Scene {
    fn new(name: &str) -> Scene {
        let repo = repo();
        let made = std::env::temp_dir().join(format!("baud-warm-{name}-{}", std::process::id()));
        std::fs::create_dir_all(made.join("tools/scripts")).unwrap();
        let dir = std::fs::canonicalize(&made).unwrap();
        for file in [
            "tools/scripts/warm.sh",
            "tools/scripts/bounded",
            "tools/scripts/bounded.rs",
            "tools/scripts/bounded_linux.rs",
            "tools/budgets.toml",
        ] {
            std::fs::copy(repo.join(file), dir.join(file)).unwrap();
        }
        std::fs::create_dir_all(dir.join("team-bin")).unwrap();
        let team = dir.join("team-bin/team");
        std::fs::write(&team, TEAM_STAND_IN).unwrap();
        std::fs::set_permissions(&team, std::fs::Permissions::from_mode(0o755)).unwrap();
        Scene {
            dir,
            child: None,
            pids: Vec::new(),
            fakes: Vec::new(),
        }
    }

    /// `new`, `spawn` and `wait_for`.
    fn start(name: &str, build: &str, pids: &[&str]) -> Scene {
        let mut scene = Scene::new(name);
        scene.spawn(build);
        scene.wait_for(pids);
        scene
    }

    /// `warm.sh build` with `{dir}` in `build` replaced by the folder, its
    /// output in `build.out` there, leading a process group of its own, as
    /// watchexec starts it.
    fn spawn(&mut self, build: &str) {
        self.spawn_under(&[], build);
    }

    /// `spawn`, run by the command `under` names, such as `ionice`.
    fn spawn_under(&mut self, under: &[&str], build: &str) {
        let build = build.replace("{dir}", &self.dir.display().to_string());
        let out = std::fs::File::create(self.dir.join("build.out")).unwrap();
        let mut words = under.iter().copied().chain(["bash"]);
        let first = words.next().expect("bash comes last");
        self.child = Some(
            Command::new(first)
                .args(words)
                .arg(self.script())
                .args(["build", &build])
                .env("PATH", self.path())
                .stdout(out)
                .process_group(0)
                .spawn()
                .unwrap(),
        );
    }

    /// `warm.sh watch` as `warm-run` runs it: the child of a shell that runs
    /// it as one command among others, so the shell neither execs it nor
    /// passes a signal on. Output goes under `target/`, which the watcher
    /// ignores, so no write of the build's starts another.
    #[cfg(target_os = "linux")]
    fn spawn_watch(&mut self, build: &str) {
        let build = build.replace("{dir}", &self.dir.display().to_string());
        std::fs::create_dir_all(self.dir.join("target")).unwrap();
        let out = std::fs::File::create(self.dir.join("target/watch.out")).unwrap();
        self.child = Some(
            Command::new("bash")
                .args(["-c", "bash \"$1\" watch \"$2\"; exit $?", "warm-run"])
                .arg(self.script())
                .arg(&build)
                .env("PATH", self.path())
                .stdout(out.try_clone().unwrap())
                .stderr(out)
                .process_group(0)
                .spawn()
                .unwrap(),
        );
    }

    /// Wait for each of `pids`, files under the folder the build writes, to
    /// be written. bounded compiles its watcher on a first run.
    fn wait_for(&mut self, pids: &[&str]) {
        let until = Instant::now() + Duration::from_secs(120);
        for file in pids {
            let file = self.dir.join(file);
            self.pids.push(file.clone());
            while std::fs::read_to_string(&file)
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                let ended = self.child.as_mut().unwrap().try_wait().unwrap();
                assert!(ended.is_none(), "warm.sh build ended first: {ended:?}");
                assert!(Instant::now() < until, "the fake build never started");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// A process that reads as a live `cargo test` started in `cwd`: a shell
    /// script named `cargo`, given `test`, that sleeps until killed.
    fn fake_test_run(&mut self, cwd: &Path) {
        let bin = self.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cargo = bin.join("cargo");
        std::fs::write(&cargo, "while :; do sleep 1; done\n").unwrap();
        std::fs::create_dir_all(cwd).unwrap();
        self.fakes.push(
            Command::new("/bin/sh")
                .arg(&cargo)
                .arg("test")
                .current_dir(cwd)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
    }

    fn script(&self) -> PathBuf {
        self.dir.join("tools/scripts/warm.sh")
    }

    /// The build's PATH: [`TEAM_STAND_IN`]'s folder, then the test's own.
    fn path(&self) -> std::ffi::OsString {
        let mut folders = vec![self.dir.join("team-bin")];
        folders.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::join_paths(folders).unwrap()
    }

    fn pid(&self, file: &str) -> Pid {
        read(&self.dir.join(file)).trim().parse().unwrap()
    }

    fn run(&self, verb: &str) -> std::process::Output {
        Command::new("bash")
            .arg(self.script())
            .arg(verb)
            .output()
            .unwrap()
    }

    /// The guard over this machine's real process list, narrowed to this
    /// folder, so a watcher elsewhere on the machine changes nothing here.
    fn refused(&self) -> Vec<Warm> {
        let here = format!("{}/tools/scripts/warm.sh", self.dir.display());
        let listing: String = warm::listing()
            .unwrap()
            .lines()
            .filter(|l| l.contains(&here))
            .map(|l| format!("{l}\n"))
            .collect();
        let mut refused = warm::unpaused(&listing, |root| root.join(PAUSE).exists());
        refused.extend(
            warm::building()
                .into_iter()
                .filter(|w| w.root.as_deref() == Some(&self.dir)),
        );
        refused
    }

    /// Wait for what `spawn` or `spawn_watch` started to end, as `warm.sh
    /// build` does once its tree has.
    fn ended(&mut self) -> std::process::ExitStatus {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < until,
                "warm.sh did not end after the pause or the signal"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn alive(pid: Pid) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// How long a stopped process is given to be reaped: a process killed and
/// already out of the build's tree can still be a zombie for its new parent
/// to reap.
#[cfg(target_os = "linux")]
const REAPED_WITHIN: Duration = Duration::from_secs(5);

/// Whether `pid` has ended, or ends within `within`.
#[cfg(target_os = "linux")]
fn ends_within(pid: Pid, within: Duration) -> bool {
    let until = Instant::now() + within;
    while alive(pid) {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Sends `signal` to process group `group`.
#[cfg(target_os = "linux")]
fn signal_group(signal: &str, group: u32) {
    let sent = Command::new("kill")
        .args([&format!("-{signal}"), "--", &format!("-{group}")])
        .status()
        .unwrap();
    assert!(sent.success(), "kill -{signal} -{group}: {sent:?}");
}

/// The live half: a build in flight refuses a measurement, `warm.sh pause`
/// stops it, and then a measurement may start.
#[test]
fn a_live_build_refuses_a_measurement_until_warm_pause_stops_it() {
    let mut scene = Scene::start(
        "live",
        "echo $$ >'{dir}/sleeper.pid'; exec sleep 600",
        &["sleeper.pid"],
    );
    let sleeper = scene.pid("sleeper.pid");
    let build = Pid(scene.child.as_ref().unwrap().id());

    // Red: a build in flight and no pause.
    let refused = scene.refused();
    assert!(
        refused.contains(&Warm {
            pid: build,
            root: Some(scene.dir.clone()),
        }),
        "the build in flight was not seen: {refused:?}"
    );

    let pause = scene.run("pause");
    assert!(pause.status.success(), "{pause:?}");
    assert!(scene.dir.join(PAUSE).exists());

    // The pause stopped the build: the fake is gone and so is warm.sh.
    assert!(!alive(sleeper), "the fake build survived the pause");
    scene.ended();

    // Green: paused, a measurement may start.
    assert_eq!(scene.refused(), []);

    // One line says so, and that no watcher is running here.
    let status = scene.run("status");
    assert_eq!(status.status.code(), Some(1), "{status:?}");
    assert_eq!(
        String::from_utf8_lossy(&status.stdout),
        "warm: no watcher, paused, no build running\n"
    );

    // A build started while paused starts nothing.
    let again = Command::new("bash")
        .arg(scene.script())
        .args(["build", "exit 9"])
        .output()
        .unwrap();
    assert!(again.status.success(), "{again:?}");

    let resume = scene.run("resume");
    assert!(resume.status.success(), "{resume:?}");
    assert!(!scene.dir.join(PAUSE).exists());
}

/// A build waits for a test run started in its own checkout, whose binaries
/// it would relink, and for no other: not one in another folder, and not one
/// in a worktree under `.claude/`, which builds in its own target directory.
#[test]
fn a_build_waits_for_a_test_run_in_its_own_checkout_alone() {
    let mut scene = Scene::new("waits");
    let outside = scene.dir.with_extension("elsewhere");
    scene.fake_test_run(&outside);
    scene.fake_test_run(&scene.dir.join(".claude/other"));
    let build = "echo $$ >'{dir}/sleeper.pid'; exec sleep 600";
    scene.spawn(build);
    scene.wait_for(&["sleeper.pid"]);
    assert!(scene.run("pause").status.success());
    scene.ended();
    let _ = std::fs::remove_dir_all(&outside);

    assert!(scene.run("resume").status.success());
    std::fs::remove_file(scene.dir.join("sleeper.pid")).unwrap();
    let dir = scene.dir.clone();
    scene.fake_test_run(&dir);
    scene.spawn(build);
    let until = Instant::now() + Duration::from_secs(120);
    while !read(&scene.dir.join("build.out")).contains("warm: waiting for the test run to end") {
        assert!(Instant::now() < until, "the build did not wait");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !scene.dir.join("sleeper.pid").exists(),
        "it built beside the test run"
    );

    // The test run ends; the build starts.
    let mut here = scene.fakes.pop().unwrap();
    here.kill().unwrap();
    here.wait().unwrap();
    scene.wait_for(&["sleeper.pid"]);
    assert!(scene.run("pause").status.success());
    scene.ended();
}

/// **Linux: a pause stops what the build's first process does not reach.**
/// There that is `timeout`, which passes a signal to its own process group
/// alone, and a process in a session of its own whose parent has exited is
/// out of that group and of any tree. The build leaves one of those behind,
/// `orphan.pid`, beside its own `sleeper.pid`. The guard sees both by their
/// environment, the pause stops both, and `warm.sh build` ends only after
/// they have.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_pause_stops_the_whole_build() {
    let mut scene = Scene::start(
        "orphan",
        &orphan_and_sleeper("."),
        &["orphan.pid", "sleeper.pid"],
    );
    let orphan = scene.pid("orphan.pid");
    let sleeper = scene.pid("sleeper.pid");

    let pids: Vec<Pid> = scene.refused().iter().map(|w| w.pid).collect();
    assert!(
        pids.contains(&orphan) && pids.contains(&sleeper),
        "{pids:?}"
    );

    let pause = scene.run("pause");
    assert!(pause.status.success(), "{pause:?}");
    assert!(!alive(sleeper), "the build survived the pause");
    assert!(!alive(orphan), "the orphan survived the pause");
    scene.ended();
    assert_eq!(scene.refused(), []);
}

/// What a build that leaves a process in a session of its own runs: the
/// orphan, `orphan.pid`, and the build's own process, `sleeper.pid`, under
/// `{dir}/{at}`.
#[cfg(target_os = "linux")]
fn orphan_and_sleeper(at: &str) -> String {
    format!(
        "mkdir -p '{{dir}}/{at}'; ( setsid sleep 600 & echo $! >'{{dir}}/{at}/orphan.pid' ); \
         echo $$ >'{{dir}}/{at}/sleeper.pid'; exec sleep 600"
    )
}

/// The status a shell exits with when a trapped `SIGTERM` ends it.
#[cfg(target_os = "linux")]
const TERM_STATUS: i32 = 128 + 15;

/// The `build`s one admitted build runs: the one watchexec starts, and the
/// one `team run` starts once runs.slice has room.
#[cfg(target_os = "linux")]
const BUILDS_PER_ADMITTED_BUILD: usize = 2;

/// **Linux: a signal to the build's process group stops the whole build.**
/// watchexec stops a run, and quits, by signalling the run's process group,
/// which holds both `warm.sh build`s, the one it started and the one `team
/// run` started. There the build's first process, `timeout`, leads a group of
/// its own, which the signal does not reach, so each `warm.sh build` stops
/// the build by its environment before it ends, orphan included.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_signal_to_the_builds_group_stops_the_whole_build() {
    let mut scene = Scene::start(
        "group",
        &orphan_and_sleeper("."),
        &["orphan.pid", "sleeper.pid"],
    );
    let orphan = scene.pid("orphan.pid");
    let sleeper = scene.pid("sleeper.pid");

    signal_group("TERM", scene.child.as_ref().unwrap().id());
    let status = scene.ended();
    assert!(
        ends_within(sleeper, REAPED_WITHIN),
        "the build survived the signal"
    );
    assert!(
        ends_within(orphan, REAPED_WITHIN),
        "the orphan survived the signal"
    );
    assert_eq!(scene.refused(), []);
    assert_eq!(status.code(), Some(TERM_STATUS), "{status:?}");
    // Both `build`s say so: the one the signal came to, and the one `team
    // run` started, which ended on its own and was not killed.
    let out = read(&scene.dir.join("build.out"));
    assert_eq!(
        out.matches(&format!("warm: the build ended with status {TERM_STATUS}"))
            .count(),
        BUILDS_PER_ADMITTED_BUILD,
        "{out}"
    );
}

/// How long the watcher and its build are given to end after the shell that
/// started them has: well under the time `warm.sh watch` gives watchexec to
/// stop a build before it kills the build's group.
#[cfg(target_os = "linux")]
const WATCHER_ENDS_WITHIN: Duration = Duration::from_secs(20);

/// **Linux: the end of the shell that runs the watcher ends the watcher and
/// its whole build.** `warm-run` runs `warm.sh watch` as the child of a
/// shell that passes no signal on, and a supervisor ends it with a `SIGTERM`
/// to that shell alone. The watcher hears of its parent's end from the
/// kernel, stops the build in flight, orphan included, and quits.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_the_end_of_the_watchers_shell_ends_the_watcher_and_its_whole_build() {
    let mut scene = Scene::new("parent");
    scene.spawn_watch(&orphan_and_sleeper("target"));
    scene.wait_for(&[
        ".devenv/state/warm.watch.pid",
        "target/orphan.pid",
        "target/sleeper.pid",
    ]);
    let watcher = scene.pid(".devenv/state/warm.watch.pid");
    let orphan = scene.pid("target/orphan.pid");
    let sleeper = scene.pid("target/sleeper.pid");

    let shell = scene.child.as_ref().unwrap().id();
    let sent = Command::new("kill")
        .args(["-TERM", &shell.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "{sent:?}");
    scene.ended();
    assert!(
        ends_within(watcher, WATCHER_ENDS_WITHIN),
        "the watcher survived its shell"
    );
    assert!(
        ends_within(sleeper, REAPED_WITHIN),
        "the build survived its watcher"
    );
    assert!(
        ends_within(orphan, REAPED_WITHIN),
        "the orphan survived its watcher"
    );
    assert_eq!(scene.refused(), []);
}

/// The nice value a process runs at, the 19th field of `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn nice_of(pid: Pid) -> i32 {
    let stat = read(Path::new(&format!("/proc/{pid}/stat")));
    let (_, fields) = stat.rsplit_once(") ").expect("stat names the command");
    // The fields after the command start at the 3rd.
    fields
        .split(' ')
        .nth(19 - 3)
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no nice value in {stat}"))
}

/// The lowest CPU priority there is.
#[cfg(target_os = "linux")]
const NICE_LOWEST: i32 = 19;

/// **Linux: a build runs at the lowest priority, CPU and IO:** nice 19 and
/// the idle IO class, so it takes only what the machine's other work leaves.
/// `warm.sh build` starts in the best-effort IO class, which a process of any
/// class may take, so the build's class is its own doing whatever class the
/// test runs in. A nice value cannot be lowered, so from a test already at
/// nice 19 the nice half holds whatever the build asks.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_build_runs_at_nice_19_and_idle_io() {
    let mut scene = Scene::new("low");
    scene.spawn_under(
        &["ionice", "-c", "2"],
        "echo $$ >'{dir}/sleeper.pid'; exec sleep 600",
    );
    scene.wait_for(&["sleeper.pid"]);
    let sleeper = scene.pid("sleeper.pid");

    assert_eq!(nice_of(sleeper), NICE_LOWEST);
    let io = Command::new("ionice")
        .args(["-p", &sleeper.to_string()])
        .output()
        .unwrap();
    assert!(io.status.success(), "{io:?}");
    assert_eq!(String::from_utf8_lossy(&io.stdout).trim(), "idle");

    assert!(scene.run("pause").status.success());
    scene.ended();
}

/// The memory a build tells `team run` it needs: a cold build's measured peak
/// and a quarter (MEASUREMENTS.md, "The warm build's memory").
#[cfg(target_os = "linux")]
const WARM_NEED: &str = "14G";

/// The parent of `pid`, the 4th field of `/proc/<pid>/stat`; none once there
/// is no such process.
#[cfg(target_os = "linux")]
fn parent_of(pid: Pid) -> Option<Pid> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = stat.rsplit_once(") ")?;
    // The fields after the command start at the 3rd.
    fields.split(' ').nth(4 - 3)?.parse().ok()
}

/// The command line of the nearest process above `pid` whose command line
/// starts with `word`, as `ps` prints it.
#[cfg(target_os = "linux")]
fn above_running(pid: Pid, word: &str) -> Option<String> {
    let mut at = parent_of(pid)?;
    loop {
        let ps = Command::new("ps")
            .args(["-o", "args=", "-p", &at.to_string()])
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&ps.stdout).trim().to_owned();
        if line.starts_with(word) {
            return Some(line);
        }
        at = parent_of(at)?;
    }
}

/// **Linux: each build is admitted by memory, and is a run.** Where team is
/// installed, `warm.sh build` starts `team run`, whose command is `warm.sh
/// build` again, under a name no other build has: `warm-`, its pid and the
/// second it began. Admitted, that starts the build as
/// `tools/scripts/bounded --run` inside its time bound.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_build_starts_through_team_run_as_a_run() {
    let build = "echo $$ >'{dir}/sleeper.pid'; exec sleep 600";
    let mut scene = Scene::start("admitted", build, &["sleeper.pid"]);
    let args = std::fs::read_to_string(scene.dir.join("team.args")).unwrap_or_default();
    let words: Vec<&str> = args.lines().collect();
    let name = words.get(2).copied().unwrap_or_default();
    let parts: Vec<&str> = name.split('-').collect();
    assert!(
        matches!(parts[..], ["warm", pid, second]
            if [pid, second].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))),
        "the build was not started through team run under a name of its own: {words:?}"
    );
    let script = scene.script().display().to_string();
    let build = build.replace("{dir}", &scene.dir.display().to_string());
    assert_eq!(
        words,
        [
            "run", "--name", name, "--needs", WARM_NEED, "--", "bash", &script, "build", &build
        ]
    );

    let bounded = format!("{}/tools/scripts/bounded", scene.dir.display());
    assert_eq!(
        above_running(scene.pid("sleeper.pid"), "timeout "),
        Some(format!(
            "timeout -k 2 1200 {bounded} --run -- bash -c {build}"
        )),
        "the admitted build is not a run inside its time bound"
    );
    assert!(scene.run("pause").status.success());
    scene.ended();
}

/// **Linux: an admitted build waits for a test run begun while it waited.**
/// `team run` can hold a build for minutes, and a test run started in the
/// checkout meanwhile would have its binaries relinked under it, so once
/// admitted `warm.sh build` reads the test runs again and waits for that one.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_an_admitted_build_waits_for_a_test_run_begun_meanwhile() {
    let mut scene = Scene::new("admission");
    let hold = scene.dir.join("team.hold");
    std::fs::write(&hold, "").unwrap();
    scene.spawn("echo $$ >'{dir}/sleeper.pid'; exec sleep 600");
    scene.wait_for(&["team.pid"]);

    let dir = scene.dir.clone();
    scene.fake_test_run(&dir);
    std::fs::remove_file(&hold).unwrap();
    let sleeper = scene.dir.join("sleeper.pid");
    let until = Instant::now() + SCENE_WAITS;
    while !read(&scene.dir.join("build.out")).contains("warm: waiting for the test run to end")
        && !sleeper.exists()
    {
        assert!(
            Instant::now() < until,
            "the admitted build neither waited nor started"
        );
        std::thread::sleep(BETWEEN_READS);
    }
    assert!(
        !sleeper.exists(),
        "the admitted build started beside the test run"
    );

    // The test run ends; the build starts.
    let mut run = scene.fakes.pop().unwrap();
    run.kill().unwrap();
    run.wait().unwrap();
    scene.wait_for(&["sleeper.pid"]);
    assert!(scene.run("pause").status.success());
    scene.ended();
}

/// **Linux: a pause stops a build still waiting for room.** The waiting `team
/// run` carries the build's variable, so the pause's sweep ends it, and
/// `warm.sh build` ends after it.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_pause_stops_a_build_waiting_for_admission() {
    let mut scene = Scene::new("waiting");
    std::fs::write(scene.dir.join("team.hold"), "").unwrap();
    scene.spawn("echo $$ >'{dir}/sleeper.pid'; exec sleep 600");
    scene.wait_for(&["team.pid"]);
    let waiting = scene.pid("team.pid");

    let pause = scene.run("pause");
    assert!(pause.status.success(), "{pause:?}");
    assert!(
        ends_within(waiting, REAPED_WITHIN),
        "the run waiting for room survived the pause"
    );
    scene.ended();
}

/// **Linux: a build is a run, so a program nextest starts in it runs.** nextest
/// starts each test binary through the runner, `tools/scripts/bounded`, even
/// to list its tests, and outside a run the runner refuses a start that names
/// nextest's run. Inside the build's run each start gets a leaf at the bound.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_start_nextest_makes_inside_a_build_runs() {
    let mut scene = Scene::start(
        "listing",
        "NEXTEST_RUN_ID=warm '{dir}/tools/scripts/bounded' true; echo $? >'{dir}/start.status'; \
         echo $$ >'{dir}/sleeper.pid'; exec sleep 600",
        // `start.status` is written before `sleeper.pid`, and holds no pid.
        &["sleeper.pid"],
    );
    assert_eq!(
        read(&scene.dir.join("start.status")).trim(),
        "0",
        "the runner refused or failed a start inside the build"
    );
    assert!(scene.run("pause").status.success());
    scene.ended();
}

/// Every bench is a measurement, and these examples are the ones that time
/// something; each `main` asks before it measures. A new bench that does not
/// fails here.
#[test]
fn every_measuring_main_asks_first() {
    let repo = repo();
    let call = "baud_bench::warm::refuse_while_warm();";
    let gpu_call = "baud_bench::warm::refuse_while_warm_on_gpu();";
    let mut files: Vec<PathBuf> = std::fs::read_dir(repo.join("crates/baud-bench/benches"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    files.sort();
    assert!(files.len() > 10, "{files:?}");
    for example in [
        "key-latency",
        "idle-cpu",
        "startup-bench",
        "shader-cache-bench",
    ] {
        files.push(repo.join(format!("crates/baud-bench/examples/{example}.rs")));
    }
    for file in &files {
        let text = read(file);
        let mains = text.matches("fn main()").count();
        assert!(mains > 0, "{}: no main", file.display());
        assert_eq!(
            text.matches(call).count() + text.matches(gpu_call).count(),
            mains,
            "{}: every main calls {call} or {gpu_call}",
            file.display()
        );
    }
    let multibench = read(&repo.join("tools/bench-others/multibench/src/main.rs"));
    assert!(multibench.contains("#[path = \"../../../../crates/baud-bench/src/warm.rs\"]"));
    assert_eq!(multibench.matches("warm::refuse_while_warm();").count(), 1);
}

/// The watcher's build is `test:unit`'s: one binding in devenv.nix, used by
/// both, so RUSTFLAGS and the profile cannot differ, and the watcher builds
/// from the root, where `CARGO_TARGET_DIR`'s relative `./target` is the
/// gate's.
#[test]
fn the_watcher_builds_what_the_gate_builds() {
    let repo = repo();
    let nix = read(&repo.join("devenv.nix"));
    let sh = read(&repo.join("tools/scripts/warm.sh"));

    let binding = nix
        .lines()
        .find_map(|l| l.trim().strip_prefix("unitBuild = \""))
        .and_then(|l| l.strip_suffix("\";"))
        .expect("devenv.nix binds unitBuild");
    for word in [
        "RUSTFLAGS='-D warnings'",
        "cargo nextest run",
        "--release",
        "${scope}",
    ] {
        assert!(binding.contains(word), "unitBuild lacks {word}: {binding}");
    }
    // nextest refuses `--no-fail-fast` beside `--no-run`, so the gate adds it.
    assert!(!binding.contains("--no-fail-fast"), "{binding}");

    let unit = nix
        .split_once("\"test:unit\" = {")
        .expect("devenv.nix has test:unit")
        .1;
    // Through `failed "unit"`, which names the task when its run fails, as one
    // run (`inRun`), in which each test binary gets the bound.
    let exec = unit
        .lines()
        .find_map(|l| l.trim().strip_prefix("exec = failed \"unit\" (inRun \""))
        .expect("test:unit has an exec, named through `failed`, as a run");
    assert!(
        exec.starts_with("${unitBuild} --no-fail-fast;"),
        "test:unit: {exec}"
    );

    // `warm-run` runs the watcher in the foreground. `devenv up` no longer
    // starts it: its processes are bacon and cargo-watch, each refusing to
    // start without `BAUD_WATCH`, the folder whose `.paused` the benches read.
    let processes = nix
        .split_once("processes = lib.mkIf (!config.devenv.isTesting) {")
        .expect("the processes are left out of devenv test, which starts them")
        .1
        .split_once("\n  };")
        .expect("the processes block ends")
        .0;
    assert!(!processes.contains("warm.exec"), "{processes}");
    for job in [
        "bacon.exec = noJob \"bacon\"",
        "cargo-watch.exec = noJob \"cargo-watch\"",
    ] {
        assert!(
            processes.contains(job),
            "processes lacks {job}: {processes}"
        );
    }
    let no_job = nix
        .split_once("noJob = name: ''")
        .expect("devenv.nix binds noJob")
        .1
        .split_once("'';")
        .expect("noJob ends")
        .0;
    for var in ["BAUD_WATCH_JOB", "BAUD_WATCH:-"] {
        assert!(
            no_job.contains(var),
            "noJob does not refuse without {var}: {no_job}"
        );
    }
    // cargo-watch watches the whole repository, and its walk never enters the
    // agents' sessions, devenv's state, git or a build folder: a `target/`
    // in the tree held its first walk past four minutes. A change during a run
    // queues one run after it (`--no-restart`); `--watch-when-idle` dropped it.
    assert!(
        processes.contains("cargo watch --no-restart -d 5 ${watchIgnores} -s"),
        "{processes}"
    );
    assert!(!processes.contains("--watch-when-idle"), "{processes}");
    assert!(
        !nix.contains("watchPaths"),
        "cargo-watch names no paths: it watches the repository"
    );
    assert!(!processes.contains(" -w "), "{processes}");
    let ignores = nix
        .split_once(
            "watchIgnores = lib.concatMapStringsSep \" \" (p: \"-i ${lib.escapeShellArg p}\") [",
        )
        .expect("devenv.nix binds watchIgnores")
        .1
        .split_once("];")
        .expect("watchIgnores ends")
        .0;
    let ignores: Vec<&str> = ignores
        .lines()
        .map(|l| l.trim().trim_matches('"'))
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(ignores, [".claude/", ".devenv*", ".git/", "target*"]);
    assert!(nix.contains("\n  scripts.warm-run.exec = watch;\n"));
    let bound = |name: &str| {
        nix.lines()
            .find_map(|l| l.trim().strip_prefix(name))
            .and_then(|l| l.strip_suffix(';'))
            .unwrap_or_else(|| panic!("devenv.nix binds {name}"))
            .to_owned()
    };
    assert_eq!(
        bound("watch = "),
        "\"exec bash \\\"$DEVENV_ROOT/tools/scripts/warm.sh\\\" watch ${lib.escapeShellArg warmBuild}\""
    );
    // The watcher builds what `test:unit` runs: the suite, the band reserve
    // test and on macOS the event rig, each with the gate's own string.
    assert_eq!(
        bound("warmBuild = "),
        "if isDarwin then \"${unitBuild} --no-run && ${rigBuild} --no-run && ${pinBuild} --no-run\" else \"${unitBuild} --no-run && ${pinBuild} --no-run\""
    );
    // ... and runs every row of it: with `BAUD_RIG_ROWS` set, which would
    // run only the rows it names, the step refuses.
    assert_eq!(
        bound("rigRun = "),
        r#"if isDarwin then " if [ -n \"\${BAUD_RIG_ROWS+set}\" ]; then echo 'test:unit: BAUD_RIG_ROWS is set, and the rig would run only the rows it names: the gate runs every row' >&2; c=1; else ${rigBuild}; c=$?; fi;" else " c=0;""#
    );
    let rig = bound("rigBuild = ");
    for word in [
        "RUSTFLAGS='-D warnings'",
        "cargo nextest run",
        "--cargo-profile release-probe",
        "--features effect-probe",
        "--test event_rig",
    ] {
        assert!(rig.contains(word), "rigBuild lacks {word}: {rig}");
    }
    assert!(
        exec.contains(
            "${rigRun} ${pinBuild}; d=$?; [ \\\"$a\\\" -eq 0 ] && [ \\\"$b\\\" -eq 0 ] && [ \\\"$c\\\" -eq 0 ] && [ \\\"$d\\\" -eq 0 ]"
        ),
        "test:unit runs the rig and the band reserve test, and fails on either: {exec}"
    );
    let pin = bound("pinBuild = ");
    for word in [
        "RUSTFLAGS='-D warnings'",
        "cargo nextest run",
        "--cargo-profile release-probe",
        "--features probe-band-pin,alloc",
        "--test band_reserve",
    ] {
        assert!(pin.contains(word), "pinBuild lacks {word}: {pin}");
    }

    assert!(nix.contains("CARGO_TARGET_DIR = \"./target\";"));
    let build = sh.split_once("\nbuild)\n").expect("warm.sh has build").1;
    assert!(
        build.contains("cd \"$root\" || exit 1"),
        "the build runs from the root"
    );
    assert_eq!(
        build.matches("-- bash -c \"$2\")").count(),
        2,
        "each start, Linux's and macOS's, runs BUILD itself"
    );
    assert!(
        build.contains(" \"${start[@]}\" &"),
        "the build is one of those starts"
    );
    for word in ["RUSTFLAGS", "CARGO_", "--release", "--profile"] {
        assert!(
            !sh.contains(word),
            "warm.sh names {word}, which only devenv.nix's strings may"
        );
    }

    // The time bound is nextest's, the gate's only one.
    let nextest = read(&repo.join(".config/nextest.toml"));
    assert!(nextest.contains("slow-timeout = { period = \"60s\", terminate-after = 20 }"));
    assert!(sh.contains("\ntimeout=1200\n"));
}

/// A fresh, empty folder for one test, under the system's temporary folder.
fn watch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("baud-watch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    dir
}

/// The watchers (bacon, cargo-watch) are not paused unless their folder holds
/// `.paused`. An idle watcher counts, with no job pid in the folder at all:
/// the next save starts a run halfway through the measurement, so a check of
/// a live pid would pass exactly the case that must refuse.
#[test]
fn an_unpaused_watch_folder_refuses_even_with_no_job_running() {
    let dir = watch_dir("unpaused");
    assert!(!dir.join("clippy.pid").exists() && !dir.join("test.pid").exists());
    let why = warm::watch_refusal(Some(&dir)).expect("an unpaused watcher refuses");
    assert!(why.contains("watch-pause.sh on"), "{why}");
    assert!(why.contains(&dir.display().to_string()), "{why}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_paused_watch_folder_lets_a_measurement_run() {
    let dir = watch_dir("paused");
    std::fs::write(dir.join(".paused"), "").expect("write .paused");
    assert_eq!(warm::watch_refusal(Some(&dir)), None);
    std::fs::remove_dir_all(&dir).ok();
}

/// With no `BAUD_WATCH` (another machine, CI) there is nothing to read.
#[test]
fn no_watch_folder_named_is_no_refusal() {
    assert_eq!(warm::watch_refusal(None), None);
}

/// The set a CPU list names.
fn cores(list: &str) -> CoreSet {
    warm::cpu_list(list).unwrap_or_else(|e| panic!("{list}: {e}"))
}

/// A CPU list reads as taskset and the kernel write it, and prints back the
/// same way.
#[test]
fn a_cpu_list_reads_as_the_kernel_writes_it() {
    let set = warm::cpu_list("0-3,8,10-11\n").expect("a list");
    let each: CoreSet = [0, 1, 2, 3, 8, 10, 11].map(Cpu).into_iter().collect();
    assert_eq!(set, each);
    assert_eq!(set.to_string(), "0-3,8,10-11");
    assert_eq!(
        warm::cpu_list("57").unwrap(),
        [Cpu(57)].into_iter().collect()
    );
    assert_eq!(cores("57,121").to_string(), "57,121");
    for bad in ["", "3-1", "a", "1,,2", "1-", "-4"] {
        assert!(warm::cpu_list(bad).is_err(), "{bad:?} read as a list");
    }
    // The affinity is the status file's `Cpus_allowed_list` line.
    let status =
        "Name:\tbench\nCpus_allowed:\t0300\nCpus_allowed_list:\t56-57\nMems_allowed_list:\t0\n";
    assert_eq!(warm::allowed(status).unwrap(), cores("56-57"));
    assert!(warm::allowed("Name:\tbench\n").is_err());
}

/// A measurement is pinned when its affinity leaves out an online CPU, and
/// its cores are then the online CPUs it may run on.
#[test]
fn a_measurement_is_pinned_when_its_affinity_leaves_out_an_online_cpu() {
    let online = cores("0-3");
    assert_eq!(warm::placement(&online, &online), Placement::Unpinned);
    assert_eq!(warm::placement(&cores("0-5"), &online), Placement::Unpinned);
    assert_eq!(
        warm::placement(&cores("2,5"), &online),
        Placement::Pinned(cores("2"))
    );
}

/// A core's SMT siblings share it, so they are the measurement's too; a
/// topology file that is absent or cannot be read is named, never passed.
#[test]
fn own_cores_take_their_smt_siblings() {
    let topology = |cpu: Cpu| match cpu {
        Cpu(57) => Read::Text("57,121\n".into()),
        Cpu(58) => Read::Text("58-59\n".into()),
        Cpu(60) => Read::Absent,
        _ => Read::Unreadable("Permission denied".into()),
    };
    assert_eq!(
        warm::siblings(&cores("57-58"), topology).unwrap(),
        cores("57-59,121")
    );
    let absent = warm::siblings(&cores("60"), topology).unwrap_err();
    assert!(
        absent.contains("/sys/devices/system/cpu/cpu60/topology/thread_siblings_list"),
        "{absent}"
    );
    let unreadable = warm::siblings(&cores("61"), topology).unwrap_err();
    assert!(unreadable.contains("cpu61/topology"), "{unreadable}");
    assert!(unreadable.contains("Permission denied"), "{unreadable}");
}

const STAT_BEFORE: &str = "\
cpu  1000 0 1000 8000 0 0 0 0 0 0
cpu0 100 0 100 800 0 0 0 0 0 0
cpu57 0 0 0 1000 0 0 0 0 0 0
cpu121 0 0 0 1000 0 0 0 0 0 0
cpu122 0 0 0 1000 0 0 0 0 0 0
intr 1 2 3
";

const STAT_AFTER: &str = "\
cpu  2000 0 1000 8000 0 0 0 0 0 0
cpu0 200 0 100 800 0 0 0 0 0 0
cpu57 90 0 8 1000 2 0 0 0 0 0
cpu121 4 0 0 1090 6 0 0 0 0 0
cpu122 0 0 0 1000 0 0 0 0 0 0
intr 4 5 6
";

/// Busy is the share of a core's ticks that are neither idle nor iowait
/// between two reads of /proc/stat, as the harness's quiet check counts it.
#[test]
fn busy_is_the_share_of_ticks_neither_idle_nor_iowait() {
    let max = BusyPct(5.0);
    // cpu57: 100 ticks, 2 of them iowait: 98%. cpu121: 100 ticks, 96 idle or
    // iowait: 4%, under the line. cpu122 did not tick: 0%. cpu0 is busy and
    // not the measurement's.
    assert_eq!(
        warm::busy(STAT_BEFORE, STAT_AFTER, &cores("57,121-122"), max).unwrap(),
        [Busy {
            cpu: Cpu(57),
            pct: BusyPct(98.0)
        }]
    );
    assert_eq!(
        warm::busy(STAT_BEFORE, STAT_AFTER, &cores("121"), BusyPct(4.0)).unwrap(),
        [Busy {
            cpu: Cpu(121),
            pct: BusyPct(4.0)
        }]
    );
    // A core neither read names is not known to be quiet.
    let missing = warm::busy(STAT_BEFORE, STAT_AFTER, &cores("57,64"), max).unwrap_err();
    assert!(missing.contains("cpu64"), "{missing}");
}

/// A pinned measurement that counts reads no load: beside a busy own core
/// it measures, where the same machine timed, or with no mode set, refuses.
#[test]
fn a_counting_measurement_reads_no_load_and_a_timed_one_does() {
    let busy = |mode: Option<&str>| {
        let mut fake = Fake::pinned();
        fake.file("/proc/stat", &[STAT_BEFORE, STAT_AFTER]);
        if let Some(mode) = mode {
            fake.vars.insert("BAUD_MEASURES".into(), mode.into());
        }
        fake
    };
    let fake = busy(Some("counts"));
    assert_eq!(warm::measures(&fake), Ok(warm::Measures::Counts));
    assert_eq!(fake.verdict(), Verdict::Counting);
    assert!(
        fake.slept.borrow().is_empty(),
        "a counting run samples nothing"
    );
    assert!(
        fake.read
            .borrow()
            .iter()
            .all(|p| p != Path::new("/proc/stat") && !p.starts_with("/sys/class/drm")),
        "{:?}",
        fake.read.borrow()
    );

    for mode in [Some("time"), None] {
        let fake = busy(mode);
        assert_eq!(warm::measures(&fake), Ok(warm::Measures::Time));
        let why = fake.refusal();
        assert!(why.contains("cpu57 98% busy"), "{mode:?}: {why}");
    }
}

/// A mode that is neither `time` nor `counts` refuses, naming it, pinned
/// or not.
#[test]
fn an_unknown_mode_refuses_naming_it() {
    for value in ["count", "Time", ""] {
        let mut fake = Fake::pinned();
        fake.vars.insert("BAUD_MEASURES".into(), value.into());
        let why = fake.refusal();
        assert!(why.contains(&format!("BAUD_MEASURES: `{value}`")), "{why}");
        fake.file("/proc/self/status", &["Cpus_allowed_list:\t0-127\n"]);
        let why = fake.refusal();
        assert!(
            why.contains(&format!("BAUD_MEASURES: `{value}`")),
            "unpinned: {why}"
        );
    }
}

/// A counting run gives no figure on the clock and a timed one does, and
/// the benches the counter gate runs print theirs through that choice.
#[test]
fn a_counting_run_prints_no_rate_and_a_timed_one_does() {
    let rate = || String::from("cat new: 512.0 MB/s");
    assert_eq!(warm::Measures::Counts.figure(rate), None);
    assert_eq!(warm::Measures::Time.figure(rate), Some(rate()));
    for bench in ["ingest2", "frame"] {
        let text = read(&repo().join(format!("crates/baud-bench/benches/{bench}.rs")));
        assert!(text.contains("refuse_while_counting("), "{bench}");
        assert!(text.contains("measures.figure("), "{bench}");
    }
}

/// The GPU refuses only when both reads are at or above the line: one busy
/// read is a frame the compositor drew.
#[test]
fn the_gpu_refuses_only_when_both_reads_are_busy() {
    let max = BusyPct(10.0);
    assert!(warm::gpu_busy([BusyPct(12.0), BusyPct(41.0)], max));
    assert!(warm::gpu_busy([BusyPct(10.0), BusyPct(10.0)], max));
    assert!(!warm::gpu_busy([BusyPct(12.0), BusyPct(6.0)], max));
    assert!(!warm::gpu_busy([BusyPct(6.0), BusyPct(12.0)], max));
    assert_eq!(warm::percent("37\n"), Ok(BusyPct(37.0)));
    assert!(warm::percent("busy").is_err());
}

/// A machine given as text: each file a queue of reads, the last repeated,
/// the DRM folder's entries one a line, the environment, and a log of what was read
/// and how long it slept.
struct Fake {
    files: RefCell<HashMap<PathBuf, VecDeque<Read>>>,
    drm: Read,
    vars: HashMap<String, String>,
    read: RefCell<Vec<PathBuf>>,
    slept: RefCell<Vec<Duration>>,
}

impl Fake {
    /// CPU 57 of 0-127, its sibling 121, the stat reads above and a card1
    /// whose GPU reads 4 then 6.
    fn pinned() -> Fake {
        let mut fake = Fake {
            files: RefCell::new(HashMap::new()),
            drm: Read::Text("card1\ncard1-DP-1\nrenderD128\nversion\n".into()),
            vars: HashMap::new(),
            read: RefCell::new(Vec::new()),
            slept: RefCell::new(Vec::new()),
        };
        fake.file("/proc/self/status", &["Cpus_allowed_list:\t57\n"]);
        fake.file("/sys/devices/system/cpu/online", &["0-127\n"]);
        fake.file(
            "/sys/devices/system/cpu/cpu57/topology/thread_siblings_list",
            &["57,121\n"],
        );
        fake.file("/proc/stat", &[STAT_BEFORE, STAT_BEFORE]);
        fake.file(GPU, &["4\n", "6\n"]);
        fake
    }

    fn file(&mut self, path: &str, reads: &[&str]) {
        self.set(
            path,
            reads.iter().map(|t| Read::Text((*t).into())).collect(),
        );
    }

    fn set(&mut self, path: &str, reads: VecDeque<Read>) {
        self.files.get_mut().insert(PathBuf::from(path), reads);
    }

    /// The verdict of a measurement that draws on the GPU.
    fn verdict(&self) -> Verdict {
        self.verdict_on(Load::CoresAndGpu)
    }

    fn verdict_on(&self, load: Load) -> Verdict {
        warm::on_own_cores(self, load)
    }

    fn refusal(&self) -> String {
        match self.verdict() {
            Verdict::Refused(why) => why,
            other => panic!("not refused: {other:?}"),
        }
    }
}

const GPU: &str = "/sys/class/drm/card1/device/gpu_busy_percent";

impl Machine for Fake {
    fn read(&self, path: &Path) -> Read {
        self.read.borrow_mut().push(path.to_path_buf());
        let mut files = self.files.borrow_mut();
        let Some(reads) = files.get_mut(path) else {
            return Read::Absent;
        };
        if reads.len() > 1 {
            reads.pop_front().unwrap()
        } else {
            reads.front().cloned().unwrap_or(Read::Absent)
        }
    }

    fn drm(&self) -> Read {
        self.drm.clone()
    }

    fn var(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }

    fn sleep(&self, how_long: Duration) {
        self.slept.borrow_mut().push(how_long);
    }
}

/// Pinned and quiet: load on other cores, a warm build anywhere, changes
/// nothing. It samples the CPUs for 500 ms and the GPU twice 100 ms apart.
#[test]
fn a_pinned_measurement_on_quiet_cores_runs_whatever_runs_elsewhere() {
    let mut fake = Fake::pinned();
    // cpu0 went from idle to fully busy; it is not the measurement's.
    fake.file(
        "/proc/stat",
        &[
            STAT_BEFORE,
            STAT_AFTER
                .replace("cpu57 90 0 8 1000 2", "cpu57 0 0 0 1100 0")
                .replace("cpu121 4 0 0 1090 6", "cpu121 0 0 0 1100 0")
                .as_str(),
        ],
    );
    assert_eq!(fake.verdict(), Verdict::Quiet);
    assert_eq!(
        *fake.slept.borrow(),
        [Duration::from_millis(500), Duration::from_millis(100)]
    );
    // Only card1's own device is read; a connector's is not a GPU.
    let read = fake.read.borrow();
    assert_eq!(
        read.iter()
            .filter(|p| p.ends_with("gpu_busy_percent"))
            .count(),
        2
    );
    assert!(
        read.iter()
            .all(|p| !p.starts_with("/sys/class/drm/card1-DP-1"))
    );
}

/// Load on an own core, or on its SMT sibling, refuses and names the core
/// and its busy percent.
#[test]
fn load_on_an_own_core_or_its_sibling_refuses_naming_it() {
    let mut fake = Fake::pinned();
    fake.file("/proc/stat", &[STAT_BEFORE, STAT_AFTER]);
    let why = fake.refusal();
    assert!(why.contains("cpu57 98% busy"), "{why}");
    assert!(!why.contains("cpu121"), "4% is under the line: {why}");
    assert!(!why.contains("cpu0 "), "{why}");

    let mut fake = Fake::pinned();
    fake.vars.insert("BAUD_QUIET_BUSY".into(), "3".into());
    fake.file(
        "/proc/stat",
        &[
            STAT_BEFORE,
            &STAT_AFTER.replace("cpu57 90 0 8 1000 2", "cpu57 0 0 0 1100 0"),
        ],
    );
    let why = fake.refusal();
    assert!(why.contains("cpu121 4% busy"), "the sibling: {why}");
    assert!(!why.contains("cpu57 "), "{why}");
}

/// A GPU busy on both reads refuses and names the card and its readings;
/// busy on one read does not.
#[test]
fn a_busy_gpu_refuses_naming_the_card() {
    let mut fake = Fake::pinned();
    fake.file(GPU, &["80\n", "91\n"]);
    let why = fake.refusal();
    assert!(why.contains("card1 80% then 91% busy"), "{why}");

    let mut fake = Fake::pinned();
    fake.file(GPU, &["91\n", "6\n"]);
    assert_eq!(fake.verdict(), Verdict::Quiet);

    let mut fake = Fake::pinned();
    fake.vars.insert("BAUD_QUIET_GPU_BUSY".into(), "10".into());
    fake.file(GPU, &["12\n", "41\n"]);
    let why = fake.refusal();
    assert!(why.contains("card1 12% then 41% busy"), "{why}");

    let mut fake = Fake::pinned();
    fake.vars.insert("BAUD_QUIET_GPU_BUSY".into(), "50".into());
    fake.file(GPU, &["41\n", "45\n"]);
    assert_eq!(fake.verdict(), Verdict::Quiet);
}

/// Absent and unreadable differ. No GPU file, or no DRM folder, is no GPU
/// check; a GPU file that exists and cannot be read refuses, and so does
/// any of the CPU files that cannot be read, each named.
#[test]
fn an_absent_gpu_is_no_check_and_an_unreadable_file_refuses() {
    let mut fake = Fake::pinned();
    fake.set(GPU, VecDeque::new());
    assert_eq!(fake.verdict(), Verdict::Quiet);
    assert_eq!(*fake.slept.borrow(), [Duration::from_millis(500)]);

    let mut fake = Fake::pinned();
    fake.drm = Read::Absent;
    assert_eq!(fake.verdict(), Verdict::Quiet);

    let mut fake = Fake::pinned();
    fake.drm = Read::Unreadable("Permission denied".into());
    let why = fake.refusal();
    assert!(why.contains("/sys/class/drm: Permission denied"), "{why}");

    let mut fake = Fake::pinned();
    fake.set(
        GPU,
        [Read::Unreadable("Device or resource busy".into())].into(),
    );
    let why = fake.refusal();
    assert!(
        why.contains(&format!("{GPU}: Device or resource busy")),
        "{why}"
    );

    let mut fake = Fake::pinned();
    fake.set(GPU, [Read::Text("80\n".into()), Read::Absent].into());
    let why = fake.refusal();
    assert!(why.contains(GPU), "a file gone by the second read: {why}");

    let mut fake = Fake::pinned();
    fake.file(GPU, &["80\n", "busy\n"]);
    let why = fake.refusal();
    assert!(why.contains(GPU), "{why}");

    for (path, gone) in [
        ("/proc/stat", Read::Unreadable("Permission denied".into())),
        ("/proc/stat", Read::Absent),
        (
            "/proc/self/status",
            Read::Unreadable("Permission denied".into()),
        ),
        ("/sys/devices/system/cpu/online", Read::Absent),
        (
            "/sys/devices/system/cpu/cpu57/topology/thread_siblings_list",
            Read::Unreadable("Permission denied".into()),
        ),
        (
            "/sys/devices/system/cpu/cpu57/topology/thread_siblings_list",
            Read::Absent,
        ),
    ] {
        let mut fake = Fake::pinned();
        fake.set(path, [gone.clone()].into());
        let why = fake.refusal();
        assert!(why.contains(path), "{path} {gone:?}: {why}");
    }
}

/// An unpinned measurement is not judged by its cores: it reads its
/// affinity and nothing else, and the warm-build tests decide.
#[test]
fn an_unpinned_measurement_reads_no_load() {
    let mut fake = Fake::pinned();
    fake.file("/proc/self/status", &["Cpus_allowed_list:\t0-127\n"]);
    fake.file("/proc/stat", &[STAT_BEFORE, STAT_AFTER]);
    fake.file(GPU, &["90\n"]);
    assert_eq!(fake.verdict(), Verdict::Unpinned);
    assert_eq!(
        *fake.read.borrow(),
        [
            PathBuf::from("/proc/self/status"),
            PathBuf::from("/sys/devices/system/cpu/online")
        ]
    );
    assert!(fake.slept.borrow().is_empty());
}

/// The lines and the sample come from the environment; a value that is not
/// a number refuses, naming the variable.
#[test]
fn the_lines_and_the_sample_come_from_the_environment() {
    let mut fake = Fake::pinned();
    fake.vars.insert("BAUD_QUIET_SAMPLE".into(), "200".into());
    fake.vars.insert("BAUD_QUIET_BUSY".into(), "99".into());
    fake.file("/proc/stat", &[STAT_BEFORE, STAT_AFTER]);
    assert_eq!(fake.verdict(), Verdict::Quiet);
    assert_eq!(fake.slept.borrow()[0], Duration::from_millis(200));

    for name in [
        "BAUD_QUIET_BUSY",
        "BAUD_QUIET_SAMPLE",
        "BAUD_QUIET_GPU_BUSY",
    ] {
        let mut fake = Fake::pinned();
        fake.vars.insert(name.into(), "five".into());
        let why = fake.refusal();
        assert!(why.contains(name) && why.contains("five"), "{why}");
    }
}

/// A measurement that does not draw reads its cores alone: a busy GPU, or
/// one that cannot be read, is not its load.
#[test]
fn a_cpu_only_measurement_reads_no_gpu() {
    let mut fake = Fake::pinned();
    fake.file(GPU, &["99\n"]);
    assert_eq!(fake.verdict_on(Load::Cores), Verdict::Quiet);
    assert_eq!(*fake.slept.borrow(), [Duration::from_millis(500)]);
    assert!(
        fake.read
            .borrow()
            .iter()
            .all(|p| !p.starts_with("/sys/class/drm")),
        "{:?}",
        fake.read.borrow()
    );

    let mut fake = Fake::pinned();
    fake.drm = Read::Unreadable("Permission denied".into());
    fake.vars
        .insert("BAUD_QUIET_GPU_BUSY".into(), "five".into());
    assert_eq!(fake.verdict_on(Load::Cores), Verdict::Quiet);

    // Its cores still decide.
    let mut fake = Fake::pinned();
    fake.file("/proc/stat", &[STAT_BEFORE, STAT_AFTER]);
    let why = match fake.verdict_on(Load::Cores) {
        Verdict::Refused(why) => why,
        other => panic!("not refused: {other:?}"),
    };
    assert!(why.contains("cpu57 98% busy"), "{why}");
    assert!(!why.contains("GPU"), "{why}");
}

/// The GPU line sits above what the compositor's idle reads: the lower of
/// two reads 100 ms apart reached 58 at most, so 60 then 58 measures and
/// 75 then 75 does not.
#[test]
fn the_gpu_line_sits_above_the_compositors_idle() {
    assert_eq!(warm::QUIET_GPU_BUSY_DEFAULT, BusyPct(75.0));
    let mut fake = Fake::pinned();
    fake.file(GPU, &["60\n", "58\n"]);
    assert_eq!(fake.verdict(), Verdict::Quiet);
    let mut fake = Fake::pinned();
    fake.file(GPU, &["75\n", "75\n"]);
    let why = fake.refusal();
    assert!(why.contains("card1 75% then 75% busy"), "{why}");
}

/// What marks a source as drawing on the GPU: a GPU crate it names by
/// path, or the host module that times the Metal shader caches through the
/// app it launches.
const GPU_USES: [&str; 7] = [
    "baud_present_vulkan",
    "baud_present_macos",
    "wgpu",
    "metal",
    "objc2_metal",
    "ash",
    "host::shader_cache",
];

/// Whether `source` starts a Rust path with `path`: `path::` with no
/// identifier character before it, so `hash::` is not `ash::`.
fn names_path(source: &str, path: &str) -> bool {
    let needle = format!("{path}::");
    source.match_indices(&needle).any(|(at, _)| {
        !source[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// Why a measuring source's guard does not fit what it draws on, or `None`:
/// one that names a GPU use calls the GPU guard and never the CPU-only one.
fn gpu_guard_fault(source: &str) -> Option<String> {
    let uses = GPU_USES.iter().find(|u| names_path(source, u))?;
    let cpu = source.matches("warm::refuse_while_warm();").count();
    let gpu = source.matches("warm::refuse_while_warm_on_gpu();").count();
    (gpu == 0 || cpu > 0).then(|| {
        format!(
            "it uses {uses} and calls refuse_while_warm_on_gpu {gpu} times and the CPU-only refuse_while_warm {cpu}"
        )
    })
}

/// Every bench and example that draws on the GPU asks about the GPU, and
/// none of them asks about its cores alone.
#[test]
fn every_measurement_that_draws_on_the_gpu_asks_about_the_gpu() {
    // The positive control: a planted source naming a device crate and
    // calling the CPU-only guard fails the check.
    let planted = "use baud_present_vulkan::Device;\nfn main() {\n    baud_bench::warm::refuse_while_warm();\n}\n";
    assert!(
        gpu_guard_fault(planted).is_some(),
        "the check passed a GPU source with the CPU-only guard"
    );
    let both = planted.replace(
        "fn main() {\n",
        "fn main() {\n    baud_bench::warm::refuse_while_warm_on_gpu();\n",
    );
    assert!(gpu_guard_fault(&both).is_some(), "both guards passed");
    let right = planted.replace("refuse_while_warm()", "refuse_while_warm_on_gpu()");
    assert_eq!(gpu_guard_fault(&right), None);
    assert_eq!(
        gpu_guard_fault(
            "use std::hash::Hash;\nfn main() {\n    baud_bench::warm::refuse_while_warm();\n}\n"
        ),
        None,
        "`hash::` is not `ash::`"
    );

    let repo = repo();
    let mut drawing = Vec::new();
    let mut faults = Vec::new();
    for dir in ["crates/baud-bench/benches", "crates/baud-bench/examples"] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(repo.join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "rs"))
            .collect();
        files.sort();
        for file in files {
            let text = read(&file);
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            if GPU_USES.iter().any(|u| names_path(&text, u)) {
                drawing.push(name.clone());
            }
            if let Some(fault) = gpu_guard_fault(&text) {
                faults.push(format!("{name}: {fault}"));
            }
        }
    }
    assert_eq!(faults, Vec::<String>::new());
    // On the tree too, the check finds what it must: the Metal frames and
    // the shader-cache launches.
    for known in ["frame_gpu.rs", "shader-cache-bench.rs"] {
        assert!(drawing.iter().any(|d| d == known), "{known}: {drawing:?}");
    }
    assert!(
        repo.join("crates/baud-bench/src/host/shader_cache.rs")
            .exists()
    );
}

/// This process's /proc/self/stat before a run, its command holding spaces
/// and parentheses, and after one that used 95 ticks of user time and 3 of
/// system time.
const SELF_BEFORE: &str =
    "4242 (ingest2 (x) y) R 1 4242 4242 0 -1 4194304 100 0 0 0 0 0 0 0 20 0 1 0 100 1000 10\n";
const SELF_AFTER: &str =
    "4242 (ingest2 (x) y) R 1 4242 4242 0 -1 4194304 100 0 0 0 95 3 0 0 20 0 1 0 100 1000 10\n";

/// This process's CPU time is its user and system ticks, counted after the
/// command, whatever the command holds.
#[test]
fn this_process_time_is_its_user_and_system_ticks() {
    assert_eq!(warm::self_ticks(SELF_BEFORE), Ok(Tick(0)));
    assert_eq!(warm::self_ticks(SELF_AFTER), Ok(Tick(98)));
    assert!(warm::self_ticks("4242 ingest2 R 1").is_err());
    assert!(warm::self_ticks("4242 (ingest2) R 1 2").is_err());
}

/// Others' load on the own cores is their busy ticks less this process's
/// own time, as a share of all their ticks: the bench keeps its own core
/// busy, so its cores' busy alone says nothing.
#[test]
fn others_load_is_the_cores_busy_less_this_process_time() {
    let own = cores("57");
    // cpu57 was busy 98 of 100 ticks, all of them this process's.
    let all_mine = [Tick(0), Tick(98)];
    assert_eq!(
        warm::others_busy(STAT_BEFORE, STAT_AFTER, &own, all_mine),
        Ok(BusyPct(0.0))
    );
    // Half of them: the other 48 were someone else's, less 3 of slack.
    assert_eq!(
        warm::others_busy(STAT_BEFORE, STAT_AFTER, &own, [Tick(0), Tick(50)]),
        Ok(BusyPct(45.0))
    );
    // Over two cores: 98 + 4 busy of 200, 90 of them this process's, less
    // 4 of slack.
    assert_eq!(
        warm::others_busy(
            STAT_BEFORE,
            STAT_AFTER,
            &cores("57,121"),
            [Tick(0), Tick(90)]
        ),
        Ok(BusyPct(4.0))
    );
    // More of this process's time than the cores show is no one else's.
    assert_eq!(
        warm::others_busy(STAT_BEFORE, STAT_AFTER, &own, [Tick(0), Tick(200)]),
        Ok(BusyPct(0.0))
    );
    assert!(warm::others_busy(STAT_BEFORE, STAT_AFTER, &cores("64"), all_mine).is_err());
}

/// The rest of the machine is every online CPU neither the run's own nor
/// their siblings, and a group's busy is its busy ticks over all of them.
#[test]
fn the_rest_of_the_machine_is_every_other_online_cpu() {
    let rest = warm::rest_of(&cores("0-127"), &cores("57"), &cores("121"));
    assert_eq!(rest.to_string(), "0-56,58-120,122-127");
    // cpu0 busy all of its 100 ticks, cpu122 never ticked.
    assert_eq!(
        warm::group_busy(STAT_BEFORE, STAT_AFTER, &cores("0,122")),
        Ok(Some(BusyPct(100.0)))
    );
    assert_eq!(
        warm::group_busy(STAT_BEFORE, STAT_AFTER, &cores("121")),
        Ok(Some(BusyPct(4.0)))
    );
    assert_eq!(
        warm::group_busy(STAT_BEFORE, STAT_AFTER, &CoreSet::default()),
        Ok(None)
    );
}

fn shares() -> Shares {
    Shares {
        own: cores("57"),
        others: BusyPct(4.0),
        siblings: Some(BusyPct(4.0)),
        rest: Some(BusyPct(100.0)),
        gpu: None,
        unresolved: None,
        over: Duration::from_secs(1),
    }
}

/// A run is void when others' load on its own cores, or its siblings',
/// reaches the line, or the GPU reaches its line; the rest of the machine
/// is recorded and never voids.
#[test]
fn a_run_is_void_when_its_cores_or_the_gpu_reach_the_line() {
    let (busy, gpu) = (BusyPct(5.0), BusyPct(75.0));
    assert_eq!(warm::void_reason(&shares(), busy, gpu), None);
    let others = Shares {
        others: BusyPct(5.0),
        ..shares()
    };
    let why = warm::void_reason(&others, busy, gpu).expect("others at the line");
    assert!(why.contains("others' load on own cores 57 was 5%"), "{why}");
    let siblings = Shares {
        siblings: Some(BusyPct(30.0)),
        ..shares()
    };
    let why = warm::void_reason(&siblings, busy, gpu).expect("siblings over");
    assert!(why.contains("siblings were 30% busy"), "{why}");
    let drawn = Shares {
        gpu: Some(BusyPct(80.0)),
        ..shares()
    };
    let why = warm::void_reason(&drawn, busy, gpu).expect("gpu over");
    assert!(why.contains("gpu was 80% busy"), "{why}");
    let idle = Shares {
        gpu: Some(BusyPct(58.0)),
        ..shares()
    };
    assert_eq!(warm::void_reason(&idle, busy, gpu), None);
}

/// The conditions print as one line.
#[test]
fn a_runs_conditions_print_as_one_line() {
    assert_eq!(
        shares().to_string(),
        "own cores 57 others 4%; siblings 4%; rest of the machine 100% busy"
    );
    let drawn = Shares {
        siblings: None,
        rest: None,
        gpu: Some(BusyPct(6.0)),
        ..shares()
    };
    assert_eq!(
        drawn.to_string(),
        "own cores 57 others 4%; siblings none; rest of the machine none busy; gpu 6%"
    );
}

/// The pinned fake on a machine whose /proc/stat names each CPU: cpu57 its
/// own, cpu121 its sibling, cpu0 and cpu122 the rest.
fn run_fake(self_after: &str) -> Fake {
    let mut fake = Fake::pinned();
    fake.file("/sys/devices/system/cpu/online", &["0,57,121-122\n"]);
    fake.file("/proc/stat", &[STAT_BEFORE, STAT_AFTER]);
    fake.file("/proc/self/stat", &[SELF_BEFORE, self_after]);
    fake
}

fn run(fake: &Fake, load: Load) -> Result<Conditions, Void> {
    warm::begin_on(fake, load).end_on(fake)
}

/// A pinned run whose own core someone else used is void; one that used it
/// alone records the conditions it ran in.
#[test]
fn a_pinned_run_is_void_when_load_arrives_mid_run() {
    let fake = run_fake(SELF_BEFORE);
    let Err(Void(why)) = run(&fake, Load::Cores) else {
        panic!("not void")
    };
    assert!(
        why.contains("others' load on own cores 57 was 95%"),
        "{why}"
    );

    let fake = run_fake(SELF_AFTER);
    let Ok(Conditions::Measured(shares)) = run(&fake, Load::Cores) else {
        panic!("not measured")
    };
    assert_eq!(shares.own, cores("57"));
    assert_eq!(shares.others, BusyPct(0.0));
    // cpu121's 4 busy ticks less its one of slack.
    assert_eq!(shares.siblings, Some(BusyPct(3.0)));
    assert_eq!(shares.rest, Some(BusyPct(100.0)));
    assert_eq!(shares.unresolved, None);
    assert_eq!(shares.gpu, None);
    assert!(
        fake.read
            .borrow()
            .iter()
            .all(|p| !p.starts_with("/sys/class/drm")),
        "a run that does not draw reads no GPU"
    );
}

/// A counting run reads nothing at its start or its end, never voids and
/// says it counted; the same run timed is void, and so is one whose mode
/// cannot be read.
#[test]
fn a_counting_run_never_voids() {
    let mut fake = run_fake(SELF_BEFORE);
    fake.vars.insert("BAUD_MEASURES".into(), "counts".into());
    assert_eq!(run(&fake, Load::Cores), Ok(Conditions::Counting));
    assert_eq!(run(&fake, Load::CoresAndGpu), Ok(Conditions::Counting));
    assert!(fake.read.borrow().is_empty(), "{:?}", fake.read.borrow());

    let fake = run_fake(SELF_BEFORE);
    assert!(
        run(&fake, Load::Cores).is_err(),
        "timed, the same run voids"
    );

    let mut fake = run_fake(SELF_BEFORE);
    fake.vars.insert("BAUD_MEASURES".into(), "both".into());
    let Err(Void(why)) = run(&fake, Load::Cores) else {
        panic!("not void")
    };
    assert!(why.contains("BAUD_MEASURES: `both`"), "{why}");
}

/// A run that draws reads the GPU at its end with the start's line.
#[test]
fn a_drawing_run_is_void_when_the_gpu_reaches_its_line() {
    let mut fake = run_fake(SELF_AFTER);
    fake.file(GPU, &["80\n", "91\n"]);
    let Err(Void(why)) = run(&fake, Load::CoresAndGpu) else {
        panic!("not void")
    };
    assert!(why.contains("gpu was 80% busy"), "{why}");

    let mut fake = run_fake(SELF_AFTER);
    fake.file(GPU, &["60\n", "58\n"]);
    let Ok(Conditions::Measured(shares)) = run(&fake, Load::CoresAndGpu) else {
        panic!("not measured")
    };
    assert_eq!(shares.gpu, Some(BusyPct(58.0)));
}

/// An unpinned run records its conditions and never voids: every online
/// CPU is its own, and the start's guard stands in.
#[test]
fn an_unpinned_run_records_and_never_voids() {
    let mut fake = run_fake(SELF_BEFORE);
    fake.file("/proc/self/status", &["Cpus_allowed_list:\t0,57,121-122\n"]);
    let Ok(Conditions::Measured(shares)) = run(&fake, Load::CoresAndGpu) else {
        panic!("not measured")
    };
    assert_eq!(shares.own, cores("0,57,121-122"));
    // 100 + 98 + 4 + 0 busy of 300, none of it this process's, less 6 of
    // slack.
    assert_eq!(shares.others.to_string(), "65%");
    assert_eq!((shares.siblings, shares.rest), (None, None));

    let mut fake = run_fake(SELF_AFTER);
    fake.file("/proc/self/status", &["Cpus_allowed_list:\t0,57,121-122\n"]);
    fake.set(
        "/proc/self/stat",
        [Read::Unreadable("Permission denied".into())].into(),
    );
    let Ok(Conditions::Unread(why)) = run(&fake, Load::Cores) else {
        panic!("not recorded as unread")
    };
    assert!(why.contains("/proc/self/stat: Permission denied"), "{why}");
}

/// What a pinned run cannot read, at its start or its end, voids it,
/// naming the file.
#[test]
fn a_pinned_run_that_cannot_read_its_conditions_is_void() {
    let mut fake = run_fake(SELF_AFTER);
    fake.set(
        "/proc/self/stat",
        [Read::Unreadable("Permission denied".into())].into(),
    );
    let Err(Void(why)) = run(&fake, Load::Cores) else {
        panic!("not void")
    };
    assert!(why.contains("/proc/self/stat: Permission denied"), "{why}");

    let mut fake = run_fake(SELF_AFTER);
    fake.set(
        "/proc/stat",
        [Read::Text(STAT_BEFORE.into()), Read::Absent].into(),
    );
    let Err(Void(why)) = run(&fake, Load::Cores) else {
        panic!("not void")
    };
    assert!(why.contains("/proc/stat: absent"), "{why}");

    let mut fake = run_fake(SELF_AFTER);
    fake.set(
        "/sys/devices/system/cpu/cpu57/topology/thread_siblings_list",
        [Read::Absent].into(),
    );
    let Err(Void(why)) = run(&fake, Load::Cores) else {
        panic!("not void")
    };
    assert!(why.contains("thread_siblings_list: absent"), "{why}");

    let mut fake = run_fake(SELF_AFTER);
    fake.set(
        GPU,
        [
            Read::Text("4\n".into()),
            Read::Unreadable("Device or resource busy".into()),
        ]
        .into(),
    );
    let Err(Void(why)) = run(&fake, Load::CoresAndGpu) else {
        panic!("not void")
    };
    assert!(why.contains(GPU), "{why}");
}

/// cpu57's /proc/stat line at a run's start, and after 2, 20 and 100 ticks
/// all busy.
const RUN_START: &str = "cpu57 0 0 0 0 0 0 0 0 0 0\n";
const RUN_2: &str = "cpu57 2 0 0 0 0 0 0 0 0 0\n";
const RUN_20: &str = "cpu57 20 0 0 0 0 0 0 0 0 0\n";
const RUN_100: &str = "cpu57 100 0 0 0 0 0 0 0 0 0\n";

/// A run of 2 ticks, one of them rounding, cannot resolve a 5% line: it
/// says so, and others' and siblings' load never void it. The GPU, a
/// percent read directly, still does.
#[test]
fn a_run_of_too_few_ticks_is_unresolved_and_never_voids() {
    let own = cores("57");
    let five = BusyPct(5.0);
    let unresolved = Unresolved {
        ticks: Tick(2),
        under: Tick(20),
    };
    assert_eq!(
        warm::unresolved(RUN_START, RUN_2, &own, five),
        Ok(Some(unresolved))
    );
    assert_eq!(
        warm::others_busy(RUN_START, RUN_2, &own, [Tick(0), Tick(1)]),
        Ok(BusyPct(0.0))
    );
    let short = Shares {
        others: BusyPct(50.0),
        siblings: Some(BusyPct(50.0)),
        unresolved: Some(unresolved),
        ..shares()
    };
    assert_eq!(warm::void_reason(&short, five, BusyPct(75.0)), None);
    assert_eq!(
        short.to_string(),
        "own cores 57 others unresolved (2 ticks, under 20); siblings 50%; rest of the machine 100% busy"
    );
    let drawn = Shares {
        gpu: Some(BusyPct(80.0)),
        ..short
    };
    let why = warm::void_reason(&drawn, five, BusyPct(75.0)).expect("the gpu still voids");
    assert!(
        why.contains("gpu was 80% busy") && !why.contains("others"),
        "{why}"
    );
}

/// Others' ticks within the slack, one a core and two for this process's
/// time, are rounding: 3 of 100 read 0%.
#[test]
fn others_within_the_slack_read_nothing() {
    let own = cores("57");
    assert_eq!(warm::slack(&own), Tick(3));
    assert_eq!(warm::slack(&cores("56-57")), Tick(4));
    assert_eq!(
        warm::others_busy(RUN_START, RUN_100, &own, [Tick(0), Tick(97)]),
        Ok(BusyPct(0.0))
    );
}

/// 30 ticks of others' load in a 100-tick run are 27 past the slack, and
/// void it at 5%.
#[test]
fn others_past_the_slack_void_a_resolved_run() {
    let own = cores("57");
    let five = BusyPct(5.0);
    let others = warm::others_busy(RUN_START, RUN_100, &own, [Tick(0), Tick(70)]).unwrap();
    assert_eq!(others, BusyPct(27.0));
    let unresolved = warm::unresolved(RUN_START, RUN_100, &own, five).unwrap();
    assert_eq!(unresolved, None);
    let run = Shares {
        others,
        unresolved,
        ..shares()
    };
    let why = warm::void_reason(&run, five, BusyPct(75.0)).expect("void at 27%");
    assert!(
        why.contains("others' load on own cores 57 was 27%"),
        "{why}"
    );
}

/// A run of exactly the resolution's ticks a core is resolved: 20 at 5%.
#[test]
fn a_run_of_exactly_the_resolution_is_resolved() {
    assert_eq!(warm::resolution(BusyPct(5.0)), Tick(20));
    assert_eq!(warm::resolution(BusyPct(3.0)), Tick(34));
    assert_eq!(
        warm::unresolved(RUN_START, RUN_20, &cores("57"), BusyPct(5.0)),
        Ok(None)
    );
}
