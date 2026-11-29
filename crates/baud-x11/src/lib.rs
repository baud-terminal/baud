//! **The X11 wire protocol, generated from the pinned protocol XMLs.**
//!
//! The core protocol and each extension is a module (`xproto`, `xkb`,
//! `xinput`, `present` and the rest below), which the build writes from
//! xcb-proto's XML descriptions in `protocols/`: per request a struct and
//! its encoder, per reply, event, error and struct a decoder, and per
//! resource id, enum and mask a type of its own. The codec they share is
//! `wire`. Nothing here touches a socket or a file descriptor: the
//! connection does, and a request that carries descriptors says how many
//! in its `Encoded`.
//!
//! A type whose bytes do not depend on the data is a `Copy` value with
//! public fields; one with lists is a view over its bytes, checked whole
//! when it is made, with its fields by accessor, its lists as iterators
//! and the branches of its switches as `Option` views. A Generic Event is
//! framed by its own length, beyond the 32 bytes of the others.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod client;
pub mod wire;

#[cfg(any(test, feature = "std"))]
extern crate std;
#[cfg(test)]
mod truncation;

pub use wire::{
    Boolean, Encoded, ErrorCode, FdCount, FirstEvent, GenericType, Item, List, MajorOpcode,
    Malformed, MaxRequest, MinorOpcode, Outbox, Reply, Request, TooLong, WireLen, Xid, XidValue,
};

/// Declares each generated module, written to `OUT_DIR` by the build.
macro_rules! generated {
    ($($(#[$doc:meta])* $m:ident,)*) => {$(
        $(#[$doc])*
        #[allow(
            dead_code,
            unused_variables,
            unused_assignments,
            unused_parens,
            clippy::identity_op,
            clippy::len_without_is_empty
        )]
        pub mod $m {
            use crate::wire::*;
            include!(concat!(env!("OUT_DIR"), "/", stringify!($m), ".rs"));
        }
    )*};
}

generated! {
    /// The core protocol.
    xproto,
    /// BIG-REQUESTS: requests longer than 65535 units.
    bigreq,
    /// XC-MISC: ranges of unused resource ids.
    xc_misc,
    /// The Generic Event Extension.
    ge,
    /// RENDER: pictures, glyphs and compositing.
    render,
    /// SHAPE: non-rectangular windows.
    shape,
    /// XFIXES: cursors, regions and selection notification.
    xfixes,
    /// RANDR: outputs, CRTCs and their modes.
    randr,
    /// SYNC: counters and fences.
    sync,
    /// DRI3: buffers shared as file descriptors.
    dri3,
    /// Present: pixmaps shown on a frame's schedule.
    present,
    /// MIT-SHM: images through shared memory.
    shm,
    /// XKB: the keyboard's map, names and state.
    xkb,
    /// XInput 2: devices and their events.
    xinput,
}

/// The items the XMLs describe that the build does not generate, as
/// `module::Name`.
pub const SKIPPED: &[&str] = include!(concat!(env!("OUT_DIR"), "/skipped.rs"));
