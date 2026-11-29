//! **The I/O half** (feature `std`): the socket, the blocking setup, and
//! the non-blocking receive and flush the caller's event loop drives.
//!
//! The loop's readiness is edge-triggered, so neither call stops at one
//! read or one write: `receive` reads until the socket would block, and
//! answers `Stopped` when it stopped first, after which the caller owes
//! itself another `receive` without waiting for readiness. `flush` writes
//! until the outbox is empty or the socket would block, and answers
//! `Parked` for the caller to add write interest. While a flush is parked
//! the caller keeps receiving (`[[source: xorg-xproto-sect1-9]]`, "Flow
//! Control and Concurrency": a client "should undertake to read (events
//! and errors) when writing would block").

use core::marker::PhantomData;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::string::String;
use std::vec::Vec;

use super::auth::AuthEntry;
use super::cookie::Cookie;
use super::display::{DisplayName, DisplayNumber, Host, ScreenNumber};
use super::inbox::{Inbox, Packet};
use super::sequence::Sequences;
use super::setup::{SetupOutcome, write_setup};
use super::xid::{XidBase, XidMask};
use crate::bigreq;
use crate::wire::{Boolean, MajorOpcode, MaxRequest, Outbox, Request, WireLen};
use crate::xproto::{
    QueryExtension, QueryExtensionReply, Setup, VisualClass, Visualid, Visualtype, Window,
};

/// The most one `receive` reads before it answers `Stopped`.
const BOUND: usize = 64 * 1024;

/// The first display's TCP port (`[[source: xorg-xproto-encoding]]`,
/// "Connection Setup").
const TCP_PORT: u16 = 6000;

/// The socket to the server.
#[derive(Debug)]
pub enum Transport {
    /// A Unix socket, by path or in the abstract namespace.
    Unix(UnixStream),
    /// TCP, to port 6000 + the display number.
    Tcp(TcpStream),
}

#[cfg(target_os = "linux")]
fn abstract_socket(d: DisplayNumber) -> Option<UnixStream> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;
    let addr = SocketAddr::from_abstract_name(d.abstract_name().as_bytes()).ok()?;
    UnixStream::connect_addr(&addr).ok()
}

#[cfg(not(target_os = "linux"))]
fn abstract_socket(_: DisplayNumber) -> Option<UnixStream> {
    None
}

fn path_socket(d: DisplayNumber) -> Option<UnixStream> {
    UnixStream::connect(d.unix_path()).ok()
}

impl Transport {
    /// Connects as the host says: an empty host by the abstract socket,
    /// then by the path; `unix` by the path; any other host by TCP.
    fn connect(name: &DisplayName) -> Option<Transport> {
        let d = name.display;
        match &name.host {
            Host::Local => abstract_socket(d)
                .or_else(|| path_socket(d))
                .map(Transport::Unix),
            Host::Unix => path_socket(d).map(Transport::Unix),
            Host::Tcp(h) => {
                let port = TCP_PORT.checked_add(d.0)?;
                let s = TcpStream::connect((h.0.as_ref(), port)).ok()?;
                // Requests go out as they are flushed, never held back.
                s.set_nodelay(true).ok()?;
                Some(Transport::Tcp(s))
            }
        }
    }

    fn set_nonblocking(&self) -> io::Result<()> {
        match self {
            Transport::Unix(s) => s.set_nonblocking(true),
            Transport::Tcp(s) => s.set_nonblocking(true),
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Unix(s) => s.read(buf),
            Transport::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Unix(s) => s.write(buf),
            Transport::Tcp(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl AsFd for Transport {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Transport::Unix(s) => s.as_fd(),
            Transport::Tcp(s) => s.as_fd(),
        }
    }
}

/// A connection that did not open.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConnectError {
    /// No socket the display name names accepted a connection.
    NoSocket,
    /// The server refused the connection, for this reason.
    Refused(String),
    /// The server asked for further authentication.
    Authenticate,
    /// The socket failed.
    Io(io::ErrorKind),
    /// The server's answer does not decode.
    Malformed,
}

impl From<io::Error> for ConnectError {
    fn from(e: io::Error) -> Self {
        ConnectError::Io(e.kind())
    }
}

/// A request the connection does not send.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SendError {
    /// Longer than the server's limit.
    TooLong,
    /// It carries file descriptors, which this connection does not pass.
    NeedsFds,
}

