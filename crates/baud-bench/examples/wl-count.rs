//! The frames each Wayland client submits, counted on the way to the
//! compositor.
//!
//! ```text
//! wl-count <listen-socket> <upstream-socket> <out-file> [<mark-fifo>]
//! ```
//!
//! A pass-through proxy: every client that connects to `<listen-socket>` is
//! given its own connection to the compositor at `<upstream-socket>`, and
//! the bytes go both ways as they arrive, each chunk with the fds that came
//! beside it, unchanged. Buffers travel as fds, so no pixels are copied.
//!
//! Only the client's requests are read, and only to count: a frame is a
//! `wl_surface.commit` on a surface that a non-null `wl_surface.attach` has
//! given a buffer since its last commit. Also counted: every commit, every
//! non-null attach, and every `wl_surface.frame`. To know which objects are
//! surfaces it follows `wl_display.get_registry`, `wl_registry.bind` of
//! `wl_compositor`, `wl_compositor.create_surface` and
//! `wl_surface.destroy`. A stream it cannot read is still forwarded as it
//! came; the client's counts stop there and its line says `unparsed 1`.
//!
//! `<out-file>` gets a line when a client connects and one when it leaves,
//! with its counts. With `<mark-fifo>`, each line written to the fifo adds
//! `mark <line>` and the counts over every client so far, so a run can take
//! the frames between two marks.

use baud_wayland::wire::{self, Read};
use baud_wayland::{Interface, ObjectId, Opcode, sys};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};

/// What a client asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    commits: u64,
    frames: u64,
    attaches: u64,
    frame_callbacks: u64,
    surfaces: u64,
}

impl Counts {
    fn add(&mut self, o: &Counts) {
        self.commits += o.commits;
        self.frames += o.frames;
        self.attaches += o.attaches;
        self.frame_callbacks += o.frame_callbacks;
        self.surfaces += o.surfaces;
    }

    fn line(&self) -> String {
        format!(
            "commits {} frames {} attaches {} frame_cb {} surfaces {}",
            self.commits, self.frames, self.attaches, self.frame_callbacks, self.surfaces
        )
    }
}

/// The objects whose requests are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Registry,
    Compositor,
    /// A surface, and whether a buffer is attached since its last commit.
    Surface {
        attached: bool,
    },
}

/// A request's opcode by its interface and name.
fn opcode(interface: &str, request: &str) -> Opcode {
    let i = Interface::named(interface).expect("the interface is in the tables");
    let at = i
        .requests
        .iter()
        .position(|m| m.name == request)
        .expect("the request is in the table");
    Opcode(u16::try_from(at).expect("an opcode is sixteen bits"))
}

/// A request's signature by its interface and opcode.
fn signature(interface: &str, op: Opcode) -> &'static [baud_wayland::ArgKind] {
    Interface::named(interface)
        .expect("the interface is in the tables")
        .requests[usize::from(op.0)]
    .args
}

/// The opcodes read.
struct Ops {
    get_registry: Opcode,
    bind: Opcode,
    create_surface: Opcode,
    attach: Opcode,
    commit: Opcode,
    frame: Opcode,
    destroy: Opcode,
}

impl Ops {
    fn new() -> Ops {
        Ops {
            get_registry: opcode("wl_display", "get_registry"),
            bind: opcode("wl_registry", "bind"),
            create_surface: opcode("wl_compositor", "create_surface"),
            attach: opcode("wl_surface", "attach"),
            commit: opcode("wl_surface", "commit"),
            frame: opcode("wl_surface", "frame"),
            destroy: opcode("wl_surface", "destroy"),
        }
    }
}

/// One client's request stream, read message by message.
struct Track {
    ops: Ops,
    objects: HashMap<u32, Kind>,
    pending: Vec<u8>,
    counts: Counts,
    unparsed: bool,
}

impl Track {
    fn new() -> Track {
        Track {
            ops: Ops::new(),
            objects: HashMap::new(),
            pending: Vec::new(),
            counts: Counts::default(),
            unparsed: false,
        }
    }

