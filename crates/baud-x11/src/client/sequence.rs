//! **Sequence numbers.** The server numbers the requests of a connection
//! from 1 and reports the low 16 bits in each reply, event and error; the
//! client widens them against the last request it sent.

/// A request's sequence number, counted from 1 without wrapping.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Sequence(pub u64);

/// A sequence number as a packet carries it: the low 16 bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct WireSequence(pub u16);

/// The requests a connection has sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sequences {
    last: Sequence,
}

impl Sequences {
    /// No request sent yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one request sent, and answers its number.
    pub fn sent(&mut self) -> Sequence {
        self.last = Sequence(self.last.0 + 1);
        self.last
    }

    /// The last request sent.
    pub fn last(&self) -> Sequence {
        self.last
    }

    /// The full number whose low 16 bits are `wire`: the latest one not
    /// after the last request sent, since a packet answers a request
    /// already made.
    pub fn widen(&self, wire: WireSequence) -> Sequence {
        let c = (self.last.0 & !0xffff) | u64::from(wire.0);
        if c > self.last.0 {
            Sequence(c.checked_sub(0x1_0000).unwrap_or(c))
        } else {
            Sequence(c)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_before_any_request_is_taken_as_it_is() {
        assert_eq!(Sequences::new().widen(WireSequence(5)), Sequence(5));
    }
}
