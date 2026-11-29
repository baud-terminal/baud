//! **Real programs under the app's pointer**: vim, less, a shell, zellij
//! and herdr run in a pty, their output fed through `reads::feed` -- the
//! `reads::paced` both drivers call, with no delay held -- between the
//! seat's `before_read` and `after_read`, as the Linux driver's read is,
//! and the pointer driven through the Linux driver's seat
//! (`Seat::input`, and `Seat::input_beside` with the scrollbar's thumb),
//! the macOS driver's order, with every byte it sends and every answer the
//! core owes written back to the child. What is asserted is what the child
//! did, read off the screen -- the cell vim's cursor moved to, the line a
//! pager or a multiplexer's pane scrolled to -- and what the app did: the
//! window over the history, the text a copy takes, the thumb drawn.
//!
//! **Each program is optional.** One that is not installed is skipped with
//! the reason printed, so the suite passes on a machine without it; each
//! runs with its home, its configuration, its state and its sockets in a
//! directory of its own, made for the test and removed after it, so no
//! user's configuration reaches it and nothing it writes outlives it.
//!
//! **Waited on, never slept.** Every step waits for the screen to say what
//! the step did, with `poll` on the master, to a deadline that fails the
//! test with the screen dumped -- a wait for a condition, so a slow machine
//! takes longer and does not read differently.

use crate::child_env::{ChildEnv, EnvName};
use crate::gesture::Pressed;
use crate::seat::{Geometry, Input, Owed, Seat};
use baud_core::{Modifiers, MouseTracking, Owned, Term};
use baud_domain::EventMillis as Ms;
use baud_domain::{Col, Row, WinSize};
use baud_font::Px;
use std::ffi::OsString;
use std::os::fd::IntoRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The grid every program runs on, and the ten-pixel cells a point is
/// mapped through.
const WS: WinSize = WinSize {
    ws_col: 80,
    ws_row: 24,
};
const G: Geometry = Geometry {
    pad: (Px::of(0), Px::of(0)),
    cell: (10.0, 10.0),
    grid: crate::width::Grid { cols: 80, rows: 24 },
    scale: 1.0,
};

/// How long a step may take before the test fails: long, because it is a
/// bound on a wait for the screen, not a time anything sleeps.
const DEADLINE: Duration = Duration::from_secs(30);

const MS: Duration = Duration::from_millis(1);

/// A cell, `(row, col)` from indices.
macro_rules! cell {
    ($row:expr, $col:expr) => {
        (Row::from_index($row), Col::at_index($col))
    };
}

/// `name` on `PATH`, or `None`, said: the test that needed it is skipped.
pub(crate) fn found(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let hit = std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file());
    if hit.is_none() {
        eprintln!("skipped: {name} is not installed");
    }
    hit
}

/// **A directory of the test's own**, under the system's temporary
/// directory and short enough for a socket path in it, removed on drop.
/// `env` as the `execve` strings a pty child takes.
fn envp(env: &ChildEnv) -> Vec<std::ffi::CString> {
    let pairs = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned()));
    crate::pty::child_env(pairs.collect(), None)
}

pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("bp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["h", "c", "d", "s", "k", "r", "t"] {
            std::fs::create_dir_all(dir.join(sub)).expect("scratch");
        }
        Scratch(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// The environment a child is handed: `PATH` kept, and home, the XDG
    /// directories and `TMPDIR` all in here, so a program's configuration,
    /// state, caches and sockets are the test's.
    /// A name in `extra` that is set already is refused: a test that
    /// means another value for one says so with [`ChildEnv::set`].
    pub(crate) fn env(&self, extra: &[(&str, &str)]) -> ChildEnv {
        let at = |s: &str| self.0.join(s).into_os_string();
        let fixed = [
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("HOME", at("h")),
            ("XDG_CONFIG_HOME", at("c")),
            ("XDG_DATA_HOME", at("d")),
            ("XDG_STATE_HOME", at("s")),
            ("XDG_CACHE_HOME", at("k")),
            ("XDG_RUNTIME_DIR", at("r")),
            ("TMPDIR", at("t")),
            ("LANG", "en_US.UTF-8".into()),
        ];
        let mut env = ChildEnv::new();
        let extra = extra.iter().map(|(k, v)| (*k, OsString::from(v)));
        for (k, v) in fixed.into_iter().chain(extra) {
            let name = EnvName::of(std::ffi::OsStr::new(k)).expect("an environment name");
            env.insert(name, v)
                .unwrap_or_else(|t| panic!("the scratch environment: {t}"));
        }
        env
    }

    /// A file of 99 numbered lines, `line 01` to `line 99`, for a program
    /// to show.
    pub(crate) fn numbered(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        let text: String = (1..=99).map(|i| format!("line {i:02}\n")).collect();
        std::fs::write(&p, text).expect("numbered");
        p
    }
}

/// **A name the scratch home sets is not given twice**: an extra `HOME`
/// is refused, not handed to a child as a second entry that one reader
/// takes and another passes over.
#[test]
fn a_name_given_twice_is_refused() {
    let dir = Scratch::new("twice");
    let twice = std::panic::catch_unwind(|| dir.env(&[("HOME", "/elsewhere")]));
    assert!(twice.is_err(), "HOME given twice made one environment");
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// **A program on a pty and the app's side of it**: the terminal its
/// output is read into, the seat the pointer goes through, and every byte
/// the seat sent, kept for the report a test reads.
pub(crate) struct Under<'t, 's> {
    pub(crate) term: &'t mut Term<'s>,
    pub(crate) seat: Seat,
    /// The child this harness forked, the one its drop waits for.
    pid: core::ffi::c_int,
    master: crate::sys::Fd,
    pub(crate) sent: Vec<u8>,
    /// Every byte written to the child: the seat's, the core's answers and
    /// the keys typed, in order.
    pub(crate) wrote: Vec<u8>,
    /// How many writes the kernel took only part of at once, the rest
    /// written after it made room: what darkens CS in a film's lights.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) shorts: Shorts,
    /// The pointer's clock, for the stamps a click is counted by.
    clock: Duration,
    /// What a point is mapped through.
    geometry: Geometry,
    /// Which of the core's answers never reach the child: none, but
    /// where a test asks for a terminal that answers no kitty query.
    pub(crate) withheld: Withheld,
}

/// **Which of the core's answers a test keeps from the child.**
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Withheld {
    /// Every answer goes, as the app sends it.
    Nothing,
    /// Every kitty graphics answer, `APC G ... ST`, is dropped: a terminal
    /// that answers no kitty query.
    KittyAnswers,
}

impl Withheld {
    /// `b` with what is withheld taken out.
    fn strip(self, b: Vec<u8>) -> Vec<u8> {
        if self == Withheld::Nothing {
            return b;
        }
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i..].starts_with(b"\x1b_G") {
                match b[i..].windows(2).position(|w| w == b"\x1b\\") {
                    Some(end) => {
                        i += end + 2;
                        continue;
                    }
                    None => break,
                }
            }
            out.push(b[i]);
            i += 1;
        }
        out
    }
}

/// **How many writes the kernel took only part of at once**, counted up
/// from none: what darkens CS in a film's lights.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct Shorts(u64);

impl Shorts {
    pub(crate) const NONE: Shorts = Shorts(0);

    /// One more.
    pub(crate) const fn next(self) -> Shorts {
        Shorts(self.0.saturating_add(1))
    }
}

/// Whether a read left the core an answer of its own to send.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Answered {
    Bytes,
    Nothing,
}

/// What one wait on the child's side of the pty found.
pub(crate) enum Heard {
    Bytes(Vec<u8>),
    /// Nothing by the wait's end.
    Quiet,
    /// The child's side closed: it has exited, and so has every process
    /// that held its terminal.
    Closed,
}

impl<'t, 's> Under<'t, 's> {
    /// `cmd` forked under `/bin/sh -c` on a pty of the grid, in `env`.
    pub(crate) fn start(term: &'t mut Term<'s>, cmd: &str, env: ChildEnv) -> Under<'t, 's> {
        let ws = crate::pty::text_area(&WS, Px::of(10), Px::of(10));
        Under::start_on(term, cmd, env, ws, G)
    }