/// How a `receive` ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Receive {
    /// The socket would block: everything sent so far has been read.
    Drained,
    /// The inbox filled or the per-call bound was reached before the socket
    /// would block. The caller owes itself another `receive` without
    /// waiting for readiness, once it has taken the packets.
    Stopped,
}

/// How a `flush` ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flushed {
    /// The outbox is empty.
    All,
    /// The socket would block. The caller adds write interest, flushes
    /// again when the socket is writable, and keeps receiving meanwhile.
    Parked,
}

/// One screen of the setup, as the client keeps it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScreenInfo {
    /// The root window.
    pub root: Window,
    /// The root window's visual.
    pub root_visual: Visualid,
    /// The root window's depth.
    pub root_depth: u8,
    /// The TrueColor visuals of depth 32.
    pub argb: Vec<Visualtype>,
}

/// What the client keeps of the setup.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SetupInfo {
    /// The root window of the display name's screen.
    pub root: Window,
    /// Every screen, in the setup's order.
    pub screens: Vec<ScreenInfo>,
    /// The resource ids' base.
    pub base: XidBase,
    /// The resource ids' mask.
    pub mask: XidMask,
    /// The longest request: the setup's, or BigReqEnable's.
    pub max_request: MaxRequest,
}

impl SetupInfo {
    fn of(s: &Setup<'_>, screen: ScreenNumber) -> Self {
        let screens: Vec<ScreenInfo> = s
            .roots()
            .map(|r| ScreenInfo {
                root: r.root(),
                root_visual: r.root_visual(),
                root_depth: r.root_depth(),
                argb: r
                    .allowed_depths()
                    .filter(|d| d.depth() == 32)
                    .flat_map(|d| d.visuals())
                    .filter(|v| v.class == VisualClass::TrueColor)
                    .collect(),
            })
            .collect();
        SetupInfo {
            root: screens
                .get(usize::from(screen.0))
                .map_or(Window(0), |r| r.root),
            screens,
            base: XidBase(s.resource_id_base()),
            mask: XidMask(s.resource_id_mask()),
            max_request: MaxRequest(u32::from(s.maximum_request_length())),
        }
    }
}

/// An open connection to an X server.
#[derive(Debug)]
pub struct Connection {
    transport: Transport,
    outbox: Outbox,
    written: WireLen,
    inbox: Inbox,
    seqs: Sequences,
    setup: SetupInfo,
}

impl Connection {
    /// Connects to the display `name` names and opens the connection,
    /// with `auth` or with no authorization. This is the one call that
    /// blocks: it writes the setup and reads the answer, asks for
    /// BIG-REQUESTS and enables it when the server has it, and leaves the
    /// socket non-blocking.
    pub fn connect(
        name: &DisplayName,
        auth: Option<&AuthEntry>,
    ) -> Result<Connection, ConnectError> {
        let t = Transport::connect(name).ok_or(ConnectError::NoSocket)?;
        Self::establish(t, auth, name.screen)
    }

