//! **A fixed pool of slots lent between two threads**: the filling end takes
//! a free slot, fills it and hands it to the ready end, which reads it and
//! gives it back. Each slot is made once, when the pool is, and moves between
//! the ends by value, so nothing is copied and nothing is allocated after.
//!
//! **Neither end waits**: [`Filling::lend`] answers none when every slot is
//! out, and [`Ready::take`] none when nothing is ready. A full pool lends
//! nothing rather than block, and its holder does the work some other way.
//!
//! Every slot is in exactly one place at a time -- free, being filled, ready
//! or being read -- and each channel holds at most every slot, so a hand-on
//! always finds room.

use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};

/// **One slot of the pool**, owned by whichever end holds it.
pub struct Slot<S>(Box<S>);

impl<S> std::ops::Deref for Slot<S> {
    type Target = S;
    fn deref(&self) -> &S {
        &self.0
    }
}

impl<S> std::ops::DerefMut for Slot<S> {
    fn deref_mut(&mut self) -> &mut S {
        &mut self.0
    }
}

/// **The end that fills slots**: a raster worker's.
pub struct Filling<S> {
    free: Receiver<Slot<S>>,
    ready: SyncSender<Slot<S>>,
}

/// **The end that reads filled slots and gives them back**: the frame's.
pub struct Ready<S> {
    ready: Receiver<Slot<S>>,
    free: SyncSender<Slot<S>>,
}

/// **A pool of `slots`**, every one free, and its two ends.
pub fn coverage_pool<S>(slots: Vec<S>) -> (Filling<S>, Ready<S>) {
    let n = slots.len();
    let (free_tx, free_rx) = sync_channel(n);
    let (ready_tx, ready_rx) = sync_channel(n);
    for s in slots {
        // The channel holds every slot, so the first fill always finds room.
        let _ = free_tx.try_send(Slot(Box::new(s)));
    }
    (
        Filling {
            free: free_rx,
            ready: ready_tx,
        },
        Ready {
            ready: ready_rx,
            free: free_tx,
        },
    )
}

/// **What a hand-on found**: room, or the other end gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handed {
    /// The slot is with the other end.
    On,
    /// The other end is dropped, and the slot with it.
    Gone,
}

fn hand<S>(to: &SyncSender<Slot<S>>, slot: Slot<S>) -> Handed {
    match to.try_send(slot) {
        Ok(()) => Handed::On,
        // Each channel holds every slot, so it is never full; a disconnect
        // is the other end dropped.
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => Handed::Gone,
    }
}

impl<S> Filling<S> {
    /// **A free slot to fill**, or none while every slot is out.
    pub fn lend(&mut self) -> Option<Slot<S>> {
        self.free.try_recv().ok()
    }

    /// **`slot`, filled, handed to the ready end.**
    pub fn ready(&mut self, slot: Slot<S>) -> Handed {
        hand(&self.ready, slot)
    }
}

impl<S> Ready<S> {
    /// **The next filled slot**, or none while nothing is ready.
    pub fn take(&mut self) -> Option<Slot<S>> {
        self.ready.try_recv().ok()
    }

    /// **`slot`, read, given back to be filled again.**
    pub fn free(&mut self, slot: Slot<S>) -> Handed {
        hand(&self.free, slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A pool whose slots are all lent lends nothing**: two slots, two
    /// lent, and the third ask answers none rather than wait.
    #[test]
    fn a_full_pool_lends_nothing() {
        let (mut filling, _ready) = coverage_pool(vec![0_u8; 2]);
        let first = filling.lend();
        let second = filling.lend();
        assert!(first.is_some() && second.is_some(), "both slots lent");
        assert!(filling.lend().is_none(), "a full pool lends nothing");
    }

    /// **A slot read and given back is lent again, the same storage**: one
    /// slot filled, handed on, taken, given back, and lent again at the
    /// address it had, so it moved and was never copied.
    #[test]
    fn a_ready_slot_returns_to_filling() {
        let (mut filling, mut ready) = coverage_pool(vec![0_u8; 1]);
        let mut slot = filling.lend().expect("the one slot");
        *slot = 7;
        let at: *const u8 = &*slot;
        assert_eq!(filling.ready(slot), Handed::On);
        assert!(filling.lend().is_none(), "the slot is out");
        let taken = ready.take().expect("the filled slot");
        assert_eq!(*taken, 7, "read as filled");
        assert_eq!(ready.free(taken), Handed::On);
        let again = filling.lend().expect("lent again");
        assert!(std::ptr::eq(&*again, at), "the same storage, not a copy");
    }
}
