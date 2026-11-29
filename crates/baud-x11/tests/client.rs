//! The connection's client side: `DISPLAY`, the Xauthority file, the setup,
//! resource ids, sequence numbers, the inbox and cookies, and, with the
//! `std` feature, a connection to a fake server. The setup's bytes are
//! written from `[[source: xorg-xproto-encoding]]` ("Connection Setup"),
//! the Xauthority file's from `[[source: libxau-auread]]`.

mod support;

use std::borrow::Cow;

use baud_x11::client::{
    AuthEntries, AuthEntry, AuthFamily, DisplayError, DisplayName, DisplayNumber, Host, Inbox,
    Packet, ScreenNumber, Sequence, Sequences, ServerHost, SetupOutcome, WireSequence, XError,
    XidAllocator, XidBase, XidMask, XidRange, XidsExhausted, best_entry, write_setup,
};
use baud_x11::xc_misc::GetXIDRangeReply;
use baud_x11::xproto::{SetupRequest, Window};
use baud_x11::{ErrorCode, GenericType, MajorOpcode, MinorOpcode, Outbox, WireLen};
use support::fake_server as fake;

fn name(host: Host<'static>, display: DisplayNumber, screen: ScreenNumber) -> DisplayName<'static> {
    DisplayName {
        host,
        display,
        screen,
    }
}

fn tcp(h: &'static str) -> Host<'static> {
    Host::Tcp(ServerHost(Cow::Borrowed(h)))
}

#[test]
fn display_names_parse() {
    let d = |n| DisplayNumber(n);
    let s = |n| ScreenNumber(n);
    let cases = [
        (":0", name(Host::Local, d(0), s(0))),
        (":0.1", name(Host::Local, d(0), s(1))),
        ("unix:0", name(Host::Unix, d(0), s(0))),
        ("unix/:3", name(Host::Unix, d(3), s(0))),
        ("host:2.1", name(tcp("host"), d(2), s(1))),
        ("[::1]:0", name(tcp("::1"), d(0), s(0))),
    ];
    for (text, want) in cases {
        assert_eq!(DisplayName::parse(text), Ok(want), "{text}");
    }
}

#[test]
fn bad_display_names_are_refused_by_name() {
    let cases = [
        ("", DisplayError::Empty),
        ("host", DisplayError::NoColon),
        (":x", DisplayError::BadDisplay),
        ("::1:0", DisplayError::BadDisplay),
    ];
    for (text, want) in cases {
        assert_eq!(DisplayName::parse(text), Err(want), "{text}");
    }
}

/// One Xauthority entry: the family, then four strings, each after its
/// big-endian 16-bit length.
fn entry(family: [u8; 2], fields: [&[u8]; 4]) -> Vec<u8> {
    let mut e = family.to_vec();
    for f in fields {
        e.extend(u16::try_from(f.len()).unwrap().to_be_bytes());
        e.extend(f);
    }
    e
}

const MIT: &[u8] = b"MIT-MAGIC-COOKIE-1";
const LOCAL: [u8; 2] = [1, 0];
const WILD: [u8; 2] = [0xff, 0xff];
const COOKIE: &[u8] = &[0x5a; 16];

#[test]
fn a_two_entry_file_reads_both_entries() {
    let mut file = entry(LOCAL, [b"myhost", b"0", MIT, COOKIE]);
    file.extend(entry([0, 0], [&[127, 0, 0, 1], b"1", MIT, &[1; 16]]));
    let got: Vec<AuthEntry> = AuthEntries::new(&file).collect();
    assert_eq!(
        got,
        [
            AuthEntry {
                family: AuthFamily::Local,
                address: b"myhost",
                number: b"0",
                name: MIT,
                data: COOKIE,
            },
            AuthEntry {
                family: AuthFamily::Internet,
                address: &[127, 0, 0, 1],
                number: b"1",
                name: MIT,
                data: &[1; 16],
            },
        ]
    );
}

#[test]
fn a_cut_file_stops_cleanly() {
    let first = entry(LOCAL, [b"myhost", b"0", MIT, COOKIE]);
    let second = entry(LOCAL, [b"other", b"1", MIT, COOKIE]);
    for cut in 0..second.len() {
        let mut file = first.clone();
        file.extend(&second[..cut]);
        let mut it = AuthEntries::new(&file);
        assert!(it.next().is_some(), "cut at {cut}");
        assert_eq!(it.next(), None, "cut at {cut}");
        assert_eq!(it.next(), None, "cut at {cut}");
    }
}

#[test]
fn the_best_entry_is_the_local_match_before_a_wild_one() {
    let mut file = entry(LOCAL, [b"elsewhere", b"0", MIT, &[2; 16]]);
    file.extend(entry(LOCAL, [b"myhost", b"0", MIT, COOKIE]));
    file.extend(entry(WILD, [b"", b"0", MIT, &[3; 16]]));
    let e = best_entry(
        AuthEntries::new(&file),
        DisplayNumber(0),
        AuthFamily::Local,
        b"myhost",
    );
    assert_eq!(e.map(|e| e.data), Some(COOKIE));
    let wild = entry(WILD, [b"", b"0", MIT, &[3; 16]]);
    let e = best_entry(
        AuthEntries::new(&wild),
        DisplayNumber(0),
        AuthFamily::Local,
        b"myhost",
    );
    assert_eq!(e.map(|e| e.family), Some(AuthFamily::Wild));
}

#[test]
fn the_best_entry_refuses_another_protocol() {
    let file = entry(LOCAL, [b"myhost", b"0", b"XDM-AUTHORIZATION-1", COOKIE]);
    let e = best_entry(
        AuthEntries::new(&file),
        DisplayNumber(0),
        AuthFamily::Local,
        b"myhost",
    );
    assert_eq!(e, None);
}

#[test]
fn the_best_entry_takes_an_empty_number_for_any_display() {
    let file = entry(LOCAL, [b"myhost", b"", MIT, COOKIE]);
    let e = best_entry(
        AuthEntries::new(&file),
        DisplayNumber(5),
        AuthFamily::Local,
        b"myhost",
    );
    assert_eq!(e.map(|e| e.data), Some(COOKIE));
    let file = entry(LOCAL, [b"myhost", b"4", MIT, COOKIE]);
    let e = best_entry(
        AuthEntries::new(&file),
        DisplayNumber(5),
        AuthFamily::Local,
        b"myhost",
    );
    assert_eq!(e, None);
}

#[test]
fn the_setup_request_without_auth_is_the_golden() {
    let mut out = Outbox::new();
    write_setup(&mut out, None);
    assert_eq!(out.as_bytes(), fake::NO_AUTH_SETUP);
    let r = SetupRequest::parse(out.as_bytes()).expect("decodes");
    assert_eq!(r.byte_order(), 0x6c);
    assert_eq!(
        (r.protocol_major_version(), r.protocol_minor_version()),
        (11, 0)
    );
    assert!(r.authorization_protocol_name().is_empty());
}

#[test]
fn the_setup_request_with_mit_auth_is_the_golden() {
    let auth = AuthEntry {
        family: AuthFamily::Local,
        address: b"myhost",
        number: b"0",
        name: MIT,
        data: COOKIE,
    };
    let mut out = Outbox::new();
    write_setup(&mut out, Some(&auth));
    let mut golden = vec![0x6c, 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
    golden.extend(MIT);
    golden.extend([0, 0]);
    golden.extend(COOKIE);
    assert_eq!(out.as_bytes(), golden);
    let r = SetupRequest::parse(out.as_bytes()).expect("decodes");
    assert_eq!(r.authorization_protocol_name(), MIT);
    assert_eq!(r.authorization_protocol_data(), COOKIE);
}

#[test]
fn the_setup_outcomes_are_told_apart_by_their_first_byte() {
    let ok = fake::setup_accepted();
    match SetupOutcome::parse(&ok) {
        Ok(SetupOutcome::Accepted(s)) => assert_eq!(s.resource_id_base(), fake::BASE),
        other => panic!("{other:?}"),
    }
    let failed = fake::setup_failed(b"No protocol specified");
    match SetupOutcome::parse(&failed) {
        Ok(SetupOutcome::Failed(f)) => assert_eq!(f.reason(), b"No protocol specified"),
        other => panic!("{other:?}"),
    }
    let auth = [2, 0, 0, 0, 0, 0, 1, 0, b'n', b'o', 0, 0];
    assert!(matches!(
        SetupOutcome::parse(&auth),
        Ok(SetupOutcome::Authenticate(_))
    ));
}

#[test]
fn xids_walk_the_base_and_mask_then_run_out() {
    let mut a = XidAllocator::new(XidBase(0x0040_0000), XidMask(0x0000_000c));
    let got: Vec<Window> = (0..4).map(|_| a.allocate().expect("an id")).collect();
    assert_eq!(
        got,
        [0x0040_0000, 0x0040_0004, 0x0040_0008, 0x0040_000c].map(Window)
    );
    assert_eq!(a.allocate::<Window>(), Err(XidsExhausted));
}

#[test]
fn a_refill_continues_from_the_range() {
    let mut a = XidAllocator::new(XidBase(0x0040_0000), XidMask(1));
    assert_eq!(a.allocate::<Window>(), Ok(Window(0x0040_0000)));
    assert_eq!(a.allocate::<Window>(), Ok(Window(0x0040_0001)));
    assert_eq!(a.allocate::<Window>(), Err(XidsExhausted));
    a.refill(XidRange(GetXIDRangeReply {
        start_id: 0x0040_0100,
        count: 2,
    }));
    assert_eq!(a.allocate::<Window>(), Ok(Window(0x0040_0100)));
    assert_eq!(a.allocate::<Window>(), Ok(Window(0x0040_0101)));
    assert_eq!(a.allocate::<Window>(), Err(XidsExhausted));
}

#[test]
fn sequences_widen_across_the_16_bit_wrap() {
    let mut s = Sequences::new();
    for _ in 0..65537 {
        s.sent();
    }
    assert_eq!(s.last(), Sequence(65537));
    assert_eq!(s.widen(WireSequence(0xffff)), Sequence(65535));
    assert_eq!(s.widen(WireSequence(0)), Sequence(65536));
    assert_eq!(s.widen(WireSequence(1)), Sequence(65537));
}

fn feed(inbox: &mut Inbox, bytes: &[u8]) {
    let mut fed = 0;
    while fed < bytes.len() {
        let space = inbox.space();
        let n = space.len().min(bytes.len() - fed);
        assert!(n > 0, "the inbox is full");
        space[..n].copy_from_slice(&bytes[fed..fed + n]);
        inbox.filled(WireLen(n));
        fed += n;
    }
}

/// A reply to request `seq` with `units` words after its 32 bytes.
fn long_reply(seq: u16, units: u32) -> Vec<u8> {
    let mut r = vec![1, 0];
    r.extend(seq.to_le_bytes());
    r.extend(units.to_le_bytes());
    r.resize(32 + 4 * usize::try_from(units).unwrap(), 0x77);
    r
}

#[test]
fn a_reply_split_over_three_fills_comes_out_whole_once() {
    let mut s = Sequences::new();
    s.sent();
    let mut inbox = Inbox::new();
    let reply = long_reply(1, 2);
    feed(&mut inbox, &reply[..10]);
    assert_eq!(inbox.next_packet(&s), None);
    feed(&mut inbox, &reply[10..30]);
    assert_eq!(inbox.next_packet(&s), None);
    feed(&mut inbox, &reply[30..]);
    assert_eq!(
        inbox.next_packet(&s),
        Some(Packet::Reply {
            seq: Sequence(1),
            bytes: &reply
        })
    );
    assert_eq!(inbox.next_packet(&s), None);
}

#[test]
fn a_generic_event_is_32_and_4_n_bytes() {
    let s = Sequences::new();
    let mut inbox = Inbox::new();
    let mut ev = vec![35 | 0x80, 131, 0, 0];
    ev.extend(3u32.to_le_bytes());
    ev.extend(0x13u16.to_le_bytes());
    ev.resize(44, 0x55);
    let mut fill = ev.clone();
    fill.extend(fake::events(1));
    feed(&mut inbox, &fill);
    assert_eq!(
        inbox.next_packet(&s),
        Some(Packet::Generic {
            major: MajorOpcode(131),
            evtype: GenericType(0x13),
            bytes: &ev
        })
    );
    assert!(matches!(inbox.next_packet(&s), Some(Packet::Event { .. })));
}

#[test]
fn an_event_before_a_reply_keeps_its_order() {
    let mut s = Sequences::new();
    s.sent();
    let mut inbox = Inbox::new();
    let mut fill = fake::events(1);
    fill.extend(long_reply(1, 0));
    feed(&mut inbox, &fill);
    assert!(matches!(inbox.next_packet(&s), Some(Packet::Event { .. })));
    assert!(matches!(
        inbox.next_packet(&s),
        Some(Packet::Reply {
            seq: Sequence(1),
            ..
        })
    ));
}

#[test]
fn an_error_carries_its_seq_and_opcodes() {
    let mut s = Sequences::new();
    for _ in 0..3 {
        s.sent();
    }
    let mut inbox = Inbox::new();
    let mut err = vec![0, 3, 2, 0, 0x11, 0x22, 0x33, 0x44, 5, 0, 0x8a];
    err.resize(32, 0);
    feed(&mut inbox, &err);
    assert_eq!(
        inbox.next_packet(&s),
        Some(Packet::Error(XError {
            seq: Sequence(2),
            code: ErrorCode(3),
            major: MajorOpcode(0x8a),
            minor: MinorOpcode(5),
        }))
    );
}

#[cfg(feature = "std")]
mod connected {
    use super::*;
    use baud_x11::client::{Connection, Flushed, Mismatch, Receive, SendError};
    use baud_x11::shm::{AttachFd, Seg};
    use baud_x11::xproto::{Atom, GetInputFocus, InternAtom, InternAtomReply};
    use baud_x11::{Boolean, MaxRequest};
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    const CORE: MajorOpcode = MajorOpcode(0);

    /// A listener on 127.0.0.1 at port 6000 + n, for the first n free.
    fn tcp_display() -> (TcpListener, DisplayName<'static>) {
        for n in 100..2000 {
            if let Ok(l) = TcpListener::bind(("127.0.0.1", 6000 + n)) {
                return (l, name(tcp("127.0.0.1"), DisplayNumber(n), ScreenNumber(0)));
            }
        }
        panic!("no free port");
    }

    /// A connection over TCP, and the server's side after the setup.
    fn connected() -> (Connection, TcpStream) {
        let (l, display) = tcp_display();
        let srv = thread::spawn(move || {
            let (mut s, _) = l.accept().expect("a connection");
            fake::serve_setup(&mut s, fake::BIGREQ);
            s
        });
        let c = Connection::connect(&display, None).expect("connects");
        (c, srv.join().expect("the fake server"))
    }

    #[test]
    fn the_setup_and_big_requests_open_a_connection_over_tcp() {
        let (c, _server) = connected();
        assert_eq!(c.setup().root, Window(fake::ROOT));
        assert_eq!(c.setup().max_request, MaxRequest(fake::BIG_MAX));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_local_display_connects_by_its_abstract_socket() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        let (l, n) = (40000..65000)
            .find_map(|n| {
                let a = SocketAddr::from_abstract_name(DisplayNumber(n).abstract_name()).ok()?;
                UnixListener::bind_addr(&a).ok().map(|l| (l, n))
            })
            .expect("a free abstract name");
        let srv = thread::spawn(move || {
            let (mut s, _) = l.accept().expect("a connection");
            fake::serve_setup(&mut s, None);
        });
        let text = format!(":{n}");
        let display = DisplayName::parse(&text).expect("parses");
        assert_eq!(display.host, Host::Local);
        let c = Connection::connect(&display, None).expect("connects");
        srv.join().expect("the fake server");
        assert_eq!(c.setup().root, Window(fake::ROOT));
        assert_eq!(c.setup().max_request, MaxRequest(0xffff));
    }

    #[test]
    fn attach_fd_is_refused_and_writes_nothing() {
        let (mut c, mut server) = connected();
        let shm = MajorOpcode(130);
        let r = c.send(
            &AttachFd {
                shmseg: Seg(0x0040_0001),
                read_only: Boolean::False,
            },
            shm,
        );
        assert_eq!(r.map(|_| ()), Err(SendError::NeedsFds));
        c.send(&GetInputFocus {}, CORE).expect("fits");
        assert_eq!(c.flush().expect("flush"), Flushed::All);
        assert_eq!(fake::read_request(&mut server), [43, 0, 1, 0]);
    }

    #[test]
    fn a_cookie_opens_its_own_reply_and_refuses_another_seqs() {
        let (mut c, mut server) = connected();
        let a = c
            .send(
                &InternAtom {
                    only_if_exists: Boolean::False,
                    name: b"A",
                },
                CORE,
            )
            .expect("fits");
        let b = c
            .send(
                &InternAtom {
                    only_if_exists: Boolean::False,
                    name: b"B",
                },
                CORE,
            )
            .expect("fits");
        assert_eq!(c.flush().expect("flush"), Flushed::All);
        fake::read_request(&mut server);
        fake::read_request(&mut server);
        server
            .write_all(&fake::reply(4, &77u32.to_le_bytes()))
            .expect("the reply");
        let (seq, bytes) = loop {
            let r = c.receive().expect("receive");
            if let Some(Packet::Reply { seq, bytes }) = c.next_packet() {
                break (seq, bytes.to_vec());
            }
            if r == Receive::Drained {
                thread::yield_now();
            }
        };
        assert_eq!((a.seq(), b.seq()), (Sequence(3), Sequence(4)));
        let p = Packet::Reply { seq, bytes: &bytes };
        assert_eq!(
            a.open(p).map(|_| ()),
            Err(Mismatch::OtherSequence {
                want: Sequence(3),
                got: Sequence(4)
            })
        );
        let r: InternAtomReply = b.open(p).expect("its reply");
        assert_eq!(r.atom, Atom(77));
    }
}
