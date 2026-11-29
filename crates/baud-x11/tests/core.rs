//! The core protocol's goldens. Every byte string is written from the
//! encoding tables of `[[source: xorg-xproto-encoding]]` (and, for the
//! extended length, `[[source: xorg-bigreqsproto]]`), each test citing the
//! line its table starts at; none is taken from the generator's output.

use baud_x11::xproto::{
    Atom, AtomEnum, ChangeProperty, CreateWindow, CreateWindowValueList, Drawable, EventMask,
    Gcontext, GetGeometry, GetProperty, GetPropertyReply, ImageFormat, InternAtom, InternAtomReply,
    KeyButMask, KeyPressEvent, Pixmap, PropMode, PutImage, QueryExtension, SelectionNotifyEvent,
    SelectionRequestEvent, Setup, VisualClass, Visualtype, Window, WindowClass, WindowError,
};
use baud_x11::{Boolean, MajorOpcode, Malformed, MaxRequest, Outbox, Request, TooLong, bigreq};

const CORE: MajorOpcode = MajorOpcode(0);

fn encode<R: Request>(r: &R) -> Vec<u8> {
    let mut out = Outbox::new();
    let e = r.encode(&mut out, CORE).expect("fits");
    assert_eq!(e.fds.0, 0);
    out.as_bytes().to_vec()
}

/// Line 946: opcode 1, depth, length 8+n, wid, parent, x, y, width,
/// height, border-width, class, visual, value-mask, then one word per value
/// in the mask's bit order.
#[test]
fn create_window_encodes_its_value_list_in_bit_order() {
    let r = CreateWindow {
        depth: 24,
        wid: Window(0x0020_0001),
        parent: Window(0x0000_016b),
        x: -1,
        y: 2,
        width: 640,
        height: 480,
        border_width: 0,
        class: WindowClass::InputOutput,
        visual: 0x21,
        value_list: CreateWindowValueList {
            event_mask: Some(EventMask::KEY_PRESS.union(EventMask::EXPOSURE)),
            background_pixel: Some(0x00ff_ffff),
            ..Default::default()
        },
    };
    #[rustfmt::skip]
    let want = [
        1, 24, 10, 0,
        0x01, 0x00, 0x20, 0x00,
        0x6b, 0x01, 0x00, 0x00,
        0xff, 0xff, 2, 0,
        0x80, 0x02, 0xe0, 0x01,
        0, 0, 1, 0,
        0x21, 0, 0, 0,
        0x02, 0x08, 0, 0,
        0xff, 0xff, 0xff, 0x00,
        0x01, 0x80, 0x00, 0x00,
    ];
    assert_eq!(encode(&r), want);
}

/// Line 1214: opcode 18, mode, length 6+(n+p)/4, window, property, type,
/// format, 3 unused, the length in format units, the data and its pad.
#[test]
fn change_property_pads_its_data() {
    let r = ChangeProperty {
        mode: PropMode::Replace,
        window: Window(0x0020_0001),
        property: Atom(0x27),
        r#type: Atom(0x1f),
        format: 8,
        data_len: 5,
        data: b"hello",
    };
    #[rustfmt::skip]
    let want = [
        18, 0, 8, 0,
        0x01, 0x00, 0x20, 0x00,
        0x27, 0, 0, 0,
        0x1f, 0, 0, 0,
        8, 0, 0, 0,
        5, 0, 0, 0,
        b'h', b'e', b'l', b'l', b'o', 0, 0, 0,
    ];
    assert_eq!(encode(&r), want);
}

/// Line 1180: opcode 16, only-if-exists, length 2+(n+p)/4, the name's
/// length, 2 unused, the name and its pad.
#[test]
fn intern_atom_writes_the_name_length_it_takes_from_the_name() {
    let r = InternAtom {
        only_if_exists: Boolean::True,
        name: b"UTF8_STRING",
    };
    let mut want = vec![16, 1, 5, 0, 11, 0, 0, 0];
    want.extend_from_slice(b"UTF8_STRING\0");
    assert_eq!(encode(&r), want);
}