    /// [`Under::start`] on a pty of `ws`, its points mapped through
    /// `geometry`: a grid and a cell of the caller's.
    pub(crate) fn start_on(
        term: &'t mut Term<'s>,
        cmd: &str,
        env: ChildEnv,
        ws: crate::sys::Winsize,
        geometry: Geometry,
    ) -> Under<'t, 's> {
        let env = envp(&env);
        let (pid, master) =
            crate::pty::Pty::fork_child(ws, Some(cmd.into()), env).expect("forkpty");
        Under {
            term,
            seat: Seat::new(),
            pid,
            master: master.into_raw_fd(),
            sent: Vec::new(),
            wrote: Vec::new(),
            shorts: Shorts::NONE,
            clock: Duration::from_secs(1),
            geometry,
            withheld: Withheld::Nothing,
        }
    }

    /// **baud's login shell on a pty of `ws`**, in `dir` with the shell
    /// integration on and `parent` as baud's environment, its points
    /// mapped through `geometry` (`Pty::fork_shell`).
    #[cfg(target_os = "macos")]
    pub(crate) fn start_shell(
        term: &'t mut Term<'s>,
        parent: Vec<(OsString, OsString)>,
        dir: &std::path::Path,
        ws: crate::sys::Winsize,
        geometry: Geometry,
    ) -> Under<'t, 's> {
        let (pid, master) = crate::pty::Pty::fork_shell(ws, parent, dir).expect("forkpty");
        Under {
            term,
            seat: Seat::new(),
            pid,
            master: master.into_raw_fd(),
            sent: Vec::new(),
            wrote: Vec::new(),
            shorts: Shorts::NONE,
            clock: Duration::from_secs(1),
            geometry,
            withheld: Withheld::Nothing,
        }
    }

    /// The pty's master, which the link layer samples the foreground
    /// group on (`film/tap.rs`).
    #[cfg(target_os = "macos")]
    pub(crate) fn master(&self) -> crate::sys::Fd {
        self.master
    }

    /// The child this harness forked: the shell, for the lights' reads.
    #[cfg(target_os = "macos")]
    pub(crate) fn pid(&self) -> crate::sys::Pid {
        self.pid
    }

    /// Bytes to the child, all of them.
    fn send(&mut self, mut b: &[u8]) {
        self.wrote.extend_from_slice(b);
        while !b.is_empty() {
            // SAFETY: an open descriptor and a buffer valid for its length.
            let n = unsafe { crate::sys::write(self.master, b.as_ptr().cast(), b.len()) };
            let n = usize::try_from(n).expect("the child's pty takes the write");
            if n < b.len() {
                self.shorts = self.shorts.next();
            }
            b = &b[n..];
        }
    }

    /// The answers the core owes, to the child: whether there were any.
    fn answer(&mut self) -> Answered {
        let reply = self.withheld.strip(self.term.reply().to_vec());
        self.term.clear_reply();
        self.send(&reply);
        match reply.is_empty() {
            true => Answered::Nothing,
            false => Answered::Bytes,
        }
    }

    /// One wait on the master of up to `ms`, and what it read fed as the
    /// module's doc says; whether anything arrived.
    fn pump(&mut self, wait: Duration) -> bool {
        match self.read(wait) {
            Heard::Bytes(b) => {
                self.take(&b);
                true
            }
            Heard::Quiet | Heard::Closed => false,
        }
    }

    /// **One wait on the master of up to `wait`**, and what it read, not
    /// yet fed.
    pub(crate) fn read(&mut self, wait: Duration) -> Heard {
        let ms = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
        let mut fd = crate::sys::PollFd {
            fd: self.master,
            events: crate::sys::POLLIN,
            revents: 0,
        };
        // SAFETY: one live `PollFd`.
        let ready = unsafe { crate::sys::poll(&mut fd, 1, ms) };
        if ready <= 0 {
            return Heard::Quiet;
        }
        let mut buf = vec![0u8; 1 << 16];
        // SAFETY: an open descriptor and a buffer valid for its length.
        let n = unsafe { crate::sys::read(self.master, buf.as_mut_ptr().cast(), buf.len()) };
        // Ready and nothing to read, or the error a master reads once the
        // last holder of the child's side has closed it (`EIO`).
        match usize::try_from(n) {
            Ok(n) if n > 0 => {
                buf.truncate(n);
                Heard::Bytes(buf)
            }
            _ => Heard::Closed,
        }
    }

    /// **A read fed as the module's doc says**, between the seat's
    /// `before_read` and `after_read`, and every answer it owed written to
    /// the child: whether the core queued one of its own, which AA shows.
    pub(crate) fn take(&mut self, read: &[u8]) -> Answered {
        self.take_parts(read, ()).0
    }

    /// [`Under::take`] with the read's `tag`, and each part's as the read
    /// was fed in parts (`reads::feed_parts`): what the film's tap files.
    pub(crate) fn take_parts<T: crate::reads::Part>(
        &mut self,
        read: &[u8],
        tag: T,
    ) -> (Answered, Vec<T>) {
        let mut out = Vec::new();
        let before = self.seat.before_read(self.term);
        let parts = crate::reads::feed_parts(
            self.term,
            [(read, tag)],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let rec = self.term.take_record();
        self.seat.after_read(self.term, before, Some(&rec));
        let out = self.withheld.strip(out);
        self.send(&out);
        let answered = match (out.is_empty(), self.answer()) {
            (true, Answered::Nothing) => Answered::Nothing,
            _ => Answered::Bytes,
        };
        (answered, parts)
    }

    /// **One step of a kitty picture's decode** (`reads::decode_step`), as
    /// the Linux loop takes one a turn, and the answer it owed to the
    /// child: whether more is left to decode.
    pub(crate) fn decode(&mut self) -> baud_domain::DecodeProgress {
        let (progress, _) = crate::reads::decode_step(self.term);
        let _ = self.answer();
        progress
    }

    /// **Waits until `done` holds of the terminal and the seat**, reading
    /// the child meanwhile; fails with the screen when the deadline passes.
    pub(crate) fn until(&mut self, what: &str, done: impl Fn(&Term<'_>, &Seat) -> bool) {
        let end = Instant::now() + DEADLINE;
        while !done(self.term, &self.seat) {
            assert!(
                Instant::now() < end,
                "{what}: not by the deadline; the screen:\n{}",
                screen(self.term).join("\n")
            );
            self.pump(MS * 50);
        }
    }

    /// Reads until the child has been quiet for `ms`: what a test does
    /// before it asserts that something did *not* happen.
    pub(crate) fn settle(&mut self, quiet: Duration) {
        while self.pump(quiet) {}
    }

    /// Keystrokes, as typed.
    pub(crate) fn typed(&mut self, b: &[u8]) {
        self.send(b);
    }

    /// One pointer input through the seat, at the next millisecond stamp;
    /// what it sent goes to the child and into [`Under::sent`].
    pub(crate) fn input(&mut self, e: Input, mods: Modifiers) -> Owed {
        let mut out = Vec::new();
        let owed = self.seat.input(self.term, e, mods, self.geometry, |b| {
            out.extend_from_slice(b)
        });
        self.sent.extend_from_slice(&out);
        self.send(&out);
        let reply = self.term.reply().to_vec();
        self.sent.extend_from_slice(&reply);
        self.answer();
        owed
    }

    /// The pointer moved to the middle of `(row, col)`.
    pub(crate) fn at(&mut self, (row, col): (Row, Col), mods: Modifiers) -> Owed {
        let mid = |i: usize| i as f64 * 10.0 + 5.0;
        let (x, y) = (mid(col.index()), mid(row.index()));
        self.input(Input::Moved(x, y), mods)
    }

    fn stamp(&mut self) -> Ms {
        self.clock += MS * 400;
        Ms::of_millis(u32::try_from(self.clock.as_millis()).unwrap_or(u32::MAX))
    }

    pub(crate) fn press(&mut self, button: Pressed, mods: Modifiers) -> Owed {
        let time = self.stamp();
        self.input(Input::Pressed { button, time }, mods)
    }

    pub(crate) fn release(&mut self, button: Pressed, mods: Modifiers) -> Owed {
        let time = self.stamp();
        self.input(Input::Released { button, time }, mods)
    }

    /// A left click at `(row, col)`.
    pub(crate) fn click(&mut self, at: (Row, Col), mods: Modifiers) -> Owed {
        self.at(at, mods);
        self.press(Pressed::Left, mods);
        self.release(Pressed::Left, mods)
    }

    /// The bytes the seat has sent since the last take.
    pub(crate) fn take_sent(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.sent)
    }
}

impl Drop for Under<'_, '_> {
    fn drop(&mut self) {
        // SAFETY: the master this harness opened, closed once: the child's
        // session hears the hangup.
        drop(unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(self.master) });
        // And the child is waited for, so the test ends with no program of
        // its own still running: the hangup ends it. Its pid and no other:
        // a wait for any child would take one another test in this process
        // started, and that test's wait would fail. **To the deadline**: a
        // child that did not hear the hangup -- another process holds its
        // terminal's master -- is killed and the test fails, where an
        // unbounded wait held the test for as long as the other ran.
        let pid = self.pid;
        let (ended, heard) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let mut status = 0;
            // SAFETY: a live out-pointer and the pid this harness forked.
            unsafe { crate::sys::waitpid(pid, &mut status, 0) };
            let _ = ended.send(());
        });
        let hung_up = heard.recv_timeout(DEADLINE).is_ok();
        if !hung_up {
            // SAFETY: the pid this harness forked, not yet reaped: the
            // waiter above has not returned.
            unsafe { crate::sys::kill(pid, crate::sys::SIGKILL) };
        }
        let _ = waiter.join();
        assert!(
            hung_up || std::thread::panicking(),
            "the child did not end on its terminal's hangup by the deadline"
        );
    }
}

