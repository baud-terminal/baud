//! A fake X server for the connection's tests: the server's side of the
//! setup, BIG-REQUESTS and events, written from the encoding tables of
//! `[[source: xorg-xproto-encoding]]` ("Connection Setup") and
//! `[[source: xorg-bigreqsproto]]`.

#![allow(dead_code)]

use std::io::{Read, Write};
// The library's unit tests include this file into a `no_std` crate.
#[allow(unused_imports)]
use std::{vec, vec::Vec};

/// The root window of the one screen.
pub const ROOT: u32 = 0x0000_0123;
/// The root window's visual, TrueColor of depth 24.
pub const ROOT_VISUAL: u32 = 0x21;
/// The TrueColor visual of depth 32.
pub const ARGB_VISUAL: u32 = 0x22;
/// The resource-id-base.
pub const BASE: u32 = 0x0040_0000;
/// The resource-id-mask.
pub const MASK: u32 = 0x001f_ffff;
/// BigReqEnable's maximum-request-length.
pub const BIG_MAX: u32 = 0x003f_ffff;
/// BIG-REQUESTS present, at this major opcode.
pub const BIGREQ: Option<u8> = Some(133);
/// The events that make 64 KiB.
pub const DRAIN_EVENTS: usize = 2048;

/// The client's setup request with no authorization: `l`, unused, 11, 0,
/// two empty lengths and two unused bytes.
pub const NO_AUTH_SETUP: [u8; 12] = [0x6c, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0];

fn word(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// A VISUALTYPE: id, class TrueColor, 8 bits per RGB value, 256 colormap
/// entries, the masks, 4 unused.
fn truecolor(id: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend(word(id));
    v.extend([4, 8]);
    v.extend(256u16.to_le_bytes());
    v.extend(word(0x00ff_0000));
    v.extend(word(0x0000_ff00));
    v.extend(word(0x0000_00ff));
    v.extend([0; 4]);
    v
}

/// A DEPTH with one TrueColor visual: depth, unused, one visual, 4 unused.
fn depth(d: u8, visual: u32) -> Vec<u8> {
    let mut v = vec![d, 0];
    v.extend(1u16.to_le_bytes());
    v.extend([0; 4]);
    v.extend(truecolor(visual));
    v
}

/// The server's Success answer: one pixmap format, one screen with depths
/// 24 and 32.
pub fn setup_accepted() -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(word(7));
    b.extend(word(BASE));
    b.extend(word(MASK));
    b.extend(word(0));
    b.extend(4u16.to_le_bytes());
    b.extend(0xffffu16.to_le_bytes());
    b.extend([1, 1, 0, 0, 32, 32, 8, 255]);
    b.extend([0; 4]);
    b.extend(*b"fake");
    b.extend([24, 32, 32, 0, 0, 0, 0, 0]);
    b.extend(word(ROOT));
    b.extend(word(0x20));
    b.extend(word(0x00ff_ffff));
    b.extend(word(0));
    b.extend(word(0));
    for v in [1920u16, 1080, 508, 286, 1, 1] {
        b.extend(v.to_le_bytes());
    }
    b.extend(word(ROOT_VISUAL));
    b.extend([0, 0, 24, 2]);
    b.extend(depth(24, ROOT_VISUAL));
    b.extend(depth(32, ARGB_VISUAL));
    let mut out = vec![1, 0];
    out.extend(11u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(u16::try_from(b.len() / 4).unwrap().to_le_bytes());
    out.extend(b);
    out
}

/// The server's Failed answer, with `reason`.
pub fn setup_failed(reason: &[u8]) -> Vec<u8> {
    let padded = reason.len().div_ceil(4) * 4;
    let mut out = vec![0, u8::try_from(reason.len()).unwrap()];
    out.extend(11u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(u16::try_from(padded / 4).unwrap().to_le_bytes());
    out.extend(reason);
    out.resize(8 + padded, 0);
    out
}

/// Reads one request: its 4-byte header, the extended length when the
/// short one is 0, and the rest.
pub fn read_request(s: &mut impl Read) -> Vec<u8> {
    let mut r = vec![0u8; 4];
    s.read_exact(&mut r).expect("a request header");
    let mut units = usize::from(u16::from_le_bytes([r[2], r[3]]));
    if units == 0 {
        let mut ext = [0u8; 4];
        s.read_exact(&mut ext).expect("the extended length");
        r.extend(ext);
        units = usize::try_from(u32::from_le_bytes(ext)).unwrap();
    }
    let have = r.len();
    r.resize(units * 4, 0);
    s.read_exact(&mut r[have..]).expect("the request's body");
    r
}

/// A 32-byte reply to request `seq`, its bytes from 8 on given.
pub fn reply(seq: u16, tail: &[u8]) -> Vec<u8> {
    let mut r = vec![1, 0];
    r.extend(seq.to_le_bytes());
    r.extend(word(0));
    r.extend(tail);
    r.resize(32, 0);
    r
}

/// `n` KeyPress events, each 32 bytes.
pub fn events(n: usize) -> Vec<u8> {
    let mut e = Vec::with_capacity(n * 32);
    for _ in 0..n {
        let mut one = [0u8; 32];
        one[0] = 2;
        e.extend(one);
    }
    e
}

/// The server's half of the setup: reads the client's request and answers
/// Success, then answers QueryExtension for BIG-REQUESTS (request 1) and,
/// when `big` names its opcode, Enable (request 2). Answers the client's
/// setup request.
pub fn serve_setup<S: Read + Write>(s: &mut S, big: Option<u8>) -> Vec<u8> {
    let mut hello = vec![0u8; 12];
    s.read_exact(&mut hello).expect("the setup request");
    let n = usize::from(u16::from_le_bytes([hello[6], hello[7]])).div_ceil(4) * 4;
    let d = usize::from(u16::from_le_bytes([hello[8], hello[9]])).div_ceil(4) * 4;
    hello.resize(12 + n + d, 0);
    s.read_exact(&mut hello[12..]).expect("the authorization");
    s.write_all(&setup_accepted()).expect("the answer");
    let q = read_request(s);
    assert_eq!(q[0], 98, "QueryExtension");
    assert_eq!(&q[8..20], b"BIG-REQUESTS");
    let tail = match big {
        Some(major) => [1, major, 0, 0],
        None => [0; 4],
    };
    s.write_all(&reply(1, &tail))
        .expect("QueryExtension's reply");
    if let Some(major) = big {
        let e = read_request(s);
        assert_eq!(e, [major, 0, 1, 0], "BigReqEnable");
        s.write_all(&reply(2, &word(BIG_MAX)))
            .expect("Enable's reply");
    }
    hello
}