/// Line 1243: opcode 20, delete, length 6, window, property, type,
/// long-offset, long-length.
#[test]
fn get_property_encodes() {
    let r = GetProperty {
        delete: Boolean::False,
        window: Window(0x0020_0001),
        property: Atom(0x27),
        r#type: Atom(0),
        long_offset: 0,
        long_length: 0x400,
    };
    #[rustfmt::skip]
    let want = [
        20, 0, 6, 0,
        0x01, 0x00, 0x20, 0x00,
        0x27, 0, 0, 0,
        0, 0, 0, 0,
        0, 0, 0, 0,
        0x00, 0x04, 0, 0,
    ];
    assert_eq!(encode(&r), want);
}

/// Line 2487: opcode 98, unused, length 2+(n+p)/4, the name's length, 2
/// unused, the name.
#[test]
fn query_extension_encodes() {
    let r = QueryExtension {
        name: b"BIG-REQUESTS",
    };
    let mut want = vec![98, 0, 5, 0, 12, 0, 0, 0];
    want.extend_from_slice(b"BIG-REQUESTS");
    assert_eq!(encode(&r), want);
}

/// `[[source: xorg-bigreqsproto]]` line 223: the extension's major opcode,
/// bigreq opcode 0, length 1.
#[test]
fn big_req_enable_takes_the_major_opcode_it_is_given() {
    let mut out = Outbox::new();
    let e = bigreq::Enable {}
        .encode(&mut out, MajorOpcode(0x85))
        .expect("fits");
    assert_eq!(e.fds.0, 0);
    assert_eq!(out.as_bytes(), [0x85, 0, 1, 0]);
}

fn put_image(data: &[u8]) -> PutImage<'_> {
    PutImage {
        format: ImageFormat::ZPixmap,
        drawable: Drawable::from(Window(0x0020_0001)),
        gc: Gcontext(0x0020_0002),
        width: 256,
        height: 256,
        dst_x: 0,
        dst_y: 0,
        left_pad: 0,
        depth: 24,
        data,
    }
}

/// Line 2078 and `[[source: xorg-bigreqsproto]]` line 114: PutImage is 6
/// words and its data; at 65542 units it takes the extended form, a zero
/// length and then the length in a word of its own, counting that word.
#[test]
fn a_put_image_past_65535_units_takes_the_extended_length() {
    let data = vec![0xabu8; 256 * 256 * 4];
    let mut out = Outbox::new();
    out.set_max_request(MaxRequest(0x0040_0000));
    put_image(&data).encode(&mut out, CORE).expect("fits");
    let b = out.as_bytes();
    #[rustfmt::skip]
    let head = [
        72, 2, 0, 0,
        0x07, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x20, 0x00,
        0x02, 0x00, 0x20, 0x00,
        0x00, 0x01, 0x00, 0x01,
        0, 0, 0, 0,
        0, 24, 0, 0,
    ];
    assert_eq!(b[..28], head);
    assert_eq!(b.len(), 65543 * 4);
    assert!(b[28..].iter().all(|&x| x == 0xab));
}

#[test]
fn a_put_image_past_the_limit_is_too_long_and_writes_nothing() {
    let data = vec![0u8; 256 * 256 * 4];
    let mut out = Outbox::new();
    assert_eq!(put_image(&data).encode(&mut out, CORE), Err(TooLong));
    out.set_max_request(MaxRequest(65542));
    assert_eq!(put_image(&data).encode(&mut out, CORE), Err(TooLong));
    assert!(out.as_bytes().is_empty());
}

