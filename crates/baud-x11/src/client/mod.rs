//! **The client side of a connection.** The sans-IO half reads `DISPLAY`
//! and the Xauthority file, writes the setup request and reads its
//! outcome, allocates resource ids, widens sequence numbers and frames the
//! received bytes into packets, without touching a socket. The `std`
//! feature adds `Connection`, the I/O half over a Unix or TCP socket.

mod auth;
mod cookie;
mod display;
mod inbox;
#[cfg(feature = "std")]
mod io;
mod sequence;
mod setup;
mod xid;

pub use auth::{AuthEntries, AuthEntry, AuthFamily, AuthPath, best_entry};
pub use cookie::{Cookie, Mismatch};
pub use display::{DisplayError, DisplayName, DisplayNumber, Host, ScreenNumber, ServerHost};
pub use inbox::{Inbox, Packet, XError};
#[cfg(feature = "std")]
pub use io::{
    ConnectError, Connection, Flushed, Receive, ScreenInfo, SendError, SetupInfo, Transport,
};
pub use sequence::{Sequence, Sequences, WireSequence};
pub use setup::{SetupOutcome, write_setup};
pub use xid::{XidAllocator, XidBase, XidMask, XidRange, XidsExhausted};