    /// Opens the connection over a connected socket.
    pub(crate) fn establish(
        mut transport: Transport,
        auth: Option<&AuthEntry>,
        screen: ScreenNumber,
    ) -> Result<Connection, ConnectError> {
        let mut outbox = Outbox::new();
        write_setup(&mut outbox, auth);
        transport.write_all(outbox.as_bytes())?;
        outbox.clear();
        let mut head = [0u8; 8];
        transport.read_exact(&mut head)?;
        let extra = usize::from(u16::from_le_bytes([head[6], head[7]])) * 4;
        let mut bytes = head.to_vec();
        bytes.resize(8 + extra, 0);
        transport.read_exact(&mut bytes[8..])?;
        let setup = match SetupOutcome::parse(&bytes).map_err(|_| ConnectError::Malformed)? {
            SetupOutcome::Accepted(s) => s,
            SetupOutcome::Failed(f) => {
                return Err(ConnectError::Refused(
                    String::from_utf8_lossy(f.reason()).into_owned(),
                ));
            }
            SetupOutcome::Authenticate(_) => return Err(ConnectError::Authenticate),
        };
        let info = SetupInfo::of(&setup, screen);
        outbox.set_max_request(info.max_request);
        let mut c = Connection {
            transport,
            outbox,
            written: WireLen(0),
            inbox: Inbox::new(),
            seqs: Sequences::new(),
            setup: info,
        };
        let q = QueryExtension {
            name: bigreq::XNAME,
        };
        let b = c.round_trip(&q, MajorOpcode(0))?;
        let q = QueryExtensionReply::parse(&b).map_err(|_| ConnectError::Malformed)?;
        if q.present == Boolean::True {
            let b = c.round_trip(&bigreq::Enable {}, MajorOpcode(q.major_opcode))?;
            let e = bigreq::EnableReply::parse(&b).map_err(|_| ConnectError::Malformed)?;
            let max = MaxRequest(e.maximum_request_length);
            c.outbox.set_max_request(max);
            c.setup.max_request = max;
        }
        c.transport.set_nonblocking()?;
        Ok(c)
    }

    /// Sends `q` and blocks for its reply's bytes, while the socket still
    /// blocks.
    fn round_trip<Q: Request>(
        &mut self,
        q: &Q,
        major: MajorOpcode,
    ) -> Result<Vec<u8>, ConnectError> {
        let cookie = self.send(q, major).map_err(|_| ConnectError::Malformed)?;
        while self.flush()? == Flushed::Parked {}
        loop {
            while let Some(p) = self.inbox.next_packet(&self.seqs) {
                match p {
                    Packet::Reply { seq, bytes } if seq == cookie.seq => return Ok(bytes.to_vec()),
                    Packet::Error(e) if e.seq == cookie.seq => return Err(ConnectError::Malformed),
                    _ => {}
                }
            }
            let n = self.transport.read(self.inbox.space())?;
            if n == 0 {
                return Err(ConnectError::Io(io::ErrorKind::UnexpectedEof));
            }
            self.inbox.filled(WireLen(n));
        }
    }

    /// What the setup said, as the client keeps it.
    pub fn setup(&self) -> &SetupInfo {
        &self.setup
    }

    /// Writes `q` into the outbox for the next `flush`, with `major` as
    /// its extension's major opcode, and answers the cookie for its reply.
    /// A request that carries file descriptors is refused and leaves the
    /// outbox as it was.
    pub fn send<Q: Request>(&mut self, q: &Q, major: MajorOpcode) -> Result<Cookie<Q>, SendError> {
        let before = WireLen(self.outbox.as_bytes().len());
        let e = q
            .encode(&mut self.outbox, major)
            .map_err(|_| SendError::TooLong)?;
        if e.fds.0 > 0 {
            self.outbox.truncate(before);
            return Err(SendError::NeedsFds);
        }
        Ok(Cookie {
            seq: self.seqs.sent(),
            _request: PhantomData,
        })
    }