/// Lines 845-940: the success block, then the vendor and its pad, the
/// pixmap formats, and the screens with their depths and visuals.
#[test]
fn the_setup_reply_decodes_to_its_screens_depths_and_visuals() {
    #[rustfmt::skip]
    let mut b: Vec<u8> = vec![
        1, 0, 11, 0, 0, 0, 30, 0,
        0x8c, 0xa5, 0xb8, 0x00,
        0x00, 0x00, 0x20, 0x00,
        0xff, 0xff, 0x1f, 0x00,
        0x00, 0x01, 0x00, 0x00,
        5, 0, 0xff, 0xff,
        1, 1, 0, 0,
        32, 32, 8, 255,
        0, 0, 0, 0,
    ];
    b.extend_from_slice(b"X.Org\0\0\0");
    b.extend_from_slice(&[24, 32, 32, 0, 0, 0, 0, 0]);
    #[rustfmt::skip]
    b.extend_from_slice(&[
        0x6b, 0x01, 0, 0,
        0x20, 0, 0, 0,
        0xff, 0xff, 0xff, 0x00,
        0, 0, 0, 0,
        0x01, 0x80, 0, 0,
        0x80, 0x07, 0x38, 0x04,
        0x1f, 0x02, 0x2d, 0x01,
        1, 0, 1, 0,
        0x21, 0, 0, 0,
        0, 0, 24, 1,
    ]);
    b.extend_from_slice(&[24, 0, 1, 0, 0, 0, 0, 0]);
    #[rustfmt::skip]
    b.extend_from_slice(&[
        0x21, 0, 0, 0,
        4, 8, 0, 1,
        0, 0, 0xff, 0,
        0, 0xff, 0, 0,
        0xff, 0, 0, 0,
        0, 0, 0, 0,
    ]);
    assert_eq!(b.len(), 8 + 4 * 30);
    let s = Setup::parse(&b).expect("decodes");
    assert_eq!(s.status(), 1);
    assert_eq!(s.protocol_major_version(), 11);
    assert_eq!(s.release_number(), 12_101_004);
    assert_eq!(s.resource_id_base(), 0x0020_0000);
    assert_eq!(s.resource_id_mask(), 0x001f_ffff);
    assert_eq!(s.maximum_request_length(), 0xffff);
    assert_eq!(s.min_keycode(), 8);
    assert_eq!(s.max_keycode(), 255);
    assert_eq!(s.vendor(), b"X.Org");
    let f: Vec<_> = s.pixmap_formats().collect();
    assert_eq!((f.len(), f[0].depth, f[0].bits_per_pixel), (1, 24, 32));
    let screens: Vec<_> = s.roots().collect();
    assert_eq!(screens.len(), 1);
    let sc = screens[0];
    assert_eq!(sc.root(), Window(0x16b));
    assert_eq!(sc.white_pixel(), 0x00ff_ffff);
    assert_eq!(
        sc.current_input_masks(),
        EventMask::KEY_PRESS.union(EventMask::EXPOSURE)
    );
    assert_eq!((sc.width_in_pixels(), sc.height_in_pixels()), (1920, 1080));
    assert_eq!(sc.root_visual(), 0x21);
    assert_eq!(sc.root_depth(), 24);
    let depths: Vec<_> = sc.allowed_depths().collect();
    assert_eq!(depths.len(), 1);
    assert_eq!(depths[0].depth(), 24);
    let v: Vec<_> = depths[0].visuals().collect();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].visual_id, 0x21);
    assert_eq!(v[0].class, VisualClass::TrueColor);
    assert_eq!(v[0].bits_per_rgb_value, 8);
    assert_eq!(v[0].colormap_entries, 256);
    assert_eq!(
        (v[0].red_mask, v[0].green_mask, v[0].blue_mask),
        (0x00ff_0000, 0x0000_ff00, 0x0000_00ff)
    );
}

/// Line 1180: Reply, unused, sequence, length 0, the atom, 20 unused.
#[test]
fn the_intern_atom_reply_decodes() {
    let mut b = vec![1, 0, 7, 0, 0, 0, 0, 0, 0xd5, 0x01, 0, 0];
    b.resize(32, 0);
    let r = InternAtomReply::parse(&b).expect("decodes");
    assert_eq!(r.atom, Atom(0x1d5));
}