/// The live screen's rows as text, blanks as spaces, trailing ones cut.
pub(crate) fn screen(t: &Term<'_>) -> Vec<String> {
    let v = t.window();
    (0..v.rows().index())
        .map(|y| row_text(t, v.row(Row::from_index(y))))
        .collect()
}

/// **What a frame shows as text**: [`screen`]'s rows, then the status
/// line's when the program keeps one (DECSSDT), which is drawn below them.
pub(crate) fn shown(t: &Term<'_>) -> Vec<String> {
    let mut rows = screen(t);
    rows.extend(t.status_line().map(|s| row_text(t, s.cells)));
    rows
}

/// A row's text: each cell's base, read through the cluster store, and the
/// codepoints attached to it; a cell with none, a wide character's tail
/// among them, a space.
fn row_text(t: &Term<'_>, cells: &[baud_domain::PackedCell]) -> String {
    cells
        .iter()
        .flat_map(|c| {
            let base = t.base_of(*c).as_codepoint().map(|cp| cp.value());
            std::iter::once(base.and_then(char::from_u32).unwrap_or(' '))
                .chain(t.cluster_marks(*c).filter_map(char::from_u32))
        })
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// **The screen's text holds a cluster whole**: a pointed Hebrew word,
/// each letter with its points, and a Hindi conjunct come back from
/// [`screen`] as they were written, not as blanks where a cell holds more
/// than one codepoint. The control: plain ASCII after them is as written.
/// Perturbation: read only a cell's own codepoint and the word is blanks.
#[test]
fn the_screen_text_holds_a_cluster_whole() {
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let line = "בּוֹד प्र ok";
    crate::reads::feed(
        &mut t,
        [line.as_bytes()],
        |_| {},
        |_| {},
        &mut crate::hostlog::NoLog,
    );
    assert!(
        screen(&t)[0].ends_with(" ok"),
        "the control: {:?}",
        screen(&t)[0]
    );
    assert_eq!(screen(&t)[0], line);
}

const NONE: Modifiers = Modifiers::NONE;

/// A child spawned beside a harness, its master closed and the child
/// killed and reaped on drop, the test passing or not.
struct Beside(core::ffi::c_int, crate::sys::Fd);

impl Drop for Beside {
    fn drop(&mut self) {
        // SAFETY: the master and the child this test spawned, each closed,
        // killed and reaped once, here.
        unsafe {
            drop(<std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(self.1));
            crate::sys::kill(self.0, crate::sys::SIGKILL);
            crate::sys::waitpid(self.0, std::ptr::null_mut(), 0);
        }
    }
}

/// **A harness's drop ends beside a terminal opened in its spawn's
/// window**: the vim tests' deadlock, at the harness. While A's terminal
/// is open (`pty::set_opened`), B spawns `cat`; A's drop closes A's
/// master and A's `cat` ends on the hangup, B's still running. When B's
/// child held A's master, the drop waited on A for as long as B ran, and
/// with no deadline: two tests hung 18 minutes and two vim tests 29. The
/// drop now fails the test at the deadline.
#[test]
fn a_harness_drop_ends_beside_a_terminal_opened_in_its_spawn() {
    let dir = Scratch::new("ub");
    let env = dir.env(&[]);
    let b: std::rc::Rc<std::cell::Cell<Option<(core::ffi::c_int, std::os::fd::OwnedFd)>>> =
        std::rc::Rc::default();
    let into = std::rc::Rc::clone(&b);
    let b_env = envp(&env);
    crate::pty::set_opened(Some(Box::new(move |_, _| {
        let ws = crate::pty::text_area(&WS, Px::of(10), Px::of(10));
        into.set(crate::pty::Pty::fork_child(
            ws,
            Some("exec cat".into()),
            b_env.clone(),
        ));
    })));
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let u = Under::start(&mut t, "exec cat", env);
    crate::pty::set_opened(None);
    let (b_pid, b_master) = b.take().expect("B, spawned in A's window");
    let _b = Beside(b_pid, b_master.into_raw_fd());
    drop(u);
}

/// **The harness waits for its own child and for no other**: libtest runs
/// the tests as threads of one process, so a harness that waited for any
/// child would take a child another test started. A child of the test's
/// own, which exits before a harness starts, is still the test's to wait
/// for once the harness has ended, with its exit status.
#[test]
fn the_harness_waits_for_its_own_child_alone() {
    let mut other = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 3"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("a child of the test's own");
    let mut out = Vec::new();
    let mut pipe = other.stdout.take().expect("its output");
    std::io::Read::read_to_end(&mut pipe, &mut out).expect("its output ends as it exits");
    let dir = Scratch::new("wo");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = Under::start(&mut t, "printf ready; exec cat", dir.env(&[]));
    u.until("the harness's child", |t, _| screen(t)[0] == "ready");
    drop(u);
    let status = other
        .wait()
        .expect("the test's own child, still to wait for");
    assert_eq!(status.code(), Some(3));
}

/// vim on `file` with the mouse on, no user configuration and no viminfo,
/// and `more` arguments.
fn vim_on(file: &Path, more: &str) -> String {
    format!(
        "exec vim -u NONE -i NONE -N -n -c 'set mouse=a showmode' {more} {}",
        file.display()
    )
}

/// **A click in vim moves vim's cursor to the clicked cell**, in SGR's
/// reports and in X10's: vim turns the mouse on under `mouse=a`, the seat
/// sends the press and the release to it at the cell the pointer is over,
/// in the encoding vim's `ttymouse` asked for, and vim's cursor lands
/// there -- row 5 col 2, then row 12 col 4. vim asks for SGR whatever
/// `ttymouse` says where the terminfo's `XM` names `?1006`, and once
/// baud's `DA2` answer names an xterm that has it, so the X10 run clears
/// both (`t_XM`, `t_RV`) and vim asks for `?1000` alone.
#[test]
fn a_click_in_vim_moves_its_cursor_to_the_cell() {
    let Some(_) = found("vim") else { return };
    for (ttymouse, press) in [("xterm", &b"\x1b[M #&"[..]), ("sgr", b"\x1b[<0;3;6M")] {
        let dir = Scratch::new("vc");
        let file = dir.numbered("n.txt");
        let mut owned = Owned::new(&WS);
        let mut t = Term::new(owned.storage(), &WS);
        let rv = match ttymouse {
            "xterm" => "--cmd 'set t_RV= t_XM='",
            _ => "",
        };
        let cmd = vim_on(&file, &format!("{rv} -c 'set ttymouse={ttymouse}'"));
        let mut u = Under::start(&mut t, &cmd, dir.env(&[]));
        u.until("vim shows the file with the mouse on", |t, _| {
            screen(t)[0] == "line 01" && t.mouse_tracking() != MouseTracking::Off
        });
        u.click(cell!(5, 2), NONE);
        let sent = u.take_sent();
        assert!(
            sent.starts_with(press),
            "{ttymouse}: the press at row 5 col 2: {:?}",
            String::from_utf8_lossy(&sent)
        );
        u.until(&format!("{ttymouse}: vim's cursor at the click"), |t, _| {
            t.cursor() == cell!(5, 2)
        });
        u.click(cell!(12, 4), NONE);
        u.until(&format!("{ttymouse}: and at the next"), |t, _| {
            t.cursor() == cell!(12, 4)
        });
    }
}

/// **A program's mouse mode is gone once its exit runs, and motion at the
/// prompt after it reaches no one**: a program turns any-event tracking on
/// (`?1003`), then exits as mpv 0.41.0 does -- its delete left open,
/// `ESC _ G a = d ;`, then the cursor shown, `?1003` off and the primary
/// back, which by default the `ESC` of the resets lets run -- and a
/// shell's prompt returns with its `OSC 133` marks. A move of the pointer
/// there sends nothing to the child. The control: before the exit, the
/// same move is reported.
#[test]
fn after_a_program_exits_motion_at_the_prompt_reports_nothing() {
    let dir = Scratch::new("mx");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let cmd = concat!(
        "printf '\\033[?1003h\\033[?25l\\033[?1049hplaying'; read -r go; ",
        "printf '\\033_Ga=d;\\033[?25h\\033[?1003l\\033[?1049l\\033>'; ",
        "printf '\\033]133;D;0\\007\\033]133;A\\007prompt$ '; exec cat",
    );
    let mut u = Under::start(&mut t, cmd, dir.env(&[]));
    u.until("the program plays with the mouse on", |t, _| {
        screen(t)[0] == "playing" && t.mouse_tracking() == MouseTracking::AnyEvent
    });
    u.at(cell!(3, 3), NONE);
    assert!(
        !u.take_sent().is_empty(),
        "the control: a move is reported while it plays"
    );
    u.typed(b"\r");
    u.until("the prompt returns", |t, _| {
        screen(t).iter().any(|r| r.contains("prompt$"))
    });
    u.at(cell!(5, 7), NONE);
    u.at(cell!(6, 9), NONE);
    let sent = u.take_sent();
    assert!(
        sent.is_empty(),
        "motion at the prompt reached the shell: {:?}, mouse {:?}, screen {:?}",
        String::from_utf8_lossy(&sent),
        u.term.mouse_tracking(),
        u.term.screen()
    );
}

const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL: Modifiers = Modifiers::CTRL;

/// vim with the mouse on in SGR's reports, set rather than left to what
/// vim reads of the terminal, on a 99-line file, shown.
fn vim<'t, 's>(term: &'t mut Term<'s>, dir: &Scratch) -> Under<'t, 's> {
    let file = dir.numbered("n.txt");
    let cmd = vim_on(&file, "-c 'set ttymouse=sgr'");
    let mut u = Under::start(term, &cmd, dir.env(&[]));
    u.until("vim shows the file with the mouse on", |t, _| {
        screen(t)[0] == "line 01" && t.mouse_tracking() != MouseTracking::Off
    });
    u
}

/// **A drag in vim is vim's visual selection**: the press, the motion
/// with the button held, under `?1002`, and the release reach vim, which
/// shows `-- VISUAL --` with its cursor at the drag's end.
#[test]
fn a_drag_in_vim_is_its_visual_selection() {
    let Some(_) = found("vim") else { return };
    let dir = Scratch::new("vd");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = vim(&mut t, &dir);
    u.at(cell!(2, 1), NONE);
    u.press(Pressed::Left, NONE);
    u.at(cell!(3, 3), NONE);
    u.at(cell!(6, 4), NONE);
    u.release(Pressed::Left, NONE);
    let sent = String::from_utf8_lossy(&u.take_sent()).into_owned();
    assert_eq!(
        sent, "\x1b[<0;2;3M\x1b[<32;4;4M\x1b[<32;5;7M\x1b[<0;5;7m",
        "the press, two drags, the release"
    );
    u.until("vim's visual selection to the drag's end", |t, _| {
        screen(t)[23].starts_with("-- VISUAL --") && t.cursor() == cell!(6, 4)
    });
}

/// **The wheel scrolls vim, a report a line**: three detents down are
/// three presses of button 5 at the pointer, which vim scrolls three
/// lines each (`mousescroll`'s default), and three up bring it back.
#[test]
fn the_wheel_scrolls_vim() {
    let Some(_) = found("vim") else { return };
    let dir = Scratch::new("vw");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = vim(&mut t, &dir);
    u.at(cell!(4, 10), NONE);
    u.take_sent();
    assert_eq!(u.input(Input::Steps(3.0), NONE), Owed::Nothing);
    assert_eq!(
        String::from_utf8_lossy(&u.take_sent()),
        "\x1b[<65;11;5M".repeat(3),
        "three presses of button 5"
    );
    u.until("vim scrolled nine lines", |t, _| screen(t)[0] == "line 10");
    u.input(Input::Steps(-3.0), NONE);
    assert_eq!(
        String::from_utf8_lossy(&u.take_sent()),
        "\x1b[<64;11;5M".repeat(3)
    );
    u.until("and back", |t, _| screen(t)[0] == "line 01");
}

/// **A modifier reaches vim in the report, and Shift is baud's**: a
/// Ctrl-click is button 0 with 16 added, which vim takes as `:tag` for
/// the word under it and answers with its error for no tags file; a
/// Shift-drag is the selection's under XTSHIFTESCAPE's default, sends
/// vim nothing and leaves its cursor; a Shift-wheel on the alternate
/// screen is the cursor keys under `?1007`, in the application mode vim
/// set (`SS3 B`), which move vim's cursor.
#[test]
fn a_modifier_reaches_vim_and_shift_is_bauds() {
    let Some(_) = found("vim") else { return };
    let dir = Scratch::new("vm");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = vim(&mut t, &dir);
    u.click(cell!(3, 2), CTRL);
    assert!(u.take_sent().starts_with(b"\x1b[<16;3;4M"), "Ctrl adds 16");
    u.until("vim's :tag answers", |t, _| {
        screen(t)[21] == "E433: No tags file" && screen(t)[23].starts_with("Press ENTER")
    });
    u.typed(b"\r");
    u.until("the prompt gone", |t, _| screen(t)[21] == "line 22");
    u.click(cell!(1, 1), NONE);
    u.until("vim's cursor at row 1", |t, _| t.cursor() == cell!(1, 1));
    u.take_sent();
    u.at(cell!(8, 0), SHIFT);
    u.press(Pressed::Left, SHIFT);
    u.at(cell!(8, 6), SHIFT);
    let owed = u.release(Pressed::Left, SHIFT);
    assert_eq!(owed, Owed::Selected, "Shift's drag is a selection");
    assert_eq!(u.take_sent(), b"", "and vim hears none of it");
    assert_eq!(u.seat.selected_text(u.term).as_deref(), Some("line 09"));
    u.input(Input::Steps(2.0), SHIFT);
    assert_eq!(u.take_sent(), b"\x1bOB\x1bOB", "Shift's wheel is the keys");
    u.until("vim's cursor two rows down", |t, _| {
        t.cursor().0 == Row::from_index(3)
    });
}

/// less with the mouse on, on `file`, with no history file and no
/// `LESS` from the user.
fn less_on(file: &Path) -> String {
    format!("exec less --mouse {}", file.display())
}

/// **The wheel scrolls less**: `less --mouse` tracks the mouse, the
/// seat's wheel reaches it as buttons 4 and 5 at the pointer, and less
/// scrolls a line a report, down and back up.
#[test]
fn the_wheel_scrolls_less() {
    let Some(_) = found("less") else { return };
    let dir = Scratch::new("lw");
    let file = dir.numbered("n.txt");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let env = dir.env(&[("LESSHISTFILE", "-")]);
    let mut u = Under::start(&mut t, &less_on(&file), env);
    u.until("less shows the file with the mouse on", |t, _| {
        screen(t)[0] == "line 01" && t.mouse_tracking() != MouseTracking::Off
    });
    u.at(cell!(4, 10), NONE);
    u.take_sent();
    u.input(Input::Steps(3.0), NONE);
    assert_eq!(
        String::from_utf8_lossy(&u.take_sent()),
        "\x1b[<65;11;5M".repeat(3),
        "three presses of button 5"
    );
    u.until("less scrolled a line a report", |t, _| {
        screen(t)[0] == "line 04"
    });
    u.input(Input::Steps(-2.0), NONE);
    u.until("and back two", |t, _| screen(t)[0] == "line 02");
}

/// The rows a pane prints and then holds, waiting on its terminal, for a
/// multiplexer to show: `row 001` to `row 200`.
const ROWS: &str =
    "i=1; while [ $i -le 200 ]; do printf 'row %03d\\n' $i; i=$((i+1)); done; exec cat";

/// **zellij, its session the test's own**: its configuration in the
/// scratch home -- no tips, no release notes, no frames, quit on a hangup
/// -- one pane running [`ROWS`], and the session killed when the test
/// ends, through zellij in the same environment.
struct Zellij<'d> {
    dir: &'d Scratch,
    name: String,
}

