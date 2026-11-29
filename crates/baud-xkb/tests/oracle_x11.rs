//! **An X server's keymap is the text's.** Each fixture is the replies an
//! X server sent for one of the text fixtures here once that keymap was
//! loaded into it (`tests/fixtures/README.md` says how and when): GetMap,
//! GetNames, GetControls and the GetAtomName replies for the names. They
//! go through `parts_from_x11` and `Keymap::from_parts`, and every key the
//! server has must carry what `Keymap::from_text` gives the same key.
//! The server has keycodes 8 to 255 only, as the X protocol's KEYCODE is
//! a byte; the text's keycodes above 255 have no counterpart.

#[path = "support/compare.rs"]
mod compare;
#[path = "support/x11.rs"]
mod x11;

use baud_x11::Reply;
use baud_x11::xkb::{GetControlsReply, GetMapReply, GetNamesReply};
use baud_x11::xproto::{Atom, GetAtomNameReply};
use baud_xkb::*;
use std::path::PathBuf;
use x11::{X11KeymapError, parts_from_x11};

fn bytes(file: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(file);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// `.atoms`: per atom, its number and its reply's length, 32-bit
/// little-endian, then the GetAtomName reply.
fn atoms(raw: &[u8]) -> Vec<(Atom, String)> {
    let mut out = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let (head, tail) = rest.split_at(8);
        let atom = Atom(u32::from_le_bytes(head[..4].try_into().unwrap()));
        let len = usize::try_from(u32::from_le_bytes(head[4..].try_into().unwrap())).unwrap();
        let (reply, tail) = tail.split_at(len);
        let r = GetAtomNameReply::parse(reply).unwrap();
        out.push((atom, String::from_utf8(r.name().to_vec()).unwrap()));
        rest = tail;
    }
    out
}

struct Fixture {
    map: Vec<u8>,
    names: Vec<u8>,
    controls: Vec<u8>,
    atoms: Vec<(Atom, String)>,
}

fn fixture(name: &str) -> Fixture {
    Fixture {
        map: bytes(&format!("x11-{name}.map")),
        names: bytes(&format!("x11-{name}.names")),
        controls: bytes(&format!("x11-{name}.controls")),
        atoms: atoms(&bytes(&format!("x11-{name}.atoms"))),
    }
}

fn parts(f: &Fixture) -> Result<KeymapParts, X11KeymapError> {
    let map = GetMapReply::parse(&f.map).unwrap();
    let names = GetNamesReply::parse(&f.names).unwrap();
    let controls = <GetControlsReply as Reply>::parse(&f.controls).unwrap();
    parts_from_x11(&map, &names, &controls, |a| {
        f.atoms
            .iter()
            .find(|(x, _)| *x == a)
            .map(|(_, n)| n.as_str())
    })
}

