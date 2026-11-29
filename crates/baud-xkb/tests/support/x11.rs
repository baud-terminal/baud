//! **An X server's keymap, as the parts `Keymap::from_parts` takes.**
//!
//! X5 moves this into baud-present-x11's keyboard module; it lives here
//! until then so the X11 oracle can check it.
//!
//! The caller asks the server, for the core keyboard, for GetMap with
//! KeyTypes, KeySyms, ModifierMap, ExplicitComponents, VirtualMods and
//! VirtualModMap; GetNames with KeyTypeNames, KeyNames, VirtualModNames
//! and GroupNames; and GetControls, whose per-key repeat bits say which
//! keys repeat. ExplicitComponents is not read here. `atom` resolves the
//! names GetNames gives as atoms. Keycodes are the X keycodes as they
//! are: the X keycode is evdev's plus eight, the number the keymap text
//! uses.
//!
//! A key type's map entry the server marks inactive -- one whose virtual
//! modifiers are bound to no real modifier -- is left out, since a lookup
//! never takes it. A keycode with neither a name nor a keysym is no key.

use baud_x11::Boolean;
use baud_x11::xkb::{GetControlsReply, GetMapReply, GetNamesReply};
use baud_x11::xproto::Atom;
use baud_xkb::{
    GroupParts, KeyParts, Keycode, KeymapError, KeymapParts, Keysym, Level, LevelCount, ModMask,
    Repeat, TypeEntry, TypeIndex, TypeParts, VmodParts,
};

/// Why the replies make no parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X11KeymapError {
    /// `atom` resolves none of these.
    MissingAtom(Atom),
    /// A GetMap or GetNames component the caller asks for was not returned.
    MissingPart(&'static str),
    /// The parts do not hang together.
    Parts(KeymapError),
}

/// The highest virtual modifier bit XKB has.
const VMODS: usize = 16;