impl<'d> Zellij<'d> {
    fn new(dir: &'d Scratch) -> (Zellij<'d>, String) {
        let conf = dir.path().join("c/zellij");
        std::fs::create_dir_all(&conf).expect("zellij's config dir");
        std::fs::write(
            conf.join("config.kdl"),
            concat!(
                "show_startup_tips false\n",
                "show_release_notes false\n",
                "pane_frames false\n",
                "on_force_close \"quit\"\n",
                "session_serialization false\n",
                "mouse_hover_effects false\n",
                "default_shell \"/bin/sh\"\n",
            ),
        )
        .expect("zellij's config");
        let layout = dir.path().join("layout.kdl");
        let script = ROWS.replace('\\', "\\\\").replace('"', "\\\"");
        std::fs::write(
            &layout,
            format!(
                "layout {{\n  pane command=\"/bin/sh\" {{\n    args \"-c\" \"{script}\"\n  }}\n}}\n"
            ),
        )
        .expect("the layout");
        let name = format!("bp{}", std::process::id());
        let cmd = format!(
            "ZELLIJ_CONFIG_DIR={} exec zellij -s {name} -n {}",
            conf.display(),
            layout.display()
        );
        (Zellij { dir, name }, cmd)
    }
}

impl Drop for Zellij<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new("zellij")
            .args(["kill-session", &self.name])
            .env_clear()
            .envs(self.dir.env(&[]).iter())
            .output();
    }
}