    /// Reads the bytes that arrived, as many whole messages as they finish,
    /// and returns what they added to the counts.
    fn feed(&mut self, bytes: &[u8]) -> Counts {
        let before = self.counts;
        if self.unparsed {
            return Counts::default();
        }
        self.pending.extend_from_slice(bytes);
        let mut at = 0;
        while let Some(h) = wire::header(&self.pending[at..]) {
            if h.size < wire::HEADER_BYTES || h.size % 4 != 0 {
                self.unparsed = true;
                break;
            }
            if self.pending.len() - at < h.size {
                break;
            }
            let body = self.pending[at + wire::HEADER_BYTES..at + h.size].to_vec();
            at += h.size;
            if self.request(h.sender, h.opcode, &body).is_err() {
                self.unparsed = true;
                break;
            }
        }
        self.pending.drain(..at);
        let mut added = self.counts;
        added.commits -= before.commits;
        added.frames -= before.frames;
        added.attaches -= before.attaches;
        added.frame_callbacks -= before.frame_callbacks;
        added.surfaces -= before.surfaces;
        added
    }

    /// One request: the objects it makes or ends, and what it counts.
    fn request(
        &mut self,
        sender: ObjectId,
        op: Opcode,
        body: &[u8],
    ) -> Result<(), wire::WireError> {
        let kind = match sender {
            ObjectId::DISPLAY => {
                if op == self.ops.get_registry {
                    let id = new_id(body, signature("wl_display", op))?;
                    self.objects.insert(id, Kind::Registry);
                }
                return Ok(());
            }
            ObjectId(id) => self.objects.get(&id).copied(),
        };
        match kind {
            Some(Kind::Registry) if op == self.ops.bind => {
                let mut args = Vec::new();
                wire::read(
                    body,
                    signature("wl_registry", op),
                    &mut VecDeque::new(),
                    &mut args,
                )?;
                if let Some(Read::NewIdWith {
                    interface: "wl_compositor",
                    id,
                    ..
                }) = args.get(1)
                {
                    self.objects.insert(id.0, Kind::Compositor);
                }
            }
            Some(Kind::Compositor) if op == self.ops.create_surface => {
                let id = new_id(body, signature("wl_compositor", op))?;
                self.objects.insert(id, Kind::Surface { attached: false });
                self.counts.surfaces += 1;
            }
            Some(Kind::Surface { attached }) => {
                let at = sender.0;
                if op == self.ops.attach {
                    let mut args = Vec::new();
                    wire::read(
                        body,
                        signature("wl_surface", op),
                        &mut VecDeque::new(),
                        &mut args,
                    )?;
                    let buffer = matches!(args.first(), Some(Read::Object(b)) if !b.is_null());
                    self.counts.attaches += u64::from(buffer);
                    self.objects.insert(at, Kind::Surface { attached: buffer });
                } else if op == self.ops.commit {
                    self.counts.commits += 1;
                    self.counts.frames += u64::from(attached);
                    self.objects.insert(at, Kind::Surface { attached: false });
                } else if op == self.ops.frame {
                    self.counts.frame_callbacks += 1;
                } else if op == self.ops.destroy {
                    self.objects.remove(&at);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// The id of a request whose only argument is a typed new_id.
fn new_id(body: &[u8], sig: &[baud_wayland::ArgKind]) -> Result<u32, wire::WireError> {
    let mut args = Vec::new();
    wire::read(body, sig, &mut VecDeque::new(), &mut args)?;
    match args.first() {
        Some(Read::NewId(id)) => Ok(id.0),
        _ => Err(wire::WireError::Truncated),
    }
}

/// Copies one direction until it ends, each chunk with its fds; with a
/// track, reads the chunk for counting first.
fn pump(
    from: &UnixStream,
    to: &UnixStream,
    mut track: Option<&mut Track>,
    totals: &Mutex<Counts>,
) -> std::io::Result<()> {
    let mut buf = vec![0u8; 1 << 16];
    let mut fds: Vec<OwnedFd> = Vec::new();
    loop {
        fds.clear();
        let n = sys::recv(from, &mut buf, &mut fds)?;
        if n == 0 {
            return Ok(());
        }
        if let Some(t) = track.as_deref_mut() {
            let added = t.feed(&buf[..n]);
            totals
                .lock()
                .expect("no thread panicked holding it")
                .add(&added);
        }
        let borrowed: Vec<BorrowedFd<'_>> = fds.iter().map(|f| f.as_fd()).collect();
        let batch = sys::FdBatch::new(&borrowed)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let mut sent = sys::send(to, &buf[..n], batch)?;
        while sent < n {
            sent += sys::send(to, &buf[sent..n], sys::FdBatch::NONE)?;
        }
    }
}

/// Appends a line to the out file and flushes it.
fn log(out: &Mutex<File>, line: &str) {
    let mut f = out.lock().expect("no thread panicked holding it");
    // The proxy keeps forwarding when the log cannot be written.
    let _ = writeln!(f, "{line}");
    let _ = f.flush();
}

fn serve(client: UnixStream, upstream: &str, n: u64, out: &Mutex<File>, totals: &Mutex<Counts>) {
    let server = match UnixStream::connect(upstream) {
        Ok(s) => s,
        Err(e) => {
            log(out, &format!("open {n} refused: {upstream}: {e}"));
            return;
        }
    };
    log(out, &format!("open {n}"));
    let mut track = Track::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            // The compositor's events, forwarded unread.
            let _ = pump(&server, &client, None, totals);
            let _ = client.shutdown(std::net::Shutdown::Write);
        });
        let _ = pump(&client, &server, Some(&mut track), totals);
        let _ = server.shutdown(std::net::Shutdown::Write);
    });
    log(
        out,
        &format!(
            "close {n} {} unparsed {}",
            track.counts.line(),
            u8::from(track.unparsed)
        ),
    );
}

/// Each line written to the fifo, as a mark with the counts so far.
fn marks(fifo: &str, out: &Mutex<File>, totals: &Mutex<Counts>) {
    loop {
        let Ok(f) = File::open(fifo) else { return };
        for line in BufReader::new(f).lines() {
            let Ok(line) = line else { break };
            let now = *totals.lock().expect("no thread panicked holding it");
            log(out, &format!("mark {} {}", line.trim(), now.line()));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("usage: wl-count <listen-socket> <upstream-socket> <out-file> [<mark-fifo>]");
        std::process::exit(2);
    }
    let _ = std::fs::remove_file(&args[0]);
    let listener = UnixListener::bind(&args[0]).unwrap_or_else(|e| {
        eprintln!("wl-count: {}: {e}", args[0]);
        std::process::exit(1)
    });
    let out = File::options()
        .create(true)
        .append(true)
        .open(&args[2])
        .unwrap_or_else(|e| {
            eprintln!("wl-count: {}: {e}", args[2]);
            std::process::exit(1)
        });
    let out = Arc::new(Mutex::new(out));
    let totals = Arc::new(Mutex::new(Counts::default()));
    if let Some(fifo) = args.get(3).cloned() {
        let (out, totals) = (Arc::clone(&out), Arc::clone(&totals));
        std::thread::spawn(move || marks(&fifo, &out, &totals));
    }
    let upstream = Arc::new(args[1].clone());
    for (n, client) in (1u64..).zip(listener.incoming()) {
        let Ok(client) = client else { continue };
        let (out, totals, upstream) =
            (Arc::clone(&out), Arc::clone(&totals), Arc::clone(&upstream));
        std::thread::spawn(move || serve(client, &upstream, n, &out, &totals));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message's bytes: header and the words given.
    fn msg(sender: u32, op: Opcode, words: &[u32]) -> Vec<u8> {
        let size = 8 + 4 * words.len();
        let mut v = Vec::with_capacity(size);
        v.extend_from_slice(&sender.to_ne_bytes());
        let w = (u32::try_from(size).expect("small") << 16) | u32::from(op.0);
        v.extend_from_slice(&w.to_ne_bytes());
        for x in words {
            v.extend_from_slice(&x.to_ne_bytes());
        }
        v
    }

    /// `wl_registry.bind(name, interface, version, id)`.
    fn bind(registry: u32, interface: &str, id: u32) -> Vec<u8> {
        let mut s = interface.as_bytes().to_vec();
        s.push(0);
        let len = u32::try_from(s.len()).expect("small");
        while s.len() % 4 != 0 {
            s.push(0);
        }
        let mut words = vec![1, len];
        words.extend(
            s.chunks(4)
                .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])),
        );
        words.extend([4, id]);
        msg(registry, Ops::new().bind, &words)
    }

