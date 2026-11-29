//! The extensions' goldens. Every byte string is written from the
//! extension's own protocol text, each test citing the line its table
//! starts at; none is taken from the generator's output. XInput 2 and
//! MIT-SHM's AttachFd have no pinned encoding table: `[[source:
//! xorg-xi2proto]]` gives each message's fields and types but not their
//! bytes, and MIT-SHM's text stops at version 1.0. For those the bytes are
//! the pinned XML's, cited by line, with the field order checked against the
//! protocol text where it has one.

use baud_x11::{Boolean, Encoded, FdCount, FirstEvent, Item, MajorOpcode, Outbox, Request};
use baud_x11::{dri3, present, shm, xinput, xkb, xproto};

fn encode<R: Request>(r: &R, major: u8) -> (Vec<u8>, Encoded) {
    let mut out = Outbox::new();
    let e = r.encode(&mut out, MajorOpcode(major)).expect("fits");
    (out.as_bytes().to_vec(), e)
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// `[[source: xorg-kbproto-appd]]` line 1014, the XkbGetMap reply: 40 bytes
/// of header, then the ITEMs of line 1057 the `present` mask (line 161:
/// KeyTypes #x0001, KeySyms #x0002) names. A KB_KEYTYPE (line 1073) is
/// 8+8m+[4m] bytes and a KB_KEYSYMMAP (line 1094) 8+4n, so neither list is a
/// stride array: here one key type with one map entry (line 1085) and its
/// preserve entry (KB_MODDEF, line 463), 20 bytes, and one keysym map of two
/// keysyms, 16 bytes.
#[test]
fn xkb_get_map_reads_key_types_and_keysym_maps_of_their_own_sizes() {
    let mut b = vec![1, 3];
    put16(&mut b, 7);
    put32(&mut b, 2 + 36 / 4);
    b.extend_from_slice(&[0, 0, 8, 255]); // unused, min and max keycode
    put16(&mut b, 0x0003); // present
    b.extend_from_slice(&[0, 1, 1, 38]); // firstType, nTypes, totalTypes, firstKeySym
    put16(&mut b, 2); // totalSyms
    b.extend_from_slice(&[1, 0]); // nKeySyms, firstKeyAction
    put16(&mut b, 0); // totalActions
    b.extend_from_slice(&[0; 14]); // nKeyActions .. totalVModMapKeys, unused
    put16(&mut b, 0); // virtualMods
    assert_eq!(b.len(), 40);
    // KB_KEYTYPE: mods mask Shift, mods Shift, vmods, two levels, one entry,
    // with preserve.
    b.extend_from_slice(&[0x01, 0x01, 0, 0, 2, 1, 1, 0]);
    b.extend_from_slice(&[1, 0x01, 1, 0x01, 0, 0, 0, 0]); // KB_KTMAPENTRY
    b.extend_from_slice(&[0x01, 0x01, 0, 0]); // KB_MODDEF
    // KB_KEYSYMMAP: ktIndex, groupInfo, width, nSyms, then a and A.
    b.extend_from_slice(&[1, 0, 0, 0, 1, 2]);
    put16(&mut b, 2);
    put32(&mut b, 0x61);
    put32(&mut b, 0x41);
    assert_eq!(b.len(), 76);

    let r = xkb::GetMapReply::parse(&b).expect("decodes");
    assert_eq!(r.n_types(), 1);
    assert!(r.key_actions().is_none());
    let types: Vec<_> = r.key_types().expect("key types").types_rtrn().collect();
    assert_eq!(types.len(), 1);
    let t = types[0];
    assert_eq!((t.num_levels(), t.n_map_entries()), (2, 1));
    assert_eq!(t.has_preserve(), Boolean::True);
    let e: Vec<_> = t.map().collect();
    assert_eq!((e[0].active, e[0].level), (Boolean::True, 1));
    assert_eq!(t.preserve().count(), 1);
    let syms: Vec<_> = r.key_syms().expect("key syms").syms_rtrn().collect();
    assert_eq!(syms.len(), 1);
    assert_eq!(syms[0].kt_index(), [1, 0, 0, 0]);
    assert_eq!(syms[0].syms().collect::<Vec<_>>(), [0x61, 0x41]);
}

/// Line 1353, the XkbGetNames reply, and its ITEMs at line 1381: the
/// `which` mask (lines 417-418: KeyTypeNames #x0040, KTLevelNames #x0080)
/// brings `typeNames`, `nLevelsPerType` and its pad, and `ktLevelNames`,
/// whose count is the sum of `nLevelsPerType`. The text counts
/// `nLevelsPerType` by `nKTLevels`, the XML by `nTypes`; here both are 2.
#[test]
fn xkb_get_names_counts_level_names_by_the_sum_of_levels_per_type() {
    let mut b = vec![1, 3];
    put16(&mut b, 9);
    put32(&mut b, 24 / 4);
    put32(&mut b, 0x00c0); // which
    b.extend_from_slice(&[8, 255, 2, 0]); // min, max, nTypes, groupNames
    put16(&mut b, 0); // virtualMods
    b.extend_from_slice(&[8, 0]); // firstKey, nKeys
    put32(&mut b, 0); // indicators
    b.extend_from_slice(&[0, 0]); // nRadioGroups, nKeyAliases
    put16(&mut b, 2); // nKTLevels
    b.extend_from_slice(&[0; 4]);
    assert_eq!(b.len(), 32);
    put32(&mut b, 100); // typeNames
    put32(&mut b, 101);
    b.extend_from_slice(&[1, 2, 0, 0]); // nLevelsPerType and its pad
    for a in [200, 201, 202] {
        put32(&mut b, a); // ktLevelNames: 1 + 2
    }
    assert_eq!(b.len(), 56);

    let r = xkb::GetNamesReply::parse(&b).expect("decodes");
    let tn: Vec<_> = r
        .key_type_names()
        .expect("type names")
        .type_names()
        .collect();
    assert_eq!(tn, [xproto::Atom(100), xproto::Atom(101)]);
    let kt = r.ktlevel_names().expect("level names");
    assert_eq!(kt.n_levels_per_type(), [1, 2]);
    let names: Vec<_> = kt.kt_level_names().collect();
    assert_eq!(
        names,
        [xproto::Atom(200), xproto::Atom(201), xproto::Atom(202)]
    );
    assert!(r.indicator_names().is_none());
}

/// `[[source: xorg-xi2proto]]` line 2405, DeviceEvent after the EVENTHEADER
/// of line 2290, with the bytes of xcb-proto-xinput.xml lines 2303-2328
/// (Motion is event type 6, line 2331): the axis values are as many as the
/// bits set across the valuator mask. Here mask 0b1010_0001 sets three.
#[test]
fn an_xi2_motion_event_counts_its_axis_values_by_the_valuator_mask() {
    let mut b = vec![35, 131];
    put16(&mut b, 4);
    put32(&mut b, (80 + 4 + 4 + 24 - 32) / 4);
    put16(&mut b, 6); // Motion
    put16(&mut b, 2); // deviceid
    put32(&mut b, 1000); // time
    put32(&mut b, 0); // detail
    for w in [0x100, 0x200, 0x300] {
        put32(&mut b, w); // root, event, child
    }
    for v in [10 << 16, 20 << 16, 1 << 16, 2 << 16] {
        put32(&mut b, v); // root and event x, y
    }
    put16(&mut b, 1); // buttons_len
    put16(&mut b, 1); // valuators_len
    put16(&mut b, 7); // sourceid
    put16(&mut b, 0);
    put32(&mut b, 0); // flags
    b.extend_from_slice(&[0; 16 + 4]); // mods, group
    assert_eq!(b.len(), 80);
    put32(&mut b, 0); // button_mask
    put32(&mut b, 0b1010_0001); // valuator_mask
    for (i, f) in [(5, 0), (-1, 0x8000_0000u32), (300, 7)] {
        b.extend_from_slice(&i32::to_le_bytes(i));
        put32(&mut b, f);
    }

    let e = xinput::MotionEvent::parse(&b).expect("decodes");
    assert_eq!(xinput::MotionEvent::NUMBER, 6);
    assert_eq!(e.sourceid(), 7);
    let axes: Vec<_> = e.axisvalues().map(|v| (v.integral, v.frac)).collect();
    assert_eq!(axes, [(5, 0), (-1, 0x8000_0000), (300, 7)]);
    // One valuator bit more than the values sent asks for a value the
    // event's length does not hold.
    let mut more = b.clone();
    more[84] = 0b1010_0011;
    assert!(xinput::MotionEvent::parse(&more).is_err());
}

/// Line 894, CLASS, and its KEYCLASS and BUTTONCLASS at lines 896-907, with
/// the bytes of xcb-proto-xinput.xml lines 1701-1735: a class is read by
/// its type (Key 0, Button 1, line 1599) and is as long as its `len` says,
/// in words, so a class of a type this build does not know is passed over.
#[test]
fn device_classes_decode_by_their_type_and_pass_by_their_length() {
    let mut key = Vec::new();
    put16(&mut key, 0); // Key
    put16(&mut key, 4);
    put16(&mut key, 9); // sourceid
    put16(&mut key, 2); // num_keys
    put32(&mut key, 38);
    put32(&mut key, 39);
    let mut button = Vec::new();
    put16(&mut button, 1); // Button
    put16(&mut button, 6);
    put16(&mut button, 9);
    put16(&mut button, 3); // num_buttons
    put32(&mut button, 0b010); // state, (3 + 31) / 32 words
    for a in [301, 302, 303] {
        put32(&mut button, a);
    }
    let mut other = Vec::new();
    put16(&mut other, 99);
    put16(&mut other, 3);
    other.extend_from_slice(&[0; 8]);

    let (k, used) = xinput::DeviceClass::read(&key).expect("key class");
    assert_eq!(used, 16);
    let kc = k.key().expect("a key class");
    assert_eq!(kc.keys().collect::<Vec<_>>(), [38, 39]);
    assert!(k.button().is_none());
    let (bc, used) = xinput::DeviceClass::read(&button).expect("button class");
    assert_eq!(used, 24);
    let bb = bc.button().expect("a button class");
    assert_eq!(bb.num_buttons(), 3);
    assert_eq!(bb.state().collect::<Vec<_>>(), [0b010]);
    assert_eq!(
        bb.labels().collect::<Vec<_>>(),
        [xproto::Atom(301), xproto::Atom(302), xproto::Atom(303)]
    );
    let (o, used) = xinput::DeviceClass::read(&other).expect("unknown class");
    assert_eq!(used, 12);
    assert!(o.key().is_none() && o.button().is_none());
}

/// Line 1106, XISelectEvents, its EVENTMASK, and EVTYPEMASK at line 798,
/// with the bytes of xcb-proto-xinput.xml lines 1565-1580 (opcode 46): one
/// mask for all master devices (1) selecting ButtonPress (4) and Motion
/// (6), built from values, its length taken from its list.
#[test]
fn xi_select_events_encodes_its_masks() {
    let bits = [xinput::XIEventMask::BUTTON_PRESS.union(xinput::XIEventMask::MOTION)];
    let mask = xinput::EventMaskIn {
        deviceid: 1,
        mask: &bits,
    };
    let (b, e) = encode(
        &xinput::XISelectEvents {
            window: xproto::Window(0x0040_0001),
            masks: &[mask],
        },
        131,
    );
    let mut want = vec![131, 46];
    put16(&mut want, 5);
    put32(&mut want, 0x0040_0001);
    put16(&mut want, 1); // num_mask
    put16(&mut want, 0);
    put16(&mut want, 1); // deviceid
    put16(&mut want, 1); // mask_len
    put32(&mut want, (1 << 4) | (1 << 6));
    assert_eq!(b, want);
    assert_eq!(e, Encoded { fds: FdCount(0) });
}

/// `[[source: xorg-kbproto-appd]]` line 797, XkbSelectEvents: the details
/// sent are those `affectWhich & ~clear & ~selectAll` selects, in the
/// order of the ITEMs at line 824, then the pad. Here affectWhich is
/// NewKeyboardNotify, MapNotify and StateNotify (line 130: #x0001, #x0002,
/// #x0004) and selectAll is MapNotify, so the NewKeyboardNotify and
/// StateNotify details go, and no others.
#[test]
fn xkb_select_events_sends_the_details_its_masks_select() {
    let (b, _) = encode(
        &xkb::SelectEvents {
            device_spec: 0x0100,
            affect_which: xkb::EventType(0x0007),
            clear: xkb::EventType(0),
            select_all: xkb::EventType(0x0002),
            affect_map: xkb::MapPart(0x00ff),
            map: xkb::MapPart(0x00ff),
            affect_new_keyboard: xkb::NKNDetail(0x0007),
            new_keyboard_details: xkb::NKNDetail(0x0001),
            affect_state: xkb::StatePart(0x3fff),
            state_details: xkb::StatePart(0x0001),
            affect_ctrls: xkb::Control(0xffff_ffff),
            ctrl_details: xkb::Control(0xffff_ffff),
            affect_indicator_state: 0xffff_ffff,
            indicator_state_details: 0xffff_ffff,
            affect_indicator_map: 0,
            indicator_map_details: 0,
            affect_names: xkb::NameDetail(0),
            names_details: xkb::NameDetail(0),
            affect_compat: xkb::CMDetail(0),
            compat_details: xkb::CMDetail(0),
            affect_bell: 0,
            bell_details: 0,
            affect_msg_details: 0,
            msg_details: 0,
            affect_access_x: xkb::AXNDetail(0),
            access_xdetails: xkb::AXNDetail(0),
            affect_ext_dev: xkb::XIFeature(0),
            extdev_details: xkb::XIFeature(0),
        },
        135,
    );
    let mut want = vec![135, 1];
    put16(&mut want, 4 + 8 / 4);
    for v in [0x0100, 0x0007, 0, 0x0002, 0x00ff, 0x00ff] {
        put16(&mut want, v);
    }
    for v in [0x0007, 0x0001, 0x3fff, 0x0001] {
        put16(&mut want, v);
    }
    assert_eq!(b, want);
}

/// `[[source: xorg-randrproto]]` line 3320: RRScreenChangeNotify's code is
/// the extension's first event plus 0, and SendEvent carries it so.
#[test]
fn an_extension_event_encodes_its_code_from_the_first_event() {
    let e = baud_x11::randr::ScreenChangeNotifyEvent::parse(&[0; 32]).expect("decodes");
    let mut out = [0xaa; 32];
    e.encode(&mut out, FirstEvent(89));
    assert_eq!(out[0], 89);
    assert_eq!(baud_x11::randr::ScreenChangeNotifyEvent::NUMBER, 0);
}

/// `[[source: xorg-presentproto]]` line 755, PresentPixmap: 18+2n words,
/// with one PresentNotify (line 716).
#[test]
fn present_pixmap_encodes_its_notifies() {
    let notify = [present::Notify {
        window: xproto::Window(0x50),
        serial: 9,
    }];
    let (b, e) = encode(
        &present::Pixmap {
            window: xproto::Window(0x10),
            pixmap: xproto::Pixmap(0x20),
            serial: 7,
            valid: baud_x11::xfixes::Region(0),
            update: baud_x11::xfixes::Region(0x30),
            x_off: -1,
            y_off: 2,
            target_crtc: baud_x11::randr::Crtc(0),
            wait_fence: baud_x11::sync::Fence(0),
            idle_fence: baud_x11::sync::Fence(0x40),
            options: 1,
            target_msc: 1 << 40,
            divisor: 2,
            remainder: 1,
            notifies: &notify,
        },
        140,
    );
    let mut want = vec![140, 1];
    put16(&mut want, 18 + 2);
    for w in [0x10, 0x20, 7, 0, 0x30] {
        put32(&mut want, w);
    }
    put16(&mut want, 0xffff);
    put16(&mut want, 2);
    for w in [0, 0, 0x40, 1, 0] {
        put32(&mut want, w);
    }
    for q in [1 << 40, 2, 1] {
        put64(&mut want, q);
    }
    put32(&mut want, 0x50);
    put32(&mut want, 9);
    assert_eq!(b, want);
    assert_eq!(e, Encoded { fds: FdCount(0) });
}

/// Lines 864 and 881: PresentCompleteNotify and PresentIdleNotify are
/// Generic Events, code 35, the extension's opcode, a length beyond the 32
/// bytes, and their type within Present (1 and 2, line 671).
#[test]
fn present_complete_and_idle_notify_decode_as_generic_events() {
    let mut c = vec![35, 140];
    put16(&mut c, 3);
    put32(&mut c, 2);
    put16(&mut c, 1);
    c.extend_from_slice(&[0, 1]); // kind Pixmap, mode Flip
    for w in [0x77, 0x10, 7] {
        put32(&mut c, w); // event id, window, serial
    }
    put64(&mut c, 123_456);
    put64(&mut c, 99);
    assert_eq!(c.len(), 40);
    let e = present::CompleteNotifyEvent::parse(&c).expect("decodes");
    assert_eq!(e.kind, present::CompleteKind::Pixmap);
    assert_eq!(e.mode, present::CompleteMode::Flip);
    assert_eq!((e.serial, e.ust, e.msc), (7, 123_456, 99));

    let mut i = vec![35, 140];
    put16(&mut i, 4);
    put32(&mut i, 0);
    put16(&mut i, 2);
    put16(&mut i, 0);
    for w in [0x77, 0x10, 7, 0x20, 0x40] {
        put32(&mut i, w); // event id, window, serial, pixmap, idle-fence
    }
    assert_eq!(i.len(), 32);
    let e = present::IdleNotifyEvent::parse(&i).expect("decodes");
    assert_eq!(e.pixmap, xproto::Pixmap(0x20));
    assert_eq!(e.idle_fence, baud_x11::sync::Fence(0x40));
    // A CompleteNotify is not an IdleNotify.
    assert!(present::IdleNotifyEvent::parse(&c).is_err());
}

/// `[[source: xorg-dri3proto]]` line 676, DRI3PixmapFromBuffers, and
/// xcb-proto-dri3.xml lines 119-142: the protocol's length entry reads 8,
/// while the fields both texts list take 64 bytes, the XML's 16 words. The
/// golden follows the XML: 16 words, and the buffers' descriptors beside
/// them, `num_buffers` of them.
#[test]
fn dri3_pixmap_from_buffers_sends_its_descriptors_beside_it() {
    let (b, e) = encode(
        &dri3::PixmapFromBuffers {
            pixmap: xproto::Pixmap(0x20),
            window: xproto::Window(0x10),
            num_buffers: 4,
            width: 640,
            height: 480,
            stride0: 2560,
            offset0: 0,
            stride1: 1280,
            offset1: 1 << 20,
            stride2: 1280,
            offset2: 2 << 20,
            stride3: 0,
            offset3: 3 << 20,
            depth: 24,
            bpp: 32,
            modifier: 0x0100_0000_0000_0001,
        },
        145,
    );
    let mut want = vec![145, 7];
    put16(&mut want, 16);
    put32(&mut want, 0x20);
    put32(&mut want, 0x10);
    want.extend_from_slice(&[4, 0, 0, 0]);
    put16(&mut want, 640);
    put16(&mut want, 480);
    for w in [2560, 0, 1280, 1 << 20, 1280, 2 << 20, 0, 3 << 20] {
        put32(&mut want, w);
    }
    want.extend_from_slice(&[24, 32, 0, 0]);
    put64(&mut want, 0x0100_0000_0000_0001);
    assert_eq!(b, want);
    assert_eq!(e, Encoded { fds: FdCount(4) });
}

/// Line 568, DRI3Open's reply: `nfd` is 1, the device's descriptor goes
/// beside the 32 bytes, and none of its bytes are in them.
#[test]
fn dri3_open_reply_carries_its_descriptor_count() {
    let mut b = vec![1, 1];
    put16(&mut b, 5);
    put32(&mut b, 0);
    b.extend_from_slice(&[0; 24]);
    let r = dri3::OpenReply::parse(&b).expect("decodes");
    assert_eq!(r.nfd, 1);
}

/// xcb-proto-shm.xml lines 293-297, AttachFd (opcode 6): the segment, the
/// read-only flag and 3 bytes of pad, 12 bytes, with the segment's
/// descriptor beside them.
#[test]
fn shm_attach_fd_sends_its_descriptor_beside_it() {
    let (b, e) = encode(
        &shm::AttachFd {
            shmseg: shm::Seg(0x0060_0000),
            read_only: Boolean::True,
        },
        130,
    );
    let mut want = vec![130, 6];
    put16(&mut want, 3);
    put32(&mut want, 0x0060_0000);
    want.extend_from_slice(&[1, 0, 0, 0]);
    assert_eq!(b, want);
    assert_eq!(e, Encoded { fds: FdCount(1) });
}

/// `[[source: xorg-xext-geproto]]` line 95: a Generic Event is code 35, an
/// extension's opcode, and its length in words past the first 32 bytes; the
/// core's GeGeneric takes any extension's.
#[test]
fn the_core_generic_event_frames_any_extension_s_event() {
    let mut b = vec![35, 131];
    put16(&mut b, 1);
    put32(&mut b, 2);
    put16(&mut b, 9);
    b.extend_from_slice(&[0; 22 + 8]);
    assert!(xproto::GeGenericEvent::parse(&b).is_ok());
    assert!(xproto::GeGenericEvent::parse(&b[..39]).is_err());
}