/// **The wheel scrolls a zellij pane**: zellij tracks the mouse, the
/// seat's wheel reaches it as buttons 4 and 5, and zellij moves its pane
/// back over the rows the pane printed, and forward again.
#[test]
fn the_wheel_scrolls_a_zellij_pane() {
    let Some(_) = found("zellij") else { return };
    let dir = Scratch::new("zw");
    let (z, cmd) = Zellij::new(&dir);
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = Under::start(&mut t, &cmd, dir.env(&[]));
    u.until(
        "zellij shows the pane's last rows with the mouse on",
        |t, _| {
            screen(t).iter().any(|r| r.contains("row 200"))
                && t.mouse_tracking() != MouseTracking::Off
        },
    );
    u.until("at the last rows", |t, _| screen(t)[0] == "row 178");
    u.at(cell!(10, 10), NONE);
    u.take_sent();
    u.input(Input::Steps(-3.0), NONE);
    assert_eq!(
        String::from_utf8_lossy(&u.take_sent()),
        "\x1b[<64;11;11M".repeat(3),
        "three presses of button 4"
    );
    u.until("the pane back nine rows", |t, _| screen(t)[0] == "row 169");
    u.input(Input::Steps(3.0), NONE);
    u.until("and forward again", |t, _| screen(t)[0] == "row 178");
    drop(u);
    drop(z);
}

/// **herdr, its server the test's own**: its configuration, state and
/// socket in the scratch home -- `herdr status` there reports no server
/// and a socket inside it before anything starts -- a shell of `/bin/sh`,
/// and the server stopped when the test ends, through herdr in the same
/// environment.
struct Herdr<'d> {
    dir: &'d Scratch,
    server: std::process::Child,
    config: PathBuf,
}

/// herdr's environment: the scratch home's, with herdr's configuration,
/// state and sockets in `config`, a short directory, so that each of its
/// socket paths fits a socket address.
fn herdr_env(dir: &Scratch, config: &std::path::Path, extra: &[(&str, &str)]) -> ChildEnv {
    // In place of the scratch home's: a pty child keeps the first entry of
    // each name (`ChildEnv::of`), so a second would reach `herdr status`
    // and `herdr server` but not the client on the pty.
    let mut env = dir.env(extra);
    env.set(&EnvName::fixed("XDG_CONFIG_HOME"), config.as_os_str());
    env
}

/// What `herdr status` says in [`herdr_env`].
fn herdr_status(dir: &Scratch, config: &std::path::Path) -> String {
    let out = std::process::Command::new("herdr")
        .arg("status")
        .env_clear()
        .envs(herdr_env(dir, config, &[]).iter())
        .output()
        .expect("herdr status");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The bytes a socket address holds for its path (`sun_path`).
const SUN_PATH: usize = 108;

/// How often herdr's status is asked while its server comes up.
const STATUS_EVERY: Duration = Duration::from_millis(10);

impl<'d> Herdr<'d> {
    /// **Its server started first, and waited on**: `herdr server` in the
    /// scratch home, and the test goes on once `herdr status` there says
    /// it runs, so herdr's client attaches to a server already up and never
    /// waits on one it starts itself. The server's socket path must fit a
    /// socket address, and a server that exits before it runs fails the
    /// test with its stderr.
    fn start(dir: &'d Scratch) -> Herdr<'d> {
        // A directory of its own, made exclusively: a name already taken,
        // by a reused pid or one left over, is passed over.
        let runtime =
            std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let config = (0..)
            .map(|n| runtime.join(format!("bh.{}.{n}", std::process::id())))
            .find(|p| match std::fs::create_dir(p) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(e) => panic!("herdr's configuration directory {}: {e}", p.display()),
            })
            .expect("a free name for herdr's configuration directory");
        let sock = config.join("herdr/herdr-client.sock");
        if sock.as_os_str().len() >= SUN_PATH {
            let _ = std::fs::remove_dir(&config);
            panic!(
                "herdr's socket path is {} bytes, past a socket address's {SUN_PATH}: {}",
                sock.as_os_str().len(),
                sock.display()
            );
        }
        let status = herdr_status(dir, &config);
        if !status.contains("status: not running")
            || !status.contains(&config.display().to_string())
        {
            let _ = std::fs::remove_dir_all(&config);
            panic!("herdr is not isolated, so it is not started: {status}");
        }
        let errors = config.join("server.stderr");
        let server = std::process::Command::new("herdr")
            .arg("server")
            .env_clear()
            .envs(herdr_env(dir, &config, &[("SHELL", "/bin/sh")]).iter())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&errors).expect("herdr server's stderr"))
            .spawn()
            .expect("herdr server");
        let mut h = Herdr {
            dir,
            server,
            config,
        };
        let end = Instant::now() + DEADLINE;
        loop {
            if let Some(exit) = h.server.try_wait().expect("herdr server's state") {
                let text = std::fs::read_to_string(&errors).unwrap_or_else(|e| format!("({e})"));
                panic!("herdr's server exited before it was ready, {exit}; its stderr:\n{text}");
            }
            if herdr_status(dir, &h.config).contains("status: running") {
                break h;
            }
            assert!(
                Instant::now() < end,
                "herdr's server: not running by the deadline"
            );
            std::thread::sleep(STATUS_EVERY);
        }
    }
}

/// The lines of herdr's server log a failing test shows.
const SERVER_LOG_LINES: usize = 40;

impl Drop for Herdr<'_> {
    fn drop(&mut self) {
        // A failing test shows the server's own account of itself: its
        // log's last lines, read before the server is stopped.
        if std::thread::panicking() {
            let log = self.config.join("herdr/herdr-server.log");
            let text = std::fs::read_to_string(&log).unwrap_or_else(|e| format!("({e})"));
            let lines: Vec<&str> = text.lines().collect();
            let tail = lines[lines.len().saturating_sub(SERVER_LOG_LINES)..].join("\n");
            eprintln!("herdr's server log, {}:\n{tail}", log.display());
        }
        let _ = std::process::Command::new("herdr")
            .args(["server", "stop"])
            .env_clear()
            .envs(herdr_env(self.dir, &self.config, &[]).iter())
            .output();
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.config);
    }
}