    /// A client's start: a registry (2), the compositor bound (3), a surface (4).
    fn start() -> Vec<u8> {
        let o = Ops::new();
        let mut v = msg(1, o.get_registry, &[2]);
        v.extend(bind(2, "wl_compositor", 3));
        v.extend(msg(3, o.create_surface, &[4]));
        v
    }

    fn attach(surface: u32, buffer: u32) -> Vec<u8> {
        msg(surface, Ops::new().attach, &[buffer, 0, 0])
    }

    fn commit(surface: u32) -> Vec<u8> {
        msg(surface, Ops::new().commit, &[])
    }

    #[test]
    fn a_commit_after_an_attach_is_a_frame_and_a_bare_commit_is_not() {
        let mut t = Track::new();
        let mut s = start();
        for _ in 0..3 {
            s.extend(attach(4, 9));
            s.extend(msg(4, Ops::new().frame, &[10]));
            s.extend(commit(4));
        }
        s.extend(commit(4));
        s.extend(attach(4, 0));
        s.extend(commit(4));
        let c = t.feed(&s);
        assert_eq!(
            c,
            Counts {
                commits: 5,
                frames: 3,
                attaches: 3,
                frame_callbacks: 3,
                surfaces: 1
            }
        );
        assert!(!t.unparsed);
    }