/// Line 1243: Reply, format, sequence, length (n+p)/4, type, bytes-after,
/// the value's length in format units, 12 unused, the value and its pad.
#[test]
fn the_get_property_reply_decodes_its_value() {
    #[rustfmt::skip]
    let mut b = vec![
        1, 8, 9, 0, 2, 0, 0, 0,
        0x1f, 0, 0, 0,
        0, 0, 0, 0,
        5, 0, 0, 0,
    ];
    b.resize(32, 0);
    b.extend_from_slice(b"hello\0\0\0");
    let r = GetPropertyReply::parse(&b).expect("decodes");
    assert_eq!(r.format(), 8);
    assert_eq!(r.r#type(), Atom(0x1f));
    assert_eq!(r.bytes_after(), 0);
    assert_eq!(r.value_len(), 5);
    assert_eq!(r.value(), b"hello");
    assert!(matches!(
        GetPropertyReply::parse(&b[..39]),
        Err(Malformed::Short { .. })
    ));
}

/// Line 2804: code 2, detail, sequence, time, root, event, child, root-x,
/// root-y, event-x, event-y, state, same-screen, unused.
#[test]
fn a_key_press_decodes_and_a_sent_one_too() {
    #[rustfmt::skip]
    let mut b = [
        2, 38, 0x10, 0x00,
        0x78, 0x56, 0x34, 0x12,
        0x6b, 0x01, 0, 0,
        0x01, 0x00, 0x20, 0x00,
        0, 0, 0, 0,
        100, 0, 200, 0,
        10, 0, 0xec, 0xff,
        0x05, 0x00, 1, 0,
    ];
    let k = KeyPressEvent::parse(&b).expect("decodes");
    assert_eq!(k.detail, 38);
    assert_eq!(k.time, 0x1234_5678);
    assert_eq!(
        (k.root, k.event, k.child),
        (Window(0x16b), Window(0x0020_0001), Window(0))
    );
    assert_eq!(
        (k.root_x, k.root_y, k.event_x, k.event_y),
        (100, 200, 10, -20)
    );
    assert_eq!(k.state, KeyButMask::SHIFT.union(KeyButMask::CONTROL));
    assert_eq!(k.same_screen, Boolean::True);
    b[0] = 0x82;
    assert_eq!(KeyPressEvent::parse(&b), Ok(k));
    b[0] = 3;
    assert_eq!(KeyPressEvent::parse(&b), Err(Malformed::WrongCode));
}

/// Line 3206: code 30, unused, sequence, time, the owning window, requestor,
/// selection, target, property, 4 unused.
#[test]
fn a_selection_request_decodes() {
    #[rustfmt::skip]
    let b = [
        30, 0, 4, 0,
        0, 0, 0, 0,
        0x01, 0x00, 0x20, 0x00,
        0x01, 0x00, 0x40, 0x00,
        1, 0, 0, 0,
        0xe5, 0x01, 0, 0,
        0xe6, 0x01, 0, 0,
        0, 0, 0, 0,
    ];
    let e = SelectionRequestEvent::parse(&b).expect("decodes");
    assert_eq!(e.time, 0);
    assert_eq!(e.owner, Window(0x0020_0001));
    assert_eq!(e.requestor, Window(0x0040_0001));
    assert_eq!(e.selection, Atom(AtomEnum::Primary.to_wire()));
    assert_eq!((e.target, e.property), (Atom(0x1e5), Atom(0x1e6)));
}

/// Line 3220: code 31, unused, sequence, time, requestor, selection,
/// target, property, 8 unused.
#[test]
fn selection_notify_encodes_for_send_event() {
    let e = SelectionNotifyEvent {
        time: 0,
        requestor: Window(0x0040_0001),
        selection: Atom(1),
        target: Atom(0x1e5),
        property: Atom(0x1e6),
    };
    let mut out = [0xffu8; 32];
    e.encode(&mut out);
    #[rustfmt::skip]
    let want = [
        31, 0, 0, 0,
        0, 0, 0, 0,
        0x01, 0x00, 0x40, 0x00,
        1, 0, 0, 0,
        0xe5, 0x01, 0, 0,
        0xe6, 0x01, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(out, want);
    assert_eq!(SelectionNotifyEvent::parse(&out), Ok(e));
}

/// Line 566: Error, code 3, sequence, the bad resource id, minor opcode,
/// major opcode, 21 unused.
#[test]
fn a_bad_window_error_decodes() {
    let mut b = vec![0, 3, 0x22, 0, 0x99, 0x00, 0x20, 0x00, 0, 0, 8];
    b.resize(32, 0);
    let e = WindowError::parse(&b).expect("decodes");
    assert_eq!(
        (e.bad_value, e.minor_opcode, e.major_opcode),
        (0x0020_0099, 0, 8)
    );
    b[1] = 2;
    assert_eq!(WindowError::parse(&b), Err(Malformed::WrongCode));
}

/// Line 1143: GetGeometry is opcode 14, unused, length 2 and a DRAWABLE.
/// A drawable made from a window or a pixmap is that id's own word.
#[test]
fn a_drawable_from_a_window_encodes_as_the_window() {
    let w = Window(0x0020_0001);
    let from_window = encode(&GetGeometry {
        drawable: Drawable::from(w),
    });
    assert_eq!(from_window, [14, 0, 2, 0, 0x01, 0x00, 0x20, 0x00]);
    let from_pixmap = encode(&GetGeometry {
        drawable: Drawable::from(Pixmap(0x0020_0001)),
    });
    assert_eq!(from_pixmap, from_window);
}

/// Lines 845-940: VISUALTYPE names classes 0 to 5, so a 9 reads as unknown.
#[test]
fn an_unknown_enum_value_reads_as_unknown() {
    let b = [
        0x21, 0, 0, 0, 9, 8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let v = Visualtype::parse(&b).expect("decodes");
    assert_eq!(v.class, VisualClass::Unknown(9));
    assert_eq!(VisualClass::Unknown(9).to_wire(), 9);
    assert_eq!(WindowClass::from_wire(7), WindowClass::Unknown(7));
}

/// The items the build does not generate. Requests whose lists share one
/// length field, which an encoder of separate slices cannot keep equal:
/// AddGlyphs, the three gradients and SetCrtcGamma. Requests whose switch
/// branches hold lists, or that switch by `case`: xkb's SetMap and
/// SetNames, and xinput's ChangeDeviceProperty and XIChangeProperty.
/// Requests carrying a struct that holds a switch, which no request-side
/// struct is built for: xkb's SetDeviceInfo and xinput's
/// ChangeFeedbackControl, ChangeDeviceControl and XIChangeHierarchy.
/// DeviceTimeCoord, whose list is counted by a parameter its container
/// passes (`paramref`), and GetDeviceMotionEvents, which carries it;
/// ListInputDevices, whose list is counted by a sum over another list's
/// structs.
#[test]
fn skipped_is_exactly_what_the_build_leaves_out() {
    assert_eq!(
        baud_x11::SKIPPED,
        [
            "render::AddGlyphs",
            "render::CreateLinearGradient",
            "render::CreateRadialGradient",
            "render::CreateConicalGradient",
            "randr::SetCrtcGamma",
            "xkb::SetMap",
            "xkb::SetNames",
            "xkb::SetDeviceInfo",
            "xinput::ListInputDevices",
            "xinput::DeviceTimeCoord",
            "xinput::GetDeviceMotionEvents",
            "xinput::ChangeFeedbackControl",
            "xinput::ChangeDeviceControl",
            "xinput::ChangeDeviceProperty",
            "xinput::XIChangeHierarchy",
            "xinput::XIChangeProperty",
        ]
    );
}

/// BOOL is 0 for False and 1 for True; a received byte other than 0 reads
/// as True.
#[test]
fn boolean_encodes_0_and_1_and_reads_any_nonzero_byte_as_true() {
    assert_eq!(Boolean::False.to_wire(), 0);
    assert_eq!(Boolean::True.to_wire(), 1);
    assert_eq!(Boolean::from_wire(0), Boolean::False);
    assert_eq!(Boolean::from_wire(1), Boolean::True);
    assert_eq!(Boolean::from_wire(2), Boolean::True);
    let off = encode(&InternAtom {
        only_if_exists: Boolean::False,
        name: b"A",
    });
    assert_eq!(off[1], 0);
    let on = encode(&InternAtom {
        only_if_exists: Boolean::True,
        name: b"A",
    });
    assert_eq!(on[1], 1);
}
