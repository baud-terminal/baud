//! **Captures an X server's keymap as the X11 oracle's fixtures.**
//!
//! `cargo run -p baud-xkb --example capture_x11 -- <dir> <name>`, with
//! `DISPLAY` naming the server. It sends XKB's UseExtension, then GetMap
//! (KeyTypes, KeySyms, ModifierMap, ExplicitComponents, VirtualMods,
//! VirtualModMap), GetNames (KeyTypeNames, KeyNames, VirtualModNames,
//! GroupNames) and GetControls for the core keyboard, then a GetAtomName
//! for each atom those names hold. It writes each reply's bytes as the
//! server sent them: `x11-<name>.map`, `.names` and `.controls`, and
//! `.atoms`, which holds each GetAtomName reply as its atom and its length,
//! both 32-bit little-endian, and then its bytes.

use baud_x11::client::{Connection, DisplayName, Flushed, Packet};
use baud_x11::xkb::{
    GetControls, GetMap, GetNames, GetNamesReply, MapPart, NameDetail, UseExtension, VMod,
};
use baud_x11::xproto::{Atom, GetAtomName, QueryExtension};
use baud_x11::{MajorOpcode, Reply, Request};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const CORE_KBD: u16 = 0x100;

fn fail(what: &str) -> ! {
    eprintln!("capture_x11: {what}");
    std::process::exit(1)
}

/// Flushes, then reads until the reply to `seq` arrives, and answers its
/// bytes.
fn reply_bytes(c: &mut Connection, seq: baud_x11::client::Sequence) -> Vec<u8> {
    let until = Instant::now() + Duration::from_secs(10);
    while c.flush().unwrap_or_else(|e| fail(&format!("flush: {e}"))) == Flushed::Parked {
        std::thread::sleep(Duration::from_millis(1));
    }
    loop {
        while let Some(p) = c.next_packet() {
            match p {
                Packet::Reply { seq: s, bytes } if s == seq => return bytes.to_vec(),
                Packet::Error(e) => fail(&format!("X error {e:?}")),
                _ => {}
            }
        }
        if Instant::now() > until {
            fail("no reply within ten seconds");
        }
        c.receive()
            .unwrap_or_else(|e| fail(&format!("receive: {e}")));
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn ask<Q: Request>(c: &mut Connection, q: &Q, major: MajorOpcode) -> Vec<u8> {
    let cookie = c
        .send(q, major)
        .unwrap_or_else(|e| fail(&format!("send: {e:?}")));
    reply_bytes(c, cookie.seq())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(dir), Some(name)) = (args.next(), args.next()) else {
        fail("usage: capture_x11 <dir> <name>")
    };
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| fail("DISPLAY is not set"));
    let dn = DisplayName::parse(&display).unwrap_or_else(|e| fail(&format!("{display}: {e:?}")));
    let mut c = Connection::connect(&dn, None).unwrap_or_else(|e| fail(&format!("connect: {e:?}")));
    let core = MajorOpcode(0);
    let q = ask(&mut c, &QueryExtension { name: b"XKEYBOARD" }, core);
    let q = <baud_x11::xproto::QueryExtensionReply as Reply>::parse(&q)
        .unwrap_or_else(|e| fail(&format!("QueryExtension: {e:?}")));
    if q.present != baud_x11::Boolean::True {
        fail("the server has no XKEYBOARD");
    }
    let xkb = MajorOpcode(q.major_opcode);
    let use_ext = UseExtension {
        wanted_major: 1,
        wanted_minor: 0,
    };
    ask(&mut c, &use_ext, xkb);
    let full = [
        MapPart::KEY_TYPES,
        MapPart::KEY_SYMS,
        MapPart::MODIFIER_MAP,
        MapPart::EXPLICIT_COMPONENTS,
        MapPart::VIRTUAL_MODS,
        MapPart::VIRTUAL_MOD_MAP,
    ]
    .into_iter()
    .fold(MapPart(0), MapPart::union);
    let get_map = GetMap {
        device_spec: CORE_KBD,
        full,
        partial: MapPart(0),
        first_type: 0,
        n_types: 0,
        first_key_sym: 0,
        n_key_syms: 0,
        first_key_action: 0,
        n_key_actions: 0,
        first_key_behavior: 0,
        n_key_behaviors: 0,
        virtual_mods: VMod(0),
        first_key_explicit: 0,
        n_key_explicit: 0,
        first_mod_map_key: 0,
        n_mod_map_keys: 0,
        first_vmod_map_key: 0,
        n_vmod_map_keys: 0,
    };
    let which = [
        NameDetail::KEY_TYPE_NAMES,
        NameDetail::KEY_NAMES,
        NameDetail::VIRTUAL_MOD_NAMES,
        NameDetail::GROUP_NAMES,
    ]
    .into_iter()
    .fold(NameDetail(0), NameDetail::union);
    let map = ask(&mut c, &get_map, xkb);
    let names = ask(
        &mut c,
        &GetNames {
            device_spec: CORE_KBD,
            which,
        },
        xkb,
    );
    let controls = ask(
        &mut c,
        &GetControls {
            device_spec: CORE_KBD,
        },
        xkb,
    );
    let n = GetNamesReply::parse(&names).unwrap_or_else(|e| fail(&format!("GetNames: {e:?}")));
    let mut atoms: Vec<Atom> = Vec::new();
    atoms.extend(n.key_type_names().into_iter().flat_map(|t| t.type_names()));
    atoms.extend(
        n.virtual_mod_names()
            .into_iter()
            .flat_map(|v| v.virtual_mod_names()),
    );
    atoms.extend(
        n.value_list_group_names()
            .into_iter()
            .flat_map(|g| g.groups()),
    );
    atoms.retain(|a| *a != Atom(0));
    let mut seen: Vec<Atom> = Vec::new();
    atoms.retain(|a| {
        !seen.contains(a) && {
            seen.push(*a);
            true
        }
    });
    let mut atom_file = Vec::new();
    for a in atoms {
        let r = ask(&mut c, &GetAtomName { atom: a }, core);
        let len = u32::try_from(r.len()).unwrap_or_else(|_| fail("an atom reply over 4 GiB"));
        atom_file.extend_from_slice(&a.0.to_le_bytes());
        atom_file.extend_from_slice(&len.to_le_bytes());
        atom_file.extend_from_slice(&r);
    }
    let dir = PathBuf::from(dir);
    for (ext, bytes) in [
        ("map", &map),
        ("names", &names),
        ("controls", &controls),
        ("atoms", &atom_file),
    ] {
        let p = dir.join(format!("x11-{name}.{ext}"));
        std::fs::write(&p, bytes).unwrap_or_else(|e| fail(&format!("{}: {e}", p.display())));
        println!("{} {} bytes", p.display(), bytes.len());
    }
}