/// **The wheel scrolls a multiplexer pane**, herdr's: past herdr's welcome
/// and its settings, its shell prints [`ROWS`], herdr tracks the mouse, the
/// seat's wheel over the pane reaches it as buttons 4 and 5, and herdr
/// moves the pane back over the rows and forward again.
#[test]
fn the_wheel_scrolls_a_multiplexer_pane() {
    let Some(_) = found("herdr") else { return };
    let dir = Scratch::new("hw");
    let h = Herdr::start(&dir);
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let env = herdr_env(&dir, &h.config, &[("SHELL", "/bin/sh")]);
    let mut u = Under::start(&mut t, "exec herdr", env);
    u.until("herdr's welcome", |t, _| {
        screen(t).iter().any(|r| r.contains("continue"))
    });
    let own = dir.path().join("c/herdr");
    assert!(
        !own.exists(),
        "herdr's client did not attach to the server started for it: it made {}",
        own.display()
    );
    u.typed(b"\r");
    u.until("herdr's settings", |t, _| {
        screen(t).iter().any(|r| r.contains("esc close"))
    });
    u.typed(b"\x1b");
    u.until("herdr's shell", |t, _| {
        let s = screen(t);
        !s.iter().any(|r| r.contains("esc close")) && s.iter().any(|r| r.contains("$"))
    });
    u.typed(format!("{ROWS}\r").as_bytes());
    u.until("the pane's last rows", |t, _| {
        screen(t)[1].contains("row 179")
    });
    u.at(cell!(10, 50), NONE);
    u.take_sent();
    u.input(Input::Steps(-3.0), NONE);
    assert_eq!(
        String::from_utf8_lossy(&u.take_sent()),
        "\x1b[<64;51;11M".repeat(3),
        "three presses of button 4"
    );
    u.until("the pane back nine rows", |t, _| {
        screen(t)[1].contains("row 170")
    });
    u.input(Input::Steps(3.0), NONE);
    u.until("and forward again", |t, _| screen(t)[1].contains("row 179"));
    drop(u);
    drop(h);
}

/// **On the alternate screen, with nothing tracking the mouse, the wheel
/// is the cursor keys under `?1007`**, which is set at power-on: less
/// without `--mouse` is on the alternate screen, the seat sends a Down a
/// line, in the application mode less set (`SS3 B`), and less scrolls a
/// line each. With `?1007` reset before less
/// starts the wheel sends nothing and less stays where it is.
#[test]
fn the_alternate_screens_wheel_is_the_cursor_keys_to_less() {
    let Some(_) = found("less") else { return };
    let down = &b"\x1bOB\x1bOB\x1bOB"[..];
    for (before, sent, top) in [
        ("", down, "line 04"),
        ("printf '\\033[?1007l'; ", b"", "line 01"),
    ] {
        let dir = Scratch::new("la");
        let file = dir.numbered("n.txt");
        let mut owned = Owned::new(&WS);
        let mut t = Term::new(owned.storage(), &WS);
        let env = dir.env(&[("LESSHISTFILE", "-")]);
        let cmd = format!("{before}exec less {}", file.display());
        let mut u = Under::start(&mut t, &cmd, env);
        u.until("less shows the file on the alternate screen", |t, _| {
            screen(t)[0] == "line 01" && t.screen() == baud_core::Screen::Alternate
        });
        assert_eq!(u.term.mouse_tracking(), MouseTracking::Off);
        u.at(cell!(4, 10), NONE);
        let owed = u.input(Input::Steps(3.0), NONE);
        assert_eq!(u.take_sent(), sent, "{before:?}");
        match sent.is_empty() {
            false => {
                assert_eq!(owed, Owed::Keys);
                u.until("less scrolled a line a key", |t, _| screen(t)[0] == top);
            }
            true => {
                u.settle(MS * 300);
                assert_eq!(screen(u.term)[0], top, "less did not move");
            }
        }
    }
}

/// A shell that prints [`ROWS`] on the primary screen and then waits.
fn rows<'t, 's>(term: &'t mut Term<'s>, dir: &Scratch, then: &str) -> Under<'t, 's> {
    let cmd = ROWS.replace("exec cat", then);
    let mut u = Under::start(term, &cmd, dir.env(&[]));
    u.until("the rows printed", |t, _| screen(t)[22] == "row 200");
    u
}

/// **With no program tracking the mouse the wheel moves baud's own window
/// over the history**: three detents up show the rows three lines back,
/// three down the live screen again, and a key snaps a window that is
/// back to the live screen.
#[test]
fn the_wheel_moves_bauds_window_over_a_shells_history() {
    let dir = Scratch::new("sh");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = rows(&mut t, &dir, "exec cat");
    assert_eq!(screen(u.term)[0], "row 178");
    u.at(cell!(4, 10), NONE);
    assert_eq!(u.input(Input::Steps(-3.0), NONE), Owed::Frame);
    assert_eq!(u.take_sent(), b"", "the child hears nothing");
    assert_eq!(u.term.window_back().index(), 3);
    let s = screen(u.term);
    assert_eq!((s[0].as_str(), s[23].as_str()), ("row 175", "row 198"));
    u.input(Input::Steps(3.0), NONE);
    assert_eq!(u.term.window_back().index(), 0);
    assert_eq!(screen(u.term)[0], "row 178");
    u.input(Input::Steps(-5.0), NONE);
    assert!(u.seat.key(u.term), "a key snaps it live");
    assert_eq!(screen(u.term)[0], "row 178");
}

/// **An Option-drag selects the rectangle and a copy takes it**, the
/// block the drag spans and not the lines between its ends: Alt is
/// Option on the Linux seat, as the macOS driver's `press_of` has it, and
/// what Cmd-C or Ctrl+Shift+C hands the pasteboard is what the copy rule
/// says (`keep::copied`, through `Seat::selected_text`).
#[test]
fn an_option_drag_copies_the_rectangle() {
    let dir = Scratch::new("ob");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = rows(&mut t, &dir, "exec cat");
    const ALT: Modifiers = Modifiers::ALT;
    u.at(cell!(2, 2), ALT);
    u.press(Pressed::Left, ALT);
    u.at(cell!(3, 4), ALT);
    u.at(cell!(4, 5), ALT);
    assert_eq!(u.release(Pressed::Left, ALT), Owed::Selected);
    assert_eq!(u.take_sent(), b"", "the child hears none of it");
    assert_eq!(
        u.seat.selected_text(u.term).as_deref(),
        Some("w 18\nw 18\nw 18"),
        "columns 2 to 5 of rows 2 to 4: the 'w 18' of rows 180 to 182"
    );
    u.at(cell!(2, 2), NONE);
    u.press(Pressed::Left, NONE);
    u.at(cell!(4, 5), NONE);
    u.release(Pressed::Left, NONE);
    assert_eq!(
        u.seat.selected_text(u.term).as_deref(),
        Some("w 180\nrow 181\nrow 18"),
        "the plain drag's control: the lines between"
    );
}

/// **A window over the history comes back when a program has had the
/// alternate screen**: the window is moved back five lines, a program
/// takes the alternate screen -- vim, started by a write to a pipe and not
/// a key -- keys are typed into it, which leave the primary's window
/// where it is, and when vim leaves the window shows the same five-back
/// rows as before.
#[test]
fn the_window_comes_back_after_vim_has_the_alternate_screen() {
    let Some(_) = found("vim") else { return };
    let Some(_) = found("mkfifo") else { return };
    let dir = Scratch::new("aw");
    let file = dir.numbered("n.txt");
    let fifo = dir.path().join("go");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.is_ok_and(|s| s.success()), "mkfifo");
    let then = format!(
        "read x < {}; exec vim -u NONE -i NONE -N -n {}",
        fifo.display(),
        file.display()
    );
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = rows(&mut t, &dir, &then);
    u.at(cell!(4, 10), NONE);
    u.input(Input::Steps(-5.0), NONE);
    assert_eq!(u.term.window_back().index(), 5);
    let before = screen(u.term);
    assert_eq!(before[0], "row 173");
    std::fs::write(&fifo, "go\n").expect("the pipe");
    u.until("vim on the alternate screen", |t, _| {
        t.screen() == baud_core::Screen::Alternate && screen(t)[0] == "line 01"
    });
    assert_eq!(
        u.term.window_back().index(),
        0,
        "the alternate screen is drawn live"
    );
    assert!(!u.seat.key(u.term), "a key there moves no window");
    u.typed(b"Ohello\x1b");
    u.until("vim took the keys", |t, _| screen(t)[0] == "hello");
    assert_eq!(
        u.term.primary_window_back().index(),
        5,
        "kept for the primary"
    );
    assert!(!u.seat.key(u.term));
    u.typed(b":q!\r");
    u.until("vim gone and the window back", |t, _| {
        t.screen() == baud_core::Screen::Normal && screen(t) == before
    });
    assert_eq!(u.term.window_back().index(), 5);
}

/// **The Linux driver's pointer dispatch with its thumb**: the seat asked
/// with the scrollbar beside it, the event handed to the thumb as the
/// driver's `thumb` does (`bar::event_beside`), a window the input moved
/// revealing the thumb, and then the loop's turn and the frame it draws,
/// whose look the next press is tested against.
struct Thumbed {
    bar: crate::bar::Bar,
    frame: crate::bar::Frame,
    t0: baud_domain::HostTime,
}

