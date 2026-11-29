//! **Resource ids.** The setup gives the client a base and a mask: its ids
//! are the base with any value of the mask's bits, stepped by the mask's
//! lowest bit. Once those are used, XC-MISC GetXIDRange names a range of
//! ids the server has free. No id sets any of the top three bits
//! (`[[source: xorg-xproto-sect1-9]]`, the connection setup's
//! resource-id-mask).

use crate::wire::{Xid, XidValue};
use crate::xc_misc::GetXIDRangeReply;

/// The setup's resource-id-base.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct XidBase(pub u32);

/// The setup's resource-id-mask.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct XidMask(pub u32);

/// A range of free ids, from XC-MISC GetXIDRange's reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct XidRange(pub GetXIDRangeReply);

/// Every id of the base, the mask and the last range is used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct XidsExhausted;

/// An id as the allocator steps it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Raw(u32);

/// The bits no resource id sets.
const TOP: u32 = 0xe000_0000;

/// Hands out resource ids in order.
#[derive(Clone, Debug)]
pub struct XidAllocator {
    step: Raw,
    next: Option<Raw>,
    last: Raw,
}

impl XidAllocator {
    /// The ids of `base` and `mask`, from the base itself.
    pub fn new(base: XidBase, mask: XidMask) -> Self {
        let step = mask.0 & mask.0.wrapping_neg();
        XidAllocator {
            step: Raw(step),
            next: (step != 0).then_some(Raw(base.0)),
            last: Raw(base.0 | mask.0),
        }
    }

    /// The next free id, as the resource type `T`.
    pub fn allocate<T: Xid>(&mut self) -> Result<T, XidsExhausted> {
        let id = self.next.filter(|n| n <= &self.last).ok_or(XidsExhausted)?;
        if id.0 & TOP != 0 {
            self.next = None;
            return Err(XidsExhausted);
        }
        self.next = id.0.checked_add(self.step.0).map(Raw);
        Ok(T::from_wire(XidValue(id.0)))
    }

    /// Continues from the range the server named: `count` ids from
    /// `start_id`, stepped as before. An empty range leaves it exhausted.
    pub fn refill(&mut self, range: XidRange) {
        let XidRange(r) = range;
        let last = r
            .count
            .checked_sub(1)
            .and_then(|n| n.checked_mul(self.step.0))
            .and_then(|n| n.checked_add(r.start_id));
        match last {
            Some(last) => {
                self.next = Some(Raw(r.start_id));
                self.last = Raw(last);
            }
            None => self.next = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xproto::Window;

    #[test]
    fn an_id_with_a_top_bit_is_never_handed_out() {
        let mut a = XidAllocator::new(XidBase(0x2000_0000), XidMask(0x1f));
        assert_eq!(a.allocate::<Window>(), Err(XidsExhausted));
    }

    #[test]
    fn an_empty_range_leaves_it_exhausted() {
        let mut a = XidAllocator::new(XidBase(0x0040_0000), XidMask(1));
        a.refill(XidRange(GetXIDRangeReply {
            start_id: 0x0040_0010,
            count: 0,
        }));
        assert_eq!(a.allocate::<Window>(), Err(XidsExhausted));
    }
}
