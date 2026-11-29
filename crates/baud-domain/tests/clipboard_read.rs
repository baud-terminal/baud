//! A clipboard read request, its grants and its reply bodies.

use baud_domain::{
    ClaimedName, ClipLoc, KittyReadStatus, MimeList, MimeType, MimeTypeBuf, OneTime, Password,
    ReadAnswer, ReadGrant, ReadRequest, ReplyId, Selection,
};

#[test]
fn an_id_keeps_only_the_spec_set() {
    let id = ReplyId::new(b"a$b(c)-_+.Z9 \x1b").expect("fits");
    assert_eq!(id.as_bytes(), b"abc-_+.Z9");
    assert!(
        ReplyId::new(&[b'a'; 129]).is_none(),
        "too long is refused, not cut"
    );
    assert_eq!(
        ReplyId::new(&[b'a'; 128]).expect("fits").as_bytes().len(),
        128
    );
    assert_eq!(ReplyId::new(b"").expect("fits").as_bytes(), b"");
}

#[test]
fn a_password_without_a_name_is_no_password() {
    let pw = Password::new(b"c2VjcmV0").expect("a password");
    let bare = ReadRequest::new(
        MimeList::List,
        ClipLoc::Clipboard,
        Some(pw.clone()),
        None,
        ReplyId::new(b"").expect("fits"),
    );
    assert!(bare.pw().is_none());
    let named = ReadRequest::new(
        MimeList::List,
        ClipLoc::Primary,
        Some(pw.clone()),
        Some(ClaimedName::new(b"editor")),
        ReplyId::new(b"").expect("fits"),
    );
    assert_eq!(named.pw(), Some(&pw));
    assert_eq!(named.name().map(ClaimedName::escaped), Some("editor"));
    assert_eq!(named.loc(), ClipLoc::Primary);
    assert!(Password::new(b"").is_none(), "an empty pw is no pw");
}

#[test]
fn the_name_is_cut_at_forty_characters_on_a_cluster_boundary() {
    let long = "a".repeat(50);
    assert_eq!(ClaimedName::new(long.as_bytes()).escaped(), "a".repeat(40));
    let straddles = format!("{}e\u{301}x", "a".repeat(39));
    assert_eq!(
        ClaimedName::new(straddles.as_bytes()).escaped(),
        "a".repeat(39)
    );
    let fits = format!("{}e\u{301}", "a".repeat(38));
    assert_eq!(ClaimedName::new(fits.as_bytes()).escaped(), fits);
}

#[test]
fn controls_and_bidi_controls_show_as_replacement() {
    assert_eq!(
        ClaimedName::new(b"a\x1bb\xc2\x9bc\x7fd\x00").escaped(),
        "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}"
    );
    let bidi = "x\u{202e}y\u{2066}z\u{200f}w\u{61c}";
    assert_eq!(
        ClaimedName::new(bidi.as_bytes()).escaped(),
        "x\u{fffd}y\u{fffd}z\u{fffd}w\u{fffd}"
    );
    assert_eq!(ClaimedName::new(b"a\xffb").escaped(), "a\u{fffd}b");
}

#[test]
fn a_password_and_a_one_time_debug_redacted() {
    let s = format!("{:?}", Password::new(b"hunter2").expect("a password"));
    assert!(!s.contains("hunter2") && s.contains("redacted"), "{s}");
    let o = OneTime::from_random([0x41; 16]);
    let t = o.text();
    let s = format!("{o:?}");
    assert!(
        !s.contains(core::str::from_utf8(&t).expect("hex")) && s.contains("redacted"),
        "{s}"
    );
}

#[test]
fn passwords_compare_by_content() {
    let p = |b: &[u8]| Password::new(b).expect("a password");
    assert_eq!(p(b"abc"), p(b"abc"));
    assert_ne!(p(b"abc"), p(b"abd"));
    assert_ne!(p(b"abc"), p(b"abc\0"));
    assert_ne!(p(b"ab"), p(b"abc"));
}

#[test]
fn a_one_time_matches_its_own_text_only() {
    let o = OneTime::from_random([0x5a; 16]);
    let t = o.text();
    assert_eq!(t.len(), 32);
    assert!(o.matches(&Password::new(&t).expect("a password")));
    assert!(!o.matches(&Password::new(b"5a5a").expect("a password")));
    assert!(!OneTime::from_random([0x5b; 16]).matches(&Password::new(&t).expect("a password")));
}

#[test]
fn each_reply_body_is_exact() {
    let none = ReplyId::new(b"").expect("fits");
    let id = ReplyId::new(b"w:1").expect("fits");
    let body = |a: ReadAnswer, id: &ReplyId| a.reply(id).as_bytes().to_vec();
    assert_eq!(
        body(ReadAnswer::refused(KittyReadStatus::Eperm), &none),
        b"type=read:status=EPERM"
    );
    assert_eq!(
        body(ReadAnswer::refused(KittyReadStatus::Eperm), &id),
        b"type=read:id=w1:status=EPERM"
    );
    assert_eq!(
        body(ReadAnswer::refused(KittyReadStatus::Ebusy), &id),
        b"type=read:id=w1:status=EBUSY"
    );
    assert_eq!(
        body(ReadAnswer::refused(KittyReadStatus::Enosys), &none),
        b"type=read:status=ENOSYS"
    );
    assert_eq!(
        body(ReadAnswer::granted(&ReadGrant::Once), &none),
        b"type=read:status=OK"
    );
    let pw = Password::new(b"p").expect("a password");
    assert_eq!(
        body(ReadAnswer::granted(&ReadGrant::Session(pw)), &id),
        b"type=read:id=w1:status=OK"
    );
    assert_eq!(ReadAnswer::granted(&ReadGrant::Once).status(), None);
    assert_eq!(
        ReadAnswer::refused(KittyReadStatus::Ebusy).status(),
        Some(KittyReadStatus::Ebusy)
    );
}

#[test]
fn a_mime_type_is_a_restricted_name_pair() {
    assert!(MimeType::parse(b"text/plain").is_ok());
    assert!(MimeType::parse(b"image/svg+xml").is_ok());
    assert!(MimeType::parse(b"text/plain;charset=utf-8").is_ok());
    for bad in [
        &b"text"[..],
        b"/plain",
        b"text/",
        b"text/pl ain",
        b"te\x1bt/plain",
        b".",
        b"",
    ] {
        assert!(MimeType::parse(bad).is_err(), "{bad:?}");
    }
    let owned = MimeTypeBuf::from(MimeType::parse(b"image/png").expect("valid"));
    assert_eq!(owned.as_type().as_bytes(), b"image/png");
}

#[test]
fn a_list_request_is_its_own_variant() {
    let t = |s: &'static [u8]| MimeType::parse(s).expect("valid");
    let MimeList::Types(kinds) = MimeList::types([t(b"text/plain"), t(b"image/png")]).expect("two")
    else {
        panic!("a read of types");
    };
    let got: Vec<&[u8]> = kinds.iter().map(|m| m.as_bytes()).collect();
    assert_eq!(got, [&b"text/plain"[..], b"image/png"]);
    assert!(MimeList::types([]).is_none(), "no types is not a read");
    assert!(
        MimeList::types((0..17).map(|_| t(b"a/b"))).is_none(),
        "past MIME_PARTS_MAX"
    );
    assert!(!matches!(MimeList::List, MimeList::Types(_)));
}

#[test]
fn a_clip_loc_names_its_selection() {
    assert_eq!(Selection::from(ClipLoc::Clipboard), Selection::Clipboard);
    assert_eq!(Selection::from(ClipLoc::Primary), Selection::Primary);
}