impl Thumbed {
    fn new() -> Thumbed {
        Thumbed {
            bar: crate::bar::Bar::new(),
            frame: crate::bar::Frame {
                size: (Px::of(800), Px::of(240)),
                cell_h: Px::of(10),
                widths: crate::reveal::widths(crate::reveal::Scale(1.0)),
            },
            t0: baud_domain::HostTime::of_secs(100.0).expect("a time"),
        }
    }

    fn now(&self, at: Duration) -> baud_domain::HostTime {
        self.t0.plus(at)
    }

    /// One input at `at`, through the seat and the thumb, and the frame the
    /// loop then draws; what the seat owed and whether the thumb took it.
    fn input(
        &mut self,
        u: &mut Under<'_, '_>,
        e: Input,
        mods: Modifiers,
        at: Duration,
    ) -> (Owed, crate::bar::Took) {
        let now = self.now(at);
        let back = u.term.primary_window_back();
        let (bar, f) = (&mut self.bar, self.frame);
        let mut took = crate::bar::Took::No;
        let mut out = Vec::new();
        let owed = u.seat.input_beside(
            u.term,
            e,
            mods,
            G,
            |b| out.extend_from_slice(b),
            |term, beside| {
                let Some(e) = crate::bar::event_beside(beside, (0.0, 0.0), 1.0) else {
                    return crate::bar::Took::No;
                };
                took = bar.input(term, e, f, now).0;
                took
            },
        );
        u.sent.extend_from_slice(&out);
        u.send(&out);
        if u.term.primary_window_back() != back {
            self.bar.reveal.reveal(now);
        }
        self.draw(u.term, at);
        (owed, took)
    }

    /// The loop's turn at `at` and the frame it draws.
    fn draw(&mut self, term: &Term<'_>, at: Duration) {
        let now = self.now(at);
        self.bar.turn(now, term);
        self.bar.drawn = self.bar.look(now);
    }

    /// The knob the renderer draws for the look last drawn.
    fn knob(&self, term: &Term<'_>) -> Option<baud_render::Thumb> {
        let f = self.frame;
        let win = crate::effects::window_of(term);
        baud_render::thumb(win, f.size, f.cell_h, f.widths, self.bar.drawn.hover)
    }
}

/// **The scrollbar over a shell's history, as the pointer finds it**: the
/// wheel moves the window and reveals the knob at rest; the pointer over
/// the strip widens it, and the knob the renderer draws is the wider one;
/// a press on the knob and a drag up move the window further back, a
/// press in the strip above the knob jumps to the top of the history, and
/// none of it reaches the shell or makes a selection; the pointer leaving
/// and the hold and fade running out hide it again.
#[test]
fn the_scrollbar_takes_the_wheel_the_hover_a_drag_and_a_jump() {
    use crate::bar::Took;
    use baud_render::Hover;
    let dir = Scratch::new("sb");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let mut u = rows(&mut t, &dir, "exec cat");
    let mut b = Thumbed::new();
    let widths = b.frame.widths;
    let retained = crate::effects::window_of(u.term).retained.index();
    assert!(retained > 100, "the history behind the screen: {retained}");
    b.input(&mut u, Input::Entered(400.0, 100.0), NONE, Duration::ZERO);
    assert_eq!(
        b.bar.drawn.shown.get(),
        0,
        "nothing drawn at the live screen"
    );
    b.input(&mut u, Input::Steps(-3.0), NONE, MS * 10);
    assert_eq!(u.term.window_back().index(), 3);
    assert!(b.bar.drawn.shown.get() > 0, "the wheel revealed it");
    assert_eq!(b.bar.drawn.hover, Hover::Rest);
    let rest = b.knob(u.term).expect("a knob");
    assert_eq!(rest.width, widths.rest);
    b.input(&mut u, Input::Moved(795.0, 100.0), NONE, MS * 20);
    assert_eq!(b.bar.drawn.hover, Hover::Hovered, "over the strip");
    let wide = b.knob(u.term).expect("a knob");
    assert_eq!(wide.width, widths.hovered, "the renderer draws it widened");
    assert!(wide.top.value() > 200, "near the bottom, three lines back");
    let grab = f64::from(wide.top.value() + wide.height.value() / 2);
    b.input(&mut u, Input::Moved(795.0, grab), NONE, MS * 30);
    let (_, took) = b.input(
        &mut u,
        Input::Pressed {
            button: Pressed::Left,
            time: Ms::of_millis(40),
        },
        NONE,
        MS * 40,
    );
    assert_eq!(took, Took::Yes, "the knob's press");
    b.input(&mut u, Input::Moved(795.0, grab - 60.0), NONE, MS * 50);
    let dragged = u.term.window_back().index();
    assert!(dragged > 3, "the drag up moved the window back: {dragged}");
    let (_, took) = b.input(
        &mut u,
        Input::Released {
            button: Pressed::Left,
            time: Ms::of_millis(60),
        },
        NONE,
        MS * 60,
    );
    assert_eq!(took, Took::Yes, "and its release");
    b.input(&mut u, Input::Moved(795.0, 2.0), NONE, MS * 70);
    let (_, took) = b.input(
        &mut u,
        Input::Pressed {
            button: Pressed::Left,
            time: Ms::of_millis(500),
        },
        NONE,
        MS * 80,
    );
    assert_eq!(took, Took::Yes, "the strip's press off the knob");
    b.input(
        &mut u,
        Input::Released {
            button: Pressed::Left,
            time: Ms::of_millis(520),
        },
        NONE,
        MS * 90,
    );
    assert_eq!(u.term.window_back().index(), retained, "jumped to the top");
    assert_eq!(screen(u.term)[0], "row 001", "the history's first line");
    assert_eq!(u.take_sent(), b"", "the shell heard none of it");
    assert_eq!(
        u.seat.selected_text(u.term),
        None,
        "and nothing is selected"
    );
    b.input(&mut u, Input::Left, NONE, MS * 100);
    b.draw(u.term, MS * 10_000);
    assert_eq!(b.bar.drawn.shown.get(), 0, "held, faded and gone");
}

/// **The legacy scroller's gutter is never cells**, the macOS driver's
/// rule (`bar::press`, which its `scrollbar` handler calls with AppKit's
/// events): under vim, which tracks the mouse, a right press, a left one
/// with no history and a move in the gutter are all the gutter's
/// (`bar::press` answers `Took::Yes`), so the driver passes none of them
/// on to vim, where a left press over the cells is not taken. The test
/// sends nothing to vim and reads nothing back from it.
#[test]
fn the_legacy_gutter_keeps_a_press_from_a_tracking_vim() {
    use crate::bar::{At, Ctx, Held, Hold, Kind, Left, Took, press};
    let Some(_) = found("vim") else { return };
    let dir = Scratch::new("lg");
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let u = vim(&mut t, &dir);
    let b = Thumbed::new();
    let c = Ctx {
        scroller: baud_render::Scroller::Legacy,
        shown: u.term.scrollbar_shown(),
        frame: b.frame,
        drawn: baud_render::Look::HIDDEN,
        now: Some(b.now(Duration::ZERO)),
    };
    let (mut hold, mut reveal, mut place) = (
        Hold::FREE,
        crate::reveal::Reveal::HIDDEN,
        baud_render::Place::Grid,
    );
    let mut at = |term: &mut Term<'_>, x: u32, kind: Kind| {
        let e = At {
            x: Px::of(x),
            y: Px::of(100),
            kind,
        };
        press(&mut hold, &mut reveal, &mut place, term, e, c).took
    };
    for kind in [
        Kind::Pressed { left: Left::No },
        Kind::Released,
        Kind::Pressed { left: Left::Yes },
        Kind::Released,
        Kind::Moved { held: Held::No },
    ] {
        assert_eq!(at(u.term, 795, kind), Took::Yes, "{kind:?} in the gutter");
    }
    assert_eq!(
        at(u.term, 700, Kind::Pressed { left: Left::Yes }),
        Took::No,
        "off the gutter, the cells'"
    );
}

