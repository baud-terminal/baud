//! **Cookies.** A request with a reply answers a `Cookie` for it, and only
//! the reply with the cookie's sequence number opens it, through the
//! request's own reply decoder.

use core::marker::PhantomData;

use super::inbox::Packet;
use super::sequence::Sequence;
use crate::wire::{Malformed, Reply, Request};

/// The claim on the reply to one sent request.
#[derive(Debug)]
pub struct Cookie<Q: Request> {
    pub(crate) seq: Sequence,
    pub(crate) _request: PhantomData<Q>,
}

/// A packet a cookie does not open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mismatch {
    /// The packet is an event or an error, not a reply.
    NotAReply,
    /// A reply to another request.
    OtherSequence {
        /// The cookie's request.
        want: Sequence,
        /// The request the reply answers.
        got: Sequence,
    },
    /// The reply's bytes do not decode as the request's reply.
    Malformed(Malformed),
}

impl<Q: Request> Cookie<Q> {
    /// The sequence number of the request the cookie is for.
    pub fn seq(&self) -> Sequence {
        self.seq
    }

    /// The reply in `packet`, when it answers this cookie's request.
    pub fn open<'b>(self, packet: Packet<'b>) -> Result<Q::Reply<'b>, Mismatch>
    where
        Q::Reply<'b>: Reply<'b>,
    {
        match packet {
            Packet::Reply { seq, bytes } if seq == self.seq => {
                <Q::Reply<'b> as Reply<'b>>::parse(bytes).map_err(Mismatch::Malformed)
            }
            Packet::Reply { seq, .. } => Err(Mismatch::OtherSequence {
                want: self.seq,
                got: seq,
            }),
            _ => Err(Mismatch::NotAReply),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xproto::{InternAtom, InternAtomReply};
    use alloc::vec;

    fn cookie(seq: Sequence) -> Cookie<InternAtom<'static>> {
        Cookie {
            seq,
            _request: PhantomData,
        }
    }

    fn reply() -> alloc::vec::Vec<u8> {
        let mut b = vec![0u8; 32];
        b[0] = 1;
        b[8] = 39;
        b
    }

    #[test]
    fn a_cookie_opens_its_own_reply() {
        let b = reply();
        let p = Packet::Reply {
            seq: Sequence(7),
            bytes: &b,
        };
        let r: InternAtomReply = cookie(Sequence(7)).open(p).expect("its reply");
        assert_eq!(r.atom.0, 39);
    }

    #[test]
    fn a_cookie_refuses_another_requests_reply() {
        let b = reply();
        let p = Packet::Reply {
            seq: Sequence(8),
            bytes: &b,
        };
        assert_eq!(
            cookie(Sequence(7)).open(p).map(|_| ()),
            Err(Mismatch::OtherSequence {
                want: Sequence(7),
                got: Sequence(8)
            })
        );
        let e = Packet::Event { bytes: &b };
        assert_eq!(
            cookie(Sequence(7)).open(e).map(|_| ()),
            Err(Mismatch::NotAReply)
        );
    }
}
