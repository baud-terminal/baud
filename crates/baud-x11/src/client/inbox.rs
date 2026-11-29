//! **The receive buffer.** Bytes go in as the transport reads them and
//! come out as whole packets: a reply or a Generic Event is 32 + 4·length
//! bytes, every other event and every error is 32
//! (`[[source: xorg-xproto-encoding]]`). A packet that has not all arrived
//! stays for the next fill.

use alloc::vec;
use alloc::vec::Vec;

use super::sequence::{Sequence, Sequences, WireSequence};
use crate::wire::{ErrorCode, GenericType, MajorOpcode, MinorOpcode, WireLen, r16, r32};

/// The buffer's size before a packet longer than it arrives.
const INBOX: usize = 64 * 1024;

/// A Generic Event's code, the bit SendEvent sets aside.
const GENERIC: u8 = 35;

/// One received packet, borrowed from the inbox.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Packet<'b> {
    /// A reply to the request numbered `seq`.
    Reply {
        /// The request it answers.
        seq: Sequence,
        /// Its bytes, header included.
        bytes: &'b [u8],
    },
    /// A 32-byte event.
    Event {
        /// Its 32 bytes.
        bytes: &'b [u8],
    },
    /// A Generic Event: the extension's major opcode, its event type and
    /// its bytes.
    Generic {
        /// The extension's major opcode.
        major: MajorOpcode,
        /// The event's type within the extension.
        evtype: GenericType,
        /// Its bytes, header included.
        bytes: &'b [u8],
    },
    /// An error.
    Error(XError),
}

/// An error: the request it answers, its code and the request's opcodes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct XError {
    /// The request that failed.
    pub seq: Sequence,
    /// The error's code.
    pub code: ErrorCode,
    /// The failed request's major opcode.
    pub major: MajorOpcode,
    /// The failed request's minor opcode.
    pub minor: MinorOpcode,
}

/// Received bytes not yet taken as packets.
#[derive(Clone, Debug)]
pub struct Inbox {
    buf: Vec<u8>,
    head: WireLen,
    tail: WireLen,
}

impl Default for Inbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Inbox {
    /// An empty inbox.
    pub fn new() -> Self {
        Inbox {
            buf: vec![0; INBOX],
            head: WireLen(0),
            tail: WireLen(0),
        }
    }

    /// The bytes of the packet at the head, once its header has arrived.
    fn pending(&self) -> Option<WireLen> {
        let b = self.buf.get(self.head.0..self.tail.0)?;
        if b.len() < 32 {
            return None;
        }
        let long = b[0] == 1 || b[0] & 0x7f == GENERIC;
        if !long {
            return Some(WireLen(32));
        }
        usize::try_from(r32(b, 4))
            .ok()
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(32))
            .map(WireLen)
    }

    /// Where the next read goes: after what has arrived, with the bytes
    /// already taken moved out of the way and room for the whole of a
    /// packet longer than the buffer. Empty when unread packets fill it.
    pub fn space(&mut self) -> &mut [u8] {
        if self.head == self.tail {
            self.head = WireLen(0);
            self.tail = WireLen(0);
        }
        let need = self.pending().map_or(0, |n| n.0);
        let cramped =
            self.tail.0 == self.buf.len() || self.head.0.saturating_add(need) > self.buf.len();
        if cramped && self.head.0 > 0 {
            self.buf.copy_within(self.head.0..self.tail.0, 0);
            self.tail = WireLen(self.tail.0 - self.head.0);
            self.head = WireLen(0);
        }
        if need > self.buf.len() {
            self.buf.resize(need, 0);
        }
        &mut self.buf[self.tail.0..]
    }

    /// Counts `n` bytes the transport read into `space`.
    pub fn filled(&mut self, n: WireLen) {
        self.tail = WireLen(self.tail.0.saturating_add(n.0).min(self.buf.len()));
    }

    /// The next whole packet, its sequence number widened against `seqs`;
    /// none until all of it has arrived.
    pub fn next_packet(&mut self, seqs: &Sequences) -> Option<Packet<'_>> {
        let need = self.pending()?;
        let start = self.head.0;
        let end = start.checked_add(need.0).filter(|&e| e <= self.tail.0)?;
        self.head = WireLen(end);
        let b = &self.buf[start..end];
        let seq = seqs.widen(WireSequence(r16(b, 2)));
        Some(match b[0] {
            0 => Packet::Error(XError {
                seq,
                code: ErrorCode(b[1]),
                major: MajorOpcode(b[10]),
                minor: MinorOpcode(b[8]),
            }),
            1 => Packet::Reply { seq, bytes: b },
            c if c & 0x7f == GENERIC => Packet::Generic {
                major: MajorOpcode(b[1]),
                evtype: GenericType(r16(b, 8)),
                bytes: b,
            },
            _ => Packet::Event { bytes: b },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_longer_than_the_buffer_grows_it() {
        let mut inbox = Inbox::new();
        let seqs = Sequences::new();
        let units = u32::try_from(INBOX).unwrap();
        let mut reply = vec![0u8; 32 + 4 * INBOX];
        reply[0] = 1;
        reply[4..8].copy_from_slice(&units.to_le_bytes());
        let mut fed = 0;
        while fed < reply.len() {
            let s = inbox.space();
            assert!(!s.is_empty());
            let n = s.len().min(reply.len() - fed);
            s[..n].copy_from_slice(&reply[fed..fed + n]);
            inbox.filled(WireLen(n));
            fed += n;
        }
        match inbox.next_packet(&seqs) {
            Some(Packet::Reply { bytes, .. }) => assert_eq!(bytes.len(), reply.len()),
            other => panic!("{other:?}"),
        }
    }
}