/// The keysym names the capture's xkbcomp reported it could not resolve,
/// from its saved output.
fn unresolved_names(name: &str) -> Vec<String> {
    let log = String::from_utf8(bytes(&format!("x11-{name}.upload"))).unwrap();
    let mut out: Vec<String> = log
        .lines()
        .filter_map(|l| l.split("Could not resolve keysym ").nth(1))
        .map(|n| n.trim().to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A pinned cell: `(keycode, group, level, keysym name)`.
type Cell = (u32, usize, usize, String);
/// A pinned type: `(keycode, group, type name)`.
type TypePin = (u32, usize, String);

/// `x11-<name>.unresolved`: the cells holding a keysym the capture's
/// xkbcomp could not name, which the server holds as NoSymbol, and the
/// keys whose type it then chose differently.
fn pins(name: &str) -> (Vec<Cell>, Vec<TypePin>) {
    let text = String::from_utf8(bytes(&format!("x11-{name}.unresolved"))).unwrap();
    let (mut cells, mut types) = (Vec::new(), Vec::new());
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let w: Vec<&str> = line.split(' ').collect();
        match w.as_slice() {
            ["type", k, g, t] => {
                types.push((k.parse().unwrap(), g.parse().unwrap(), t.to_string()))
            }
            [k, g, l, n] => cells.push((
                k.parse().unwrap(),
                g.parse().unwrap(),
                l.parse().unwrap(),
                n.to_string(),
            )),
            _ => panic!("{name}: {line}"),
        }
    }
    (cells, types)
}

/// Every cell of the text, on the server's keycodes, holding a keysym
/// the capture's xkbcomp could not name.
fn derived_cells(name: &str, want: &Keymap) -> Vec<Cell> {
    let names = unresolved_names(name);
    let mut out = Vec::new();
    for code in 8..=255 {
        let Some(k) = want.key(Keycode(code)) else {
            continue;
        };
        for (g, group) in k.groups().iter().enumerate() {
            for (l, level) in group.levels().iter().enumerate() {
                for n in &names {
                    if Keysym::named(n).is_some_and(|s| level.contains(&s)) {
                        out.push((code, g, l, n.clone()));
                    }
                }
            }
        }
    }
    out
}

fn check(name: &str) {
    let text = String::from_utf8(bytes(&format!("keymap-{name}.xkb"))).unwrap();
    let want = Keymap::from_text(&text).unwrap();
    let got = Keymap::from_parts(parts(&fixture(name)).unwrap()).unwrap();
    assert_eq!(
        (got.min_keycode(), got.max_keycode()),
        (Keycode(8), Keycode(255))
    );
    assert_eq!(want.min_keycode(), Keycode(8));
    let keys = got.keys().iter().flatten().count();
    assert!(keys > 100, "{name}: the server has {keys} keys");
    let mut expect = compare::parts_of(&want);
    let (cells, types) = pins(name);
    for (code, g, l, n) in &cells {
        let (_, k) = expect.keys.iter_mut().find(|(c, _)| c.0 == *code).unwrap();
        let level = &mut k.groups[*g].levels[*l];
        assert_eq!(
            *level,
            vec![Keysym::named(n).unwrap()],
            "{name}: the text at {code}/{g}/{l}"
        );
        let server = got.key(Keycode(*code)).unwrap().groups()[*g].levels()[*l].to_vec();
        assert_eq!(
            server,
            Vec::new(),
            "{name}: the server at {code}/{g}/{l} holds NoSymbol"
        );
        level.clear();
    }
    for (code, g, t) in &types {
        let ti = expect.types.iter().position(|x| x.name == *t).unwrap();
        let (_, k) = expect.keys.iter_mut().find(|(c, _)| c.0 == *code).unwrap();
        k.groups[*g].type_index = TypeIndex(ti);
    }
    // The server repeats a key that produces no symbol at level 1 of
    // group 1, where the text's compile says such a key does not repeat:
    // the server's answer is pinned for exactly those keys.
    for (_, k) in &mut expect.keys {
        let base = k.groups.first().and_then(|g| g.levels.first());
        if base.is_none_or(|l| l.is_empty()) {
            k.repeat = Repeat::On;
        }
    }
    let want = Keymap::from_parts(expect).unwrap();
    let diff = compare::first_key_difference(&want, &got, (8..=255).map(Keycode));
    assert_eq!(diff, None, "{name}: text on the left, X11 on the right");
}

#[test]
fn the_pinned_cells_are_exactly_the_keysyms_the_capture_could_not_name() {
    for name in ["us", "de", "us_intl", "us_de_ru__grp_win_space_toggle"] {
        let text = String::from_utf8(bytes(&format!("keymap-{name}.xkb"))).unwrap();
        let want = Keymap::from_text(&text).unwrap();
        let derived = derived_cells(name, &want);
        let listed = pins(name).0;
        let lines: Vec<String> = derived
            .iter()
            .map(|(k, g, l, n)| format!("{k} {g} {l} {n}"))
            .collect();
        assert_eq!(
            listed,
            derived,
            "{name}: the list should read\n{}",
            lines.join("\n")
        );
    }
}

#[test]
fn the_us_keymap_from_an_x_server_is_the_text() {
    check("us");
}

#[test]
fn the_german_keymap_from_an_x_server_is_the_text() {
    check("de");
}

#[test]
fn the_us_international_keymap_from_an_x_server_is_the_text() {
    check("us_intl");
}

#[test]
fn three_layouts_from_an_x_server_are_the_text() {
    check("us_de_ru__grp_win_space_toggle");
}

#[test]
fn an_atom_the_caller_cannot_resolve_is_named() {
    let mut f = fixture("us");
    let (gone, _) = f.atoms.remove(0);
    assert_eq!(parts(&f).unwrap_err(), X11KeymapError::MissingAtom(gone));
}

#[test]
fn a_component_the_server_did_not_return_is_named() {
    let mut f = fixture("us");
    // GetNames's `which` at bytes 8..12: drop KeyNames (bit 9).
    let which = u32::from_le_bytes(f.names[8..12].try_into().unwrap()) & !(1 << 9);
    f.names[8..12].copy_from_slice(&which.to_le_bytes());
    let names = GetNamesReply::parse(&f.names);
    match names {
        Ok(_) => assert_eq!(
            parts(&f).unwrap_err(),
            X11KeymapError::MissingPart("KeyNames")
        ),
        Err(_) => {
            // A reply whose mask no longer matches its body is malformed;
            // the missing part is checked on a GetMap without KeyTypes.
            let mut f = fixture("us");
            let present = u16::from_le_bytes(f.map[30..32].try_into().unwrap()) & !1;
            f.map[30..32].copy_from_slice(&present.to_le_bytes());
            assert!(GetMapReply::parse(&f.map).is_ok());
            assert_eq!(
                parts(&f).unwrap_err(),
                X11KeymapError::MissingPart("KeyTypes")
            );
        }
    }
}

#[test]
fn a_key_type_index_past_the_types_is_refused_as_parts() {
    let f = fixture("us");
    let mut p = parts(&f).unwrap();
    p.types.truncate(1);
    let e = Keymap::from_parts(p).unwrap_err();
    assert!(matches!(e, KeymapError::TypeOutOfRange { .. }), "{e:?}");
}
