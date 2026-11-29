//! **`DISPLAY`:** `[protocol/][host]:display[.screen]`, read as
//! `[[source: libxcb-xcb-util]]` reads it, and the
//! socket each form names.

use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;

/// A parsed display name: where the server is, its display number and the
/// screen to use.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DisplayName<'a> {
    /// The host part, and with it the transport.
    pub host: Host<'a>,
    /// The display number.
    pub display: DisplayNumber,
    /// The screen; 0 when the name gives none.
    pub screen: ScreenNumber,
}

/// Where the server is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Host<'a> {
    /// An empty host: the abstract socket first, then the socket's path.
    Local,
    /// The `unix/` protocol prefix, or the host `unix`: the socket's path.
    Unix,
    /// A host name or address, over TCP; an IPv6 address is written in
    /// brackets.
    Tcp(ServerHost<'a>),
}

/// A host name or address, borrowed from the display name or owned.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerHost<'a>(pub Cow<'a, str>);

/// A display number: the server's socket `X<n>`, or TCP port 6000 + n.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DisplayNumber(pub u16);

/// A screen number within a display.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ScreenNumber(pub u16);

/// A display name that does not parse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DisplayError {
    /// The name is empty.
    Empty,
    /// No `:` separates the host from the display.
    NoColon,
    /// The display is not a number, or the host is an IPv6 address without
    /// brackets.
    BadDisplay,
    /// The screen after the `.` is not a number.
    BadScreen,
}

/// A run of decimal digits that fits 16 bits.
fn number(s: &str) -> Option<DisplayNumber> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().map(DisplayNumber)
}

impl<'a> DisplayName<'a> {
    /// Reads `name`: an optional protocol before the last `/`, the host
    /// before the last `:`, then the display and an optional `.screen`.
    pub fn parse(name: &'a str) -> Result<Self, DisplayError> {
        if name.is_empty() {
            return Err(DisplayError::Empty);
        }
        let (unix, name) = match name.rfind('/') {
            Some(at) => (&name[..at] == "unix", &name[at + 1..]),
            None => (false, name),
        };
        let colon = name.rfind(':').ok_or(DisplayError::NoColon)?;
        let (host, rest) = (&name[..colon], &name[colon + 1..]);
        let (display, screen) = match rest.split_once('.') {
            Some((d, s)) => (d, Some(s)),
            None => (rest, None),
        };
        let display = number(display).ok_or(DisplayError::BadDisplay)?;
        let screen = match screen {
            Some(s) => ScreenNumber(number(s).ok_or(DisplayError::BadScreen)?.0),
            None => ScreenNumber(0),
        };
        let host = if unix || host == "unix" {
            Host::Unix
        } else if host.is_empty() {
            Host::Local
        } else if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            if v6.is_empty() {
                return Err(DisplayError::BadDisplay);
            }
            Host::Tcp(ServerHost(Cow::Borrowed(v6)))
        } else if host.contains(':') {
            return Err(DisplayError::BadDisplay);
        } else {
            Host::Tcp(ServerHost(Cow::Borrowed(host)))
        };
        Ok(DisplayName {
            host,
            display,
            screen,
        })
    }
}

impl DisplayNumber {
    /// The server's socket path, `/tmp/.X11-unix/X<n>`
    /// (`[[source: libxcb-xcb-util]]`, `unix_base`).
    pub fn unix_path(&self) -> String {
        format!("/tmp/.X11-unix/X{}", self.0)
    }

    /// The name of the server's socket in Linux's abstract namespace: the
    /// path's bytes, which the socket address puts after its leading NUL.
    pub fn abstract_name(&self) -> String {
        self.unix_path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bracketed_empty_host_is_refused() {
        assert_eq!(DisplayName::parse("[]:0"), Err(DisplayError::BadDisplay));
    }

    #[test]
    fn a_signed_display_is_not_a_number() {
        assert_eq!(DisplayName::parse(":+1"), Err(DisplayError::BadDisplay));
        assert_eq!(DisplayName::parse(":1."), Err(DisplayError::BadScreen));
    }

    #[test]
    fn the_paths_name_the_display() {
        assert_eq!(DisplayNumber(7).unix_path(), "/tmp/.X11-unix/X7");
        assert_eq!(DisplayNumber(7).abstract_name(), "/tmp/.X11-unix/X7");
    }
}
