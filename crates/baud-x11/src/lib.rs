//! **The X11 wire protocol, generated from the pinned protocol XMLs.**
//!
//! The core protocol and each extension is a module (`xproto`, `bigreq`,
//! `xc_misc`, `ge`), which the build writes from xcb-proto's XML
//! descriptions in `protocols/`: per request a struct and its encoder, per
//! reply, event, error and struct a decoder, and per resource id, enum and
//! mask a type of its own. The codec they share is `wire`. Nothing here
//! touches a socket or a file descriptor: the connection does, and a
//! request that carries descriptors says how many in its `Encoded`.
//!
//! A type whose bytes do not depend on the data is a `Copy` value with
//! public fields; one with lists is a view over its bytes, checked whole
//! when it is made, with its fields by accessor and its lists as
//! iterators.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod wire;

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod truncation;

pub use wire::{
    Boolean, Encoded, FdCount, Item, List, MajorOpcode, Malformed, MaxRequest, MinorOpcode, Outbox,
    Request, TooLong, WireLen,
};

/// The core protocol.
#[allow(
    dead_code,
    unused_variables,
    unused_assignments,
    unused_parens,
    clippy::identity_op
)]
pub mod xproto {
    use crate::wire::*;
    include!(concat!(env!("OUT_DIR"), "/xproto.rs"));
}

/// BIG-REQUESTS: requests longer than 65535 units.
#[allow(
    dead_code,
    unused_variables,
    unused_assignments,
    unused_parens,
    clippy::identity_op
)]
pub mod bigreq {
    use crate::wire::*;
    include!(concat!(env!("OUT_DIR"), "/bigreq.rs"));
}

/// XC-MISC: ranges of unused resource ids.
#[allow(
    dead_code,
    unused_variables,
    unused_assignments,
    unused_parens,
    clippy::identity_op
)]
pub mod xc_misc {
    use crate::wire::*;
    include!(concat!(env!("OUT_DIR"), "/xc_misc.rs"));
}

/// The Generic Event Extension.
#[allow(
    dead_code,
    unused_variables,
    unused_assignments,
    unused_parens,
    clippy::identity_op
)]
pub mod ge {
    use crate::wire::*;
    include!(concat!(env!("OUT_DIR"), "/ge.rs"));
}

/// The items the XMLs describe that the build does not generate, as
/// `module::Name`.
pub const SKIPPED: &[&str] = include!(concat!(env!("OUT_DIR"), "/skipped.rs"));
