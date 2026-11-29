//! **Where two keymaps first differ, by keycode.**

#![allow(dead_code)] // Each test binary uses its own share of these.

use baud_xkb::compile::{Key, Type};
use baud_xkb::{
    GroupParts, KeyParts, Keycode, Keymap, KeymapParts, Level, ModMask, TypeEntry, TypeParts,
    VmodParts,
};

/// The virtual modifiers of `mask`, by name and sorted, since two keymaps
/// may number the same virtual modifiers differently.
fn vmod_names(km: &Keymap, mask: ModMask) -> Vec<&str> {
    let mut out: Vec<&str> = km.mod_names()[8..]
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << (8 + i)) != 0)
        .map(|(_, n)| n.as_str())
        .collect();
    out.sort_unstable();
    out
}

fn type_of<'k>(km: &'k Keymap, key: &Key, g: usize) -> Option<&'k Type> {
    km.types().get(key.groups()[g].type_index().0)
}

/// What a key carries: its name, per group its type's name and level
/// count and per level its keysyms, its modmap, its vmodmap by name and
/// its repeat. A key with no keysym at any level has no groups here, as
/// the two sources spell an unbound key with no group or one empty one.
/// Groups are compared as a lookup reaches them: group `g` of a key with
/// fewer groups is its group `g` modulo its count, so a key the server
/// keeps as one group for three identical ones compares in all three.
pub fn key_difference(a: &Keymap, b: &Keymap, code: Keycode) -> Option<String> {
    let groups_of = |km: &Keymap| km.key(code).map_or(0, |k| k.groups().len());
    let n = groups_of(a).max(groups_of(b));
    let describe = |km: &Keymap| -> Option<String> {
        let k = km.key(code)?;
        let bound = k
            .groups()
            .iter()
            .any(|g| g.levels().iter().any(|l| !l.is_empty()));
        let groups: Vec<String> = match bound {
            false => Vec::new(),
            true => (0..n)
                .map(|g| g % k.groups().len())
                .map(|g| {
                    let t = type_of(km, k, g);
                    format!(
                        "{}/{:?}/{:?}",
                        t.map_or("?", |t| t.name()),
                        t.map(|t| t.levels().0),
                        k.groups()[g].levels()
                    )
                })
                .collect(),
        };
        Some(format!(
            "name {} groups {groups:?} modmap {:#x} vmodmap {:?} repeat {:?}",
            k.name(),
            k.modmap(),
            vmod_names(km, k.vmodmap()),
            k.repeat()
        ))
    };
    let (x, y) = (describe(a), describe(b));
    (x != y).then(|| format!("keycode {}:\n  left  {x:?}\n  right {y:?}", code.0))
}

/// The first key in `codes` that differs.
pub fn first_key_difference(
    a: &Keymap,
    b: &Keymap,
    codes: impl Iterator<Item = Keycode>,
) -> Option<String> {
    codes.into_iter().find_map(|c| key_difference(a, b, c))
}

/// A type as a lookup reads it: its map entries, each with the modifiers
/// a match preserves.
fn type_shape(km: &Keymap, t: &Type) -> String {
    let _ = km;
    let entries: Vec<(ModMask, usize, ModMask)> = t
        .map()
        .iter()
        .map(|(m, l)| {
            let p = t
                .preserve()
                .iter()
                .find(|(pm, _)| pm == m)
                .map_or(0, |(_, p)| *p);
            (*m, *l, p)
        })
        .collect();
    format!(
        "{} mask {:#x} levels {} {entries:?}",
        t.name(),
        t.mask(),
        t.levels().0
    )
}

/// Every field a lookup reads, then every key.
pub fn keymap_difference(a: &Keymap, b: &Keymap) -> Option<String> {
    if (a.min_keycode(), a.max_keycode()) != (b.min_keycode(), b.max_keycode()) {
        return Some(format!(
            "range {:?}..={:?} against {:?}..={:?}",
            a.min_keycode(),
            a.max_keycode(),
            b.min_keycode(),
            b.max_keycode()
        ));
    }
    let shapes =
        |km: &Keymap| -> Vec<String> { km.types().iter().map(|t| type_shape(km, t)).collect() };
    if shapes(a) != shapes(b) {
        return Some(format!("types {:?} against {:?}", shapes(a), shapes(b)));
    }
    for (what, x, y) in [
        (
            "mod names",
            a.mod_names().join(" "),
            b.mod_names().join(" "),
        ),
        (
            "vmod real",
            format!("{:?}", a.vmod_real()),
            format!("{:?}", b.vmod_real()),
        ),
        (
            "group names",
            a.group_names().join(" "),
            b.group_names().join(" "),
        ),
    ] {
        if x != y {
            return Some(format!("{what}: {x} against {y}"));
        }
    }
    let raw = |km: &Keymap, c: Keycode| {
        km.key(c).map(|k| {
            let groups: Vec<_> = k
                .groups()
                .iter()
                .map(|g| (g.type_index(), g.levels().to_vec()))
                .collect();
            (
                k.name().to_string(),
                groups,
                k.repeat(),
                k.modmap(),
                k.vmodmap(),
            )
        })
    };
    (a.min_keycode().0..=a.max_keycode().0)
        .map(Keycode)
        .find(|c| raw(a, *c) != raw(b, *c))
        .map(|c| format!("keycode {}: {:?} against {:?}", c.0, raw(a, c), raw(b, c)))
}
/// The parts a keymap was built from, read back through its accessors.
pub fn parts_of(km: &Keymap) -> KeymapParts {
    let types = km
        .types()
        .iter()
        .map(|t| TypeParts {
            name: t.name().to_string(),
            mask: t.mask(),
            map: t
                .map()
                .iter()
                .map(|(m, l)| TypeEntry {
                    mods: *m,
                    level: Level(*l),
                    preserve: t
                        .preserve()
                        .iter()
                        .find(|(pm, _)| pm == m)
                        .map_or(0, |(_, p)| *p),
                })
                .collect(),
            levels: t.levels(),
        })
        .collect();
    let keys = km
        .keys()
        .iter()
        .enumerate()
        .filter_map(|(i, k)| {
            let k = k.as_ref()?;
            let code = Keycode(km.min_keycode().0 + u32::try_from(i).ok()?);
            Some((
                code,
                KeyParts {
                    name: k.name().to_string(),
                    groups: k
                        .groups()
                        .iter()
                        .map(|g| GroupParts {
                            type_index: g.type_index(),
                            levels: g.levels().to_vec(),
                        })
                        .collect(),
                    repeat: k.repeat(),
                    modmap: k.modmap(),
                    vmodmap: k.vmodmap(),
                },
            ))
        })
        .collect();
    KeymapParts {
        min: km.min_keycode(),
        max: km.max_keycode(),
        types,
        keys,
        vmods: km.mod_names()[8..]
            .iter()
            .zip(km.vmod_real())
            .map(|(n, r)| VmodParts {
                name: n.clone(),
                real: *r,
            })
            .collect(),
        group_names: km.group_names().to_vec(),
    }
}