pub fn parts_from_x11<'a>(
    map: &GetMapReply<'_>,
    names: &GetNamesReply<'_>,
    controls: &GetControlsReply,
    atom: impl Fn(Atom) -> Option<&'a str>,
) -> Result<KeymapParts, X11KeymapError> {
    let name_of = |a: Atom| atom(a).ok_or(X11KeymapError::MissingAtom(a));
    let missing = X11KeymapError::MissingPart;
    let min = Keycode(u32::from(map.min_key_code()));
    let max = Keycode(u32::from(map.max_key_code()));

    let type_names = names.key_type_names().ok_or(missing("KeyTypeNames"))?;
    let mut types = Vec::new();
    for (t, n) in map
        .key_types()
        .ok_or(missing("KeyTypes"))?
        .types_rtrn()
        .zip(type_names.type_names())
    {
        let preserve: Vec<ModMask> = match t.has_preserve() {
            Boolean::True => t.preserve().map(|p| p.mask.0).collect(),
            Boolean::False => Vec::new(),
        };
        let map = t
            .map()
            .enumerate()
            .filter(|(_, e)| e.active == Boolean::True)
            .map(|(i, e)| TypeEntry {
                mods: e.mods_mask.0,
                level: Level(usize::from(e.level)),
                preserve: preserve.get(i).copied().unwrap_or(0),
            })
            .collect();
        types.push(TypeParts {
            name: name_of(n)?.to_string(),
            mask: t.mods_mask().0,
            map,
            levels: LevelCount(usize::from(t.num_levels())),
        });
    }

    // The virtual modifiers by bit: the real masks come one per bit set in
    // GetMap's mask, the names one per bit set in GetNames's.
    let mut real: [Option<ModMask>; VMODS] = [None; VMODS];
    let mut reals = map
        .map_virtual_mods()
        .ok_or(missing("VirtualMods"))?
        .vmods_rtrn();
    let mut vname: [Option<&str>; VMODS] = [None; VMODS];
    let mut vnames = names
        .virtual_mod_names()
        .ok_or(missing("VirtualModNames"))?
        .virtual_mod_names();
    for bit in 0..VMODS {
        if map.virtual_mods().0 & (1 << bit) != 0 {
            real[bit] = reals.next().map(ModMask::from);
        }
        if names.virtual_mods().0 & (1 << bit) != 0 {
            if let Some(a) = vnames.next() {
                vname[bit] = Some(name_of(a)?);
            }
        }
    }
    let mut vmods = Vec::new();
    let mut index_of: [Option<usize>; VMODS] = [None; VMODS];
    for bit in 0..VMODS {
        if let Some(n) = vname[bit] {
            index_of[bit] = Some(vmods.len());
            vmods.push(VmodParts {
                name: n.to_string(),
                real: real[bit].unwrap_or(0),
            });
        }
    }

    let span = usize::try_from(max.0 - min.0 + 1).unwrap_or(0);
    let slot = |code: Keycode| usize::try_from(code.0.checked_sub(min.0)?).ok();
    let mut keys: Vec<KeyParts> = (0..span)
        .map(|_| KeyParts {
            name: String::new(),
            groups: Vec::new(),
            repeat: Repeat::Off,
            modmap: 0,
            vmodmap: 0,
        })
        .collect();

    let key_names = names.key_names().ok_or(missing("KeyNames"))?;
    let first = Keycode(u32::from(names.first_key()));
    for (i, kn) in key_names.key_names().enumerate() {
        let code = Keycode(first.0 + u32::try_from(i).unwrap_or(u32::MAX));
        if let Some(k) = slot(code).and_then(|s| keys.get_mut(s)) {
            let end = kn.name.iter().position(|b| *b == 0).unwrap_or(4);
            k.name = String::from_utf8_lossy(&kn.name[..end]).into_owned();
        }
    }

    let first = Keycode(u32::from(map.first_key_sym()));
    for (i, ks) in map
        .key_syms()
        .ok_or(missing("KeySyms"))?
        .syms_rtrn()
        .enumerate()
    {
        let code = Keycode(first.0 + u32::try_from(i).unwrap_or(u32::MAX));
        let Some(k) = slot(code).and_then(|s| keys.get_mut(s)) else {
            continue;
        };
        let syms: Vec<u32> = ks.syms().collect();
        let width = usize::from(ks.width());
        let n = usize::from(ks.group_info() & 0x0f);
        for (g, &ti) in ks.kt_index().iter().take(n).enumerate() {
            let type_index = TypeIndex(usize::from(ti));
            let count = types.get(type_index.0).map_or(width, |t| t.levels.0);
            let levels = (0..count)
                .map(|l| match syms.get(g * width + l) {
                    Some(&s) if l < width && s != 0 => vec![Keysym(s)],
                    _ => Vec::new(),
                })
                .collect();
            k.groups.push(GroupParts { type_index, levels });
        }
    }

    for m in map
        .modifier_map()
        .ok_or(missing("ModifierMap"))?
        .modmap_rtrn()
    {
        if let Some(k) = slot(Keycode(u32::from(m.keycode))).and_then(|s| keys.get_mut(s)) {
            k.modmap = m.mods.0;
        }
    }
    for m in map
        .virtual_mod_map()
        .ok_or(missing("VirtualModMap"))?
        .vmodmap_rtrn()
    {
        if let Some(k) = slot(Keycode(u32::from(m.keycode))).and_then(|s| keys.get_mut(s)) {
            for (bit, i) in index_of.iter().enumerate() {
                if let (true, Some(i)) = (m.vmods.0 & (1 << bit) != 0, i) {
                    k.vmodmap |= 1 << (8 + i);
                }
            }
        }
    }

    let group_names = names
        .value_list_group_names()
        .ok_or(missing("GroupNames"))?
        .groups()
        .map(|a| name_of(a).map(str::to_string))
        .collect::<Result<Vec<_>, _>>()?;

    let mut out = Vec::new();
    for (i, mut k) in keys.into_iter().enumerate() {
        let code = Keycode(min.0 + u32::try_from(i).unwrap_or(u32::MAX));
        let byte = controls
            .per_key_repeat
            .get(usize::try_from(code.0 / 8).unwrap_or(usize::MAX));
        if byte.is_some_and(|b| b & (1 << (code.0 % 8)) != 0) {
            k.repeat = Repeat::On;
        }
        if !k.name.is_empty() || !k.groups.is_empty() {
            out.push((code, k));
        }
    }
    let parts = KeymapParts {
        min,
        max,
        types,
        keys: out,
        vmods,
        group_names,
    };
    baud_xkb::Keymap::from_parts(parts.clone()).map_err(X11KeymapError::Parts)?;
    Ok(parts)
}
