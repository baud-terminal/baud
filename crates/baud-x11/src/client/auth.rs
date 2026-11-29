//! **The Xauthority file:** its entries as `[[source: libxau-auread]]`
//! reads them, the one `[[source: libxau-augetbest]]` picks for a display,
//! and where the file is (`[[source: libxau-aufilename]]`).

use alloc::format;
use alloc::vec::Vec;

/// The address family an entry is for (`[[source: libxau-xauth-h]]`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AuthFamily {
    /// An IPv4 address, 0.
    Internet,
    /// An IPv6 address, 6.
    Internet6,
    /// A host name, for a local connection, 256.
    Local,
    /// Any address, 65535.
    Wild,
    /// A family the client does not use.
    Other(u16),
}

impl AuthFamily {
    /// The family the file's big-endian bytes name.
    fn of(b: [u8; 2]) -> Self {
        match u16::from_be_bytes(b) {
            0 => AuthFamily::Internet,
            6 => AuthFamily::Internet6,
            256 => AuthFamily::Local,
            65535 => AuthFamily::Wild,
            v => AuthFamily::Other(v),
        }
    }
}

/// One entry: the address and display it is for, and its protocol's name
/// and data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AuthEntry<'b> {
    /// The address family.
    pub family: AuthFamily,
    /// The address, in the family's form.
    pub address: &'b [u8],
    /// The display number in decimal, or empty for every display.
    pub number: &'b [u8],
    /// The protocol's name.
    pub name: &'b [u8],
    /// The protocol's data: for MIT-MAGIC-COOKIE-1, the cookie.
    pub data: &'b [u8],
}

/// The entries of an Xauthority file's bytes, in order. An entry cut short
/// ends the iteration.
#[derive(Clone, Debug)]
pub struct AuthEntries<'b> {
    bytes: &'b [u8],
}

impl<'b> AuthEntries<'b> {
    /// The entries in `bytes`.
    pub fn new(bytes: &'b [u8]) -> Self {
        AuthEntries { bytes }
    }

    /// Two bytes from the front.
    fn pair(&mut self) -> Option<[u8; 2]> {
        let (&[a, b], rest) = self.bytes.split_first_chunk::<2>()?;
        self.bytes = rest;
        Some([a, b])
    }

    /// A counted string: its big-endian 16-bit length, then its bytes.
    fn counted(&mut self) -> Option<&'b [u8]> {
        let n = usize::from(u16::from_be_bytes(self.pair()?));
        let (s, rest) = self.bytes.split_at_checked(n)?;
        self.bytes = rest;
        Some(s)
    }

    fn entry(&mut self) -> Option<AuthEntry<'b>> {
        Some(AuthEntry {
            family: AuthFamily::of(self.pair()?),
            address: self.counted()?,
            number: self.counted()?,
            name: self.counted()?,
            data: self.counted()?,
        })
    }
}

impl<'b> Iterator for AuthEntries<'b> {
    type Item = AuthEntry<'b>;
    fn next(&mut self) -> Option<AuthEntry<'b>> {
        let e = self.entry();
        if e.is_none() {
            self.bytes = &[];
        }
        e
    }
}

/// The one protocol the setup request sends.
const MIT_MAGIC_COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// The first entry for `display` at `address` in `family`: the family and
/// address match or either family is `Wild`, the number matches or is
/// empty, and the protocol is MIT-MAGIC-COOKIE-1.
pub fn best_entry<'b>(
    entries: impl IntoIterator<Item = AuthEntry<'b>>,
    display: super::DisplayNumber,
    family: AuthFamily,
    address: &[u8],
) -> Option<AuthEntry<'b>> {
    let number = format!("{}", display.0);
    entries.into_iter().find(|e| {
        (family == AuthFamily::Wild
            || e.family == AuthFamily::Wild
            || (e.family == family && e.address == address))
            && (e.number.is_empty() || e.number == number.as_bytes())
            && e.name == MIT_MAGIC_COOKIE
    })
}

/// Where the Xauthority file is: `XAUTHORITY` when it is set, otherwise
/// `.Xauthority` in `HOME`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AuthPath(pub Vec<u8>);

impl AuthPath {
    /// The path, from the values of `XAUTHORITY` and `HOME`; none when
    /// neither is set.
    pub fn new(xauthority: Option<&[u8]>, home: Option<&[u8]>) -> Option<AuthPath> {
        if let Some(x) = xauthority {
            return Some(AuthPath(x.to_vec()));
        }
        let home = home?;
        let mut p = home.to_vec();
        if home != b"/" {
            p.push(b'/');
        }
        p.extend_from_slice(b".Xauthority");
        Some(AuthPath(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_at_the_root_takes_no_second_slash() {
        assert_eq!(
            AuthPath::new(None, Some(b"/")),
            Some(AuthPath(b"/.Xauthority".to_vec()))
        );
        assert_eq!(AuthPath::new(None, None), None);
    }

    #[test]
    fn an_unknown_family_keeps_its_value() {
        assert_eq!(AuthFamily::of([0, 254]), AuthFamily::Other(254));
    }
}
