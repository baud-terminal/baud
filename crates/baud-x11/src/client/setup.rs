//! **The connection setup** (`[[source: xorg-xproto-encoding]]`,
//! "Connection Setup"): the request the client opens with, and the
//! server's answer, told apart by its first byte.

use super::auth::AuthEntry;
use crate::wire::{Malformed, Outbox, WireLen};
use crate::xproto::{Setup, SetupAuthenticate, SetupFailed};

/// The protocol version the client speaks.
const MAJOR: u16 = 11;
const MINOR: u16 = 0;

/// The longest name or data a 16-bit length can say.
const MAX_FIELD: usize = 0xffff;

/// Writes the setup request: byte order `l`, protocol 11.0, and the
/// authorization protocol's name and data, each padded to 4 bytes; with no
/// entry, both empty.
pub fn write_setup(out: &mut Outbox, auth: Option<&AuthEntry>) {
    let (name, data) = auth.map_or((&[][..], &[][..]), |a| (a.name, a.data));
    let name = &name[..name.len().min(MAX_FIELD)];
    let data = &data[..data.len().min(MAX_FIELD)];
    let len16 = |s: &[u8]| u16::try_from(s.len()).unwrap_or(u16::MAX).to_le_bytes();
    out.put(b"l\0");
    out.put(&MAJOR.to_le_bytes());
    out.put(&MINOR.to_le_bytes());
    out.put(&len16(name));
    out.put(&len16(data));
    out.pad(2);
    out.put(name);
    out.pad(pad4(WireLen(name.len())).0);
    out.put(data);
    out.pad(pad4(WireLen(data.len())).0);
}

/// The bytes that pad `n` to a multiple of 4.
fn pad4(n: WireLen) -> WireLen {
    WireLen(n.0.wrapping_neg() & 3)
}

/// The server's answer to the setup request.
#[derive(Clone, Copy, Debug)]
pub enum SetupOutcome<'b> {
    /// The connection is open: the server's resources and screens.
    Accepted(Setup<'b>),
    /// The connection is refused, with the server's reason.
    Failed(SetupFailed<'b>),
    /// The server asks for further authentication.
    Authenticate(SetupAuthenticate<'b>),
}

impl<'b> SetupOutcome<'b> {
    /// Reads the answer: 0 is Failed, 1 is Success and 2 is Authenticate.
    pub fn parse(bytes: &'b [u8]) -> Result<Self, Malformed> {
        match bytes.first() {
            None => Err(Malformed::Short {
                need: WireLen(8),
                have: WireLen(0),
            }),
            Some(0) => SetupFailed::parse(bytes).map(SetupOutcome::Failed),
            Some(1) => Setup::parse(bytes).map(SetupOutcome::Accepted),
            Some(2) => SetupAuthenticate::parse(bytes).map(SetupOutcome::Authenticate),
            Some(_) => Err(Malformed::WrongCode),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_status_is_the_wrong_code() {
        assert!(matches!(
            SetupOutcome::parse(&[3, 0, 0, 0, 0, 0, 0, 0]),
            Err(Malformed::WrongCode)
        ));
        assert!(matches!(
            SetupOutcome::parse(&[]),
            Err(Malformed::Short { .. })
        ));
    }

    #[test]
    fn pad4_rounds_up_to_the_next_word() {
        let p: [usize; 5] = [0, 3, 2, 1, 0];
        for (n, want) in p.iter().enumerate() {
            assert_eq!(pad4(WireLen(n)), WireLen(*want));
        }
    }
}