/// **Chawan draws a page's picture by kitty's protocol in baud, on baud's
/// defaults**: the tour's pinned `cha`, which `BAUD_CHA` names, opens a
/// local page holding a 40x40 PNG, its config the tour's -- a page's
/// pictures on, `display.image-mode = "auto"`, Chawan's own detection --
/// on a pty whose answers are baud's, the terminal provisioned with the
/// image memory of baud's default config. Chawan 0.4.4 asks `APC
/// Gi=1,s=1,v=1,a=q;AAAAAA ST` and then DA1 (`src/local/term.nim`,
/// `queryAttrs`); any `APC G` answer sets its image mode to kitty's
/// (`parseAPCG`), and only DA1's attribute 4 would set Sixel's, while the
/// mode is still none. So the query is answered `OK`, and the picture
/// arrives as a kitty image, stored and placed. The control, a terminal
/// that answers no kitty query (`Withheld::KittyAnswers`): the query
/// reaches the core and its answer never reaches Chawan, which then draws
/// no picture by either protocol, no image stored and none placed.
#[test]
#[ignore = "a tool: `cargo run --example demo -- --headless DIR` runs it with BAUD_CHA"]
fn chawan_draws_a_pages_picture_by_kittys_protocol() {
    // No window: AppKit's main-thread marker is made only on the main
    // thread, and this test is never on it (`no_appkit.rs`).
    #[cfg(target_os = "macos")]
    assert!(!crate::sys::on_main_thread(), "a test off the main thread");
    let cha = std::env::var("BAUD_CHA").expect("BAUD_CHA, the tour's pinned cha");
    let dir = Scratch::new("cha");
    let conf = dir.path().join("h/chawan");
    std::fs::create_dir_all(&conf).expect("Chawan's folder");
    std::fs::write(
        conf.join("config.toml"),
        "[buffer]\nimages = true\n[display]\nimage-mode = \"auto\"\n",
    )
    .expect("Chawan's config");
    let side = baud_domain::ImagePx::of(40);
    let red: Vec<u8> = [0xcc, 0x22, 0x22].repeat(40 * 40);
    std::fs::write(
        dir.path().join("d/pic.png"),
        crate::pages::tests::png(side, side, &red),
    )
    .expect("the picture");
    let page = dir.path().join("d/page.html");
    std::fs::write(
        &page,
        "<!DOCTYPE html><title>p</title><p>a picture:</p>\
         <img src=\"pic.png\" width=\"40\" height=\"40\">\n",
    )
    .expect("the page");
    let cmd = format!("exec {cha} {}", page.display());
    let conf = conf.display().to_string();
    let budget = crate::config::Config::defaults().images;
    for withheld in [Withheld::Nothing, Withheld::KittyAnswers] {
        let mut owned = Owned::new(&WS).with_images(budget);
        let mut t = Term::new(owned.storage(), &WS);
        let mut u = Under::start(&mut t, &cmd, dir.env(&[("CHA_DIR", &conf)]));
        u.withheld = withheld;
        // A read, then every kitty decode it owes, as the app takes a turn.
        let turn = |u: &mut Under<'_, '_>, wait: Duration| {
            let heard = u.pump(wait);
            while u.decode() == baud_domain::DecodeProgress::More {}
            heard
        };
        let until = |u: &mut Under<'_, '_>, what: &str, done: &dyn Fn(&Term<'_>) -> bool| {
            let end = Instant::now() + DEADLINE;
            while !done(u.term) {
                assert!(
                    Instant::now() < end,
                    "{what}: not by the deadline, {:?}; the screen:\n{}",
                    u.term.kitty(),
                    screen(u.term).join("\n")
                );
                turn(u, MS * 50);
            }
        };
        match withheld {
            Withheld::Nothing => {
                until(&mut u, "Chawan's picture", &|t| {
                    t.kitty().images > 0 && t.images().placements().count() > 0
                });
                let ok = b"\x1b_Gi=1;OK\x1b\\";
                assert!(
                    u.wrote.windows(ok.len()).any(|w| w == ok),
                    "the query is answered OK: {:?}",
                    String::from_utf8_lossy(&u.wrote)
                );
            }
            Withheld::KittyAnswers => {
                until(&mut u, "Chawan's page", &|t| {
                    screen(t).iter().any(|r| r.contains("a picture:"))
                });
                while turn(&mut u, MS * 1500) {}
                let k = u.term.kitty();
                assert!(k.commands >= 1, "the query reached the core: {k:?}");
                assert_eq!(k.images, 0, "the control: no kitty image, {k:?}");
                assert_eq!(
                    u.term.images().placements().count(),
                    0,
                    "the control: no picture placed"
                );
                assert!(
                    !u.wrote.windows(3).any(|w| w == b"\x1b_G"),
                    "and its answer never reached Chawan"
                );
            }
        }
    }
}

/// **kitten icat draws README's logo under baud's default config**: no
/// `[images] advertise_sixel`, so the Primary DA is the default,
/// `CSI ? 1 ; 2 c`, and the terminal is provisioned as a window is, its
/// image memory and kitty files reader from `Config::defaults()`, on a pty
/// of 80x24 cells of 17x34 pixels, the default 13 pt cell at 2x. `kitten
/// icat --hold` runs with its default `--transfer-mode=detect`: a query per
/// medium, then the Primary DA, whose answer ends kitten's wait only when
/// its CSI after `ESC [` is longer than three bytes
/// (`[[source: kitty-icat-detect]]`, `detect.go:93`). It goes on to send
/// the GIF and hold, which shows the picture placed and decoded and
/// kitten's prompt on the screen; Enter, as the terminal encodes it under
/// kitten's keyboard flags, ends the hold, kitten exits, and the picture
/// stays. Under VT102's `CSI ? 6 c` kitten waited out its ten seconds and
/// sent no picture.
///
/// **The child's bytes decide, never a clock**: each wait ends at the hold
/// or at the child's exit, however long a loaded machine makes them; the
/// runner's timeout bounds a hang.
#[test]
fn kitten_icat_draws_the_logo_under_the_default_config() {
    let Some(kitten) = found("kitten") else {
        return;
    };
    let cfg = crate::config::Config::defaults();
    assert_eq!(
        cfg.sixel,
        baud_domain::SixelClaim::No,
        "the premise: no Sixel claim"
    );
    let gif = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/assets/readme/logo-dark.gif");
    let dir = Scratch::new("ki");
    let mut owned = Owned::new(&WS).with_images(cfg.images);
    let mut t = Term::new(owned.storage(), &WS);
    t.set_cell_size(baud_domain::ImagePx::of(17), baud_domain::ImagePx::of(34));
    t.set_sixel_claim(cfg.sixel);
    t.set_kitty_files(Box::leak(Box::new(crate::kitty_files::LocalFiles::new())));
    let ws = crate::pty::text_area(&WS, Px::of(17), Px::of(34));
    let cmd = format!(
        "exec '{}' icat --hold '{}'",
        kitten.display(),
        gif.display()
    );
    let mut u = Under::start_on(&mut t, &cmd, dir.env(&[]), ws, G);
    let held = |t: &Term<'_>| {
        screen(t)
            .iter()
            .any(|r| r.contains("Press Enter or Esc to exit"))
            && t.images()
                .placements()
                .any(|(_, p)| t.images().image(p.image).is_some())
    };
    while !held(u.term) {
        match u.read(MS * 50) {
            Heard::Bytes(b) => {
                u.take(&b);
                while u.decode() == baud_domain::DecodeProgress::More {}
            }
            Heard::Quiet => {}
            Heard::Closed => panic!(
                "kitten exited before its hold; the screen:\n{}",
                screen(u.term).join("\n")
            ),
        }
    }
    let wrote = String::from_utf8_lossy(&u.wrote).into_owned();
    assert!(wrote.contains("\x1b[?1;2c"), "the default DA: {wrote:?}");
    assert!(!wrote.contains("\x1b[?6;4c"), "and no Sixel claim");
    assert!(
        u.term
            .key(baud_core::KeyEvent::press(baud_core::KeyCode::Enter, NONE))
    );
    let _ = u.answer();
    loop {
        match u.read(MS * 50) {
            Heard::Bytes(b) => {
                u.take(&b);
            }
            Heard::Quiet => {}
            Heard::Closed => break,
        }
    }
    assert_eq!(u.term.images().placements().count(), 1, "the picture stays");
}

/// **The image test's verdict is its child's, not a clock's**: its body
/// reads no deadline, so only the child's bytes or its exit end its waits.
#[test]
fn the_kitten_test_waits_on_kittens_bytes_not_a_clock() {
    const SRC: &str = include_str!("programs.rs");
    let start = SRC
        .find(concat!(
            "fn kitten_icat_draws_the_logo",
            "_under_the_default_config() {"
        ))
        .expect("the kitten test");
    let body = &SRC[start..];
    let body = &body[..body.find("\n}\n").expect("its end")];
    for clock in ["DEADLINE", "Instant::now()"] {
        assert!(!body.contains(clock), "the kitten test reads {clock}");
    }
}
