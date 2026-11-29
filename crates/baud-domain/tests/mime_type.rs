//! The MIME types of a kitty clipboard write, `[[source: kitty-clipboard]]`.

use baud_domain::{KittyWriteStatus, MimePart, MimeParts, MimeRefusal, MimeType};

/// **A `MimeType` is built only by `parse`, which refuses a malformed type
/// (`EINVAL`) and an overlong one (`EFBIG`)**, and a write holds at most
/// sixteen parts.
#[test]
fn a_mime_type_is_built_only_by_parse() {
    for ok in [
        &b"text/plain"[..],
        b"image/png",
        b"text/plain;charset=utf-8",
        b"application/vnd.oasis.opendocument.text",
        b"x-special/gnome-copied-files",
        b"TEXT/Plain",
    ] {
        let m = MimeType::parse(ok).expect("a type");
        assert_eq!(m.as_bytes(), ok);
    }
    let m = MimeType::parse(b"text/plain;charset=utf-8").expect("a type");
    assert_eq!(m.essence(), b"text/plain");
    for bad in [
        &b""[..],
        b"text",
        b"/plain",
        b"text/",
        b"text/plain/x",
        b"text /plain",
        b"te xt/plain",
        b"text/plain\n",
        b"text/plain; charset=utf-8",
        b"text/pl\xc3\xa9in",
        b".text/plain",
        b"text/\x00plain",
    ] {
        assert_eq!(MimeType::parse(bad), Err(MimeRefusal::Malformed), "{bad:?}");
    }
    let mut long = b"text/".to_vec();
    long.resize(256, b'a');
    assert!(MimeType::parse(&long).is_ok());
    long.push(b'a');
    assert_eq!(MimeType::parse(&long), Err(MimeRefusal::TooLong));

    assert_eq!(MimeRefusal::Malformed.status(), KittyWriteStatus::Einval);
    assert_eq!(MimeRefusal::TooLong.status(), KittyWriteStatus::Efbig);
    assert_eq!(MimeRefusal::TooMany.status(), KittyWriteStatus::Efbig);

    let part = MimePart {
        mime: MimeType::parse(b"text/plain").expect("a type"),
        data: b"x",
    };
    let sixteen = [part; 16];
    assert_eq!(MimeParts::new(&sixteen).map(|p| p.parts().len()), Ok(16));
    let seventeen = [part; 17];
    assert_eq!(MimeParts::new(&seventeen), Err(MimeRefusal::TooMany));

    let tokens = [
        (KittyWriteStatus::Done, &b"DONE"[..]),
        (KittyWriteStatus::Einval, b"EINVAL"),
        (KittyWriteStatus::Efbig, b"EFBIG"),
        (KittyWriteStatus::Eperm, b"EPERM"),
        (KittyWriteStatus::Ebusy, b"EBUSY"),
        (KittyWriteStatus::Eio, b"EIO"),
        (KittyWriteStatus::Enosys, b"ENOSYS"),
    ];
    for (status, token) in tokens {
        assert_eq!(status.token(), token);
    }
}