    /// Reads what the server has sent into the inbox, until the socket
    /// would block (`Drained`), or until the inbox is full or 64 KiB have
    /// been read (`Stopped`). On `Stopped` the caller owes itself another
    /// `receive` without waiting for readiness: an edge-triggered loop is
    /// not told again about bytes already waiting. Take the packets with
    /// `next_packet` between receives.
    pub fn receive(&mut self) -> io::Result<Receive> {
        let mut total = 0;
        loop {
            let space = self.inbox.space();
            if space.is_empty() {
                return Ok(Receive::Stopped);
            }
            let room = space.len().min(BOUND - total);
            match self.transport.read(&mut space[..room]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    self.inbox.filled(WireLen(n));
                    total += n;
                    if total >= BOUND {
                        return Ok(Receive::Stopped);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(Receive::Drained),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// The next whole packet the inbox holds.
    pub fn next_packet(&mut self) -> Option<Packet<'_>> {
        self.inbox.next_packet(&self.seqs)
    }

    /// Writes the outbox until it is empty (`All`) or the socket would
    /// block (`Parked`). After `Parked` the caller adds write interest and
    /// flushes again when the socket is writable, and keeps calling
    /// `receive` meanwhile.
    pub fn flush(&mut self) -> io::Result<Flushed> {
        loop {
            let rest = self.outbox.as_bytes().get(self.written.0..).unwrap_or(&[]);
            if rest.is_empty() {
                self.outbox.clear();
                self.written = WireLen(0);
                return Ok(Flushed::All);
            }
            match self.transport.write(rest) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => self.written = WireLen(self.written.0 + n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(Flushed::Parked),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl AsFd for Connection {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.transport.as_fd()
    }
}

#[cfg(test)]
#[path = "../../tests/support/fake_server.rs"]
mod fake_server;

#[cfg(test)]
mod tests {
    use super::fake_server as fake;
    use super::*;
    use crate::xproto::GetInputFocus;
    use std::thread;
    use std::vec;

    const CORE: MajorOpcode = MajorOpcode(0);

    fn paired() -> (Connection, UnixStream, Vec<u8>) {
        let (client, mut server) = UnixStream::pair().expect("a socket pair");
        let srv = thread::spawn(move || {
            let hello = fake::serve_setup(&mut server, fake::BIGREQ);
            (server, hello)
        });
        let c = Connection::establish(Transport::Unix(client), None, ScreenNumber(0))
            .expect("the setup is accepted");
        let (server, hello) = srv.join().expect("the fake server");
        (c, server, hello)
    }

    #[test]
    fn the_setup_and_big_requests_open_a_connection_over_a_socket_pair() {
        let (c, _server, hello) = paired();
        assert_eq!(hello, fake::NO_AUTH_SETUP);
        let s = c.setup();
        assert_eq!(s.root, Window(fake::ROOT));
        assert_eq!(s.base, XidBase(fake::BASE));
        assert_eq!(s.mask, XidMask(fake::MASK));
        assert_eq!(s.max_request, MaxRequest(fake::BIG_MAX));
        assert_eq!(s.screens.len(), 1);
        assert_eq!(s.screens[0].root_visual, fake::ROOT_VISUAL);
        assert_eq!(s.screens[0].root_depth, 24);
        let argb: Vec<Visualid> = s.screens[0].argb.iter().map(|v| v.visual_id).collect();
        assert_eq!(argb, [fake::ARGB_VISUAL]);
    }

    #[test]
    fn sixty_four_kib_of_events_drain_without_another_server_write() {
        let (mut c, mut server, _) = paired();
        let events = fake::events(fake::DRAIN_EVENTS);
        server.write_all(&events).expect("the server writes");
        let (mut seen, mut stopped) = (0, 0);
        // One readiness: receive, take the packets, and go on while owed.
        loop {
            let r = c.receive().expect("receive");
            while let Some(p) = c.next_packet() {
                assert!(matches!(p, Packet::Event { .. }), "{p:?}");
                seen += 1;
            }
            match r {
                Receive::Stopped => stopped += 1,
                Receive::Drained => break,
            }
        }
        assert_eq!(seen, fake::DRAIN_EVENTS);
        assert!(stopped >= 1, "the bounded receive never stopped early");
    }

    #[test]
    fn a_parked_flush_resumes_on_writable_alone_and_reads_meanwhile() {
        let (mut c, mut server, _) = paired();
        let mut sent = 0;
        let parked = loop {
            for _ in 0..1024 {
                c.send(&GetInputFocus {}, CORE).expect("fits");
                sent += 1;
            }
            if c.flush().expect("flush") == Flushed::Parked {
                break true;
            }
            if sent > 1 << 22 {
                break false;
            }
        };
        assert!(parked, "the socket never filled");
        // While the flush is parked, the client keeps reading.
        server
            .write_all(&fake::events(1))
            .expect("the server writes");
        assert_eq!(c.receive().expect("receive"), Receive::Drained);
        assert!(matches!(c.next_packet(), Some(Packet::Event { .. })));
        let want = sent * 4;
        let reader = thread::spawn(move || {
            let mut got = vec![0u8; want];
            server.read_exact(&mut got).expect("every byte");
            got
        });
        while c.flush().expect("flush") == Flushed::Parked {
            thread::yield_now();
        }
        let got = reader.join().expect("the reader");
        assert!(got.chunks(4).all(|r| r == [43, 0, 1, 0]));
    }
}