    #[test]
    fn a_message_split_across_reads_is_counted_once_whole() {
        let mut t = Track::new();
        let mut s = start();
        s.extend(attach(4, 9));
        s.extend(commit(4));
        let mut sum = Counts::default();
        for b in s.chunks(3) {
            sum.add(&t.feed(b));
        }
        assert_eq!(sum.frames, 1);
        assert_eq!(sum.commits, 1);
    }

    #[test]
    fn a_destroyed_surface_id_given_to_another_object_is_not_counted() {
        let o = Ops::new();
        let mut t = Track::new();
        let mut s = start();
        s.extend(msg(4, o.destroy, &[]));
        // Id 4 again, as something other than a surface: its opcode 6
        // is not a commit.
        s.extend(msg(4, Opcode(6), &[]));
        let c = t.feed(&s);
        assert_eq!(c.commits, 0);
        assert_eq!(c.surfaces, 1);
    }

    #[test]
    fn another_interface_bound_is_not_a_compositor() {
        let o = Ops::new();
        let mut t = Track::new();
        let mut s = msg(1, o.get_registry, &[2]);
        s.extend(bind(2, "wl_shm", 3));
        s.extend(msg(3, o.create_surface, &[4]));
        s.extend(attach(4, 9));
        s.extend(commit(4));
        assert_eq!(t.feed(&s), Counts::default());
    }

    #[test]
    fn a_stream_that_does_not_parse_stops_the_counts_and_says_so() {
        let mut t = Track::new();
        let mut s = start();
        // A header whose size is not a multiple of four.
        s.extend_from_slice(&4u32.to_ne_bytes());
        s.extend_from_slice(&((10u32 << 16) | 6).to_ne_bytes());
        s.extend(attach(4, 9));
        s.extend(commit(4));
        let c = t.feed(&s);
        assert!(t.unparsed);
        assert_eq!(c.frames, 0);
    }

    #[test]
    fn the_proxy_forwards_bytes_and_fds_both_ways_unchanged() {
        let dir = std::env::temp_dir().join(format!("wl-count-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp dir");
        let up = dir.join("up");
        let _ = std::fs::remove_file(&up);
        let compositor = UnixListener::bind(&up).expect("bind");
        let (client, theirs) = UnixStream::pair().expect("pair");
        let out = Mutex::new(File::create(dir.join("out")).expect("out"));
        let totals = Mutex::new(Counts::default());
        let mut s = start();
        s.extend(attach(4, 9));
        s.extend(commit(4));
        std::thread::scope(|sc| {
            let up = up.to_str().expect("utf-8").to_string();
            let (o, tt) = (&out, &totals);
            sc.spawn(move || serve(theirs, &up, 1, o, tt));
            let (server, _) = compositor.accept().expect("accept");
            let file = File::open("/dev/null").expect("an fd");
            let one = [file.as_fd()];
            let batch = sys::FdBatch::new(&one).expect("one fd");
            sys::send(&client, &s, batch).expect("send");
            let mut buf = vec![0u8; 4096];
            let mut fds = Vec::new();
            let mut got = Vec::new();
            while got.len() < s.len() {
                let n = sys::recv(&server, &mut buf, &mut fds).expect("recv");
                got.extend_from_slice(&buf[..n]);
            }
            assert_eq!(got, s);
            assert_eq!(fds.len(), 1);
            sys::send(&server, b"event!!!", sys::FdBatch::NONE).expect("send back");
            let mut back = [0u8; 8];
            let n = sys::recv(&client, &mut back, &mut Vec::new()).expect("recv back");
            assert_eq!(&back[..n], b"event!!!");
            drop(client);
            drop(server);
        });
        let log = std::fs::read_to_string(dir.join("out")).expect("the log");
        assert!(log.contains("close 1 commits 1 frames 1 "), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
