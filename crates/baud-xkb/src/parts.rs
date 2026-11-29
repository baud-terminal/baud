//! **A keymap from its parts, for a source that hands it over compiled.**
//!
//! An X server answers XKB's GetMap and GetNames with the keymap already
//! compiled: the key types in real bits, each key's groups by type index,
//! the modifier maps and the virtual modifiers' real encodings. Those are
//! the parts here, and [`Keymap::from_parts`] checks that they hang
//! together before the keymap takes them. The keymap it builds is the one
//! [`Keymap::from_text`] builds for the same keymap.

use crate::compile::{Group, Key, Keycode, Keymap, ModMask, REAL_NAMES, Type};
use crate::keysym::Keysym;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// A key type's index in [`KeymapParts::types`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeIndex(pub usize);

/// How many levels a key type has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LevelCount(pub usize);

/// A shift level, from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Level(pub usize);

/// Whether a key repeats while held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Repeat {
    On,
    Off,
}

/// One map entry of a key type, in real bits: the level when the masked
/// state equals `mods`, and the modifiers that entry does not consume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeEntry {
    pub mods: ModMask,
    pub level: Level,
    pub preserve: ModMask,
}

/// A key type, in real bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeParts {
    pub name: String,
    /// The modifiers the type considers.
    pub mask: ModMask,
    pub map: Vec<TypeEntry>,
    pub levels: LevelCount,
}

/// One group of a key: its type, and its keysyms per level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupParts {
    pub type_index: TypeIndex,
    pub levels: Vec<Vec<Keysym>>,
}

/// One key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyParts {
    pub name: String,
    pub groups: Vec<GroupParts>,
    pub repeat: Repeat,
    /// The real modifiers bound to the key.
    pub modmap: ModMask,
    /// The virtual modifiers bound to the key, as virtual bits: bit
    /// `8 + i` the `i`th of [`KeymapParts::vmods`].
    pub vmodmap: ModMask,
}

/// A virtual modifier: its name and its real encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmodParts {
    pub name: String,
    pub real: ModMask,
}

/// A keymap as a compiled source hands it over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeymapParts {
    pub min: Keycode,
    pub max: Keycode,
    pub types: Vec<TypeParts>,
    pub keys: Vec<(Keycode, KeyParts)>,
    pub vmods: Vec<VmodParts>,
    pub group_names: Vec<String>,
}

/// Why parts make no keymap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeymapError {
    /// A group of `key` names a type the parts do not hold.
    TypeOutOfRange { key: Keycode, group: usize },
    /// A group of `key` has more levels than its type.
    TooManyLevels { key: Keycode, group: usize },
    /// A key lies outside `min..=max`.
    KeycodeOutOfRange(Keycode),
    /// `min` is above `max`.
    MinAboveMax,
}

impl core::fmt::Display for KeymapError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self, f)
    }
}

impl Keymap {
    /// The keymap the parts describe, once every key lies in
    /// `min..=max` and every group's type exists and has room for the
    /// group's levels. A keycode given twice keeps the last key.
    pub fn from_parts(parts: KeymapParts) -> Result<Keymap, KeymapError> {
        let (min, max) = (parts.min, parts.max);
        if min > max {
            return Err(KeymapError::MinAboveMax);
        }
        let span = usize::try_from(max.0 - min.0)
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(KeymapError::KeycodeOutOfRange(max))?;
        let mut keys: Vec<Option<Key>> = (0..span).map(|_| None).collect();
        for (code, kp) in parts.keys {
            let slot = (min..=max)
                .contains(&code)
                .then(|| usize::try_from(code.0 - min.0).ok())
                .flatten()
                .ok_or(KeymapError::KeycodeOutOfRange(code))?;
            let mut groups = Vec::with_capacity(kp.groups.len());
            for (group, g) in kp.groups.into_iter().enumerate() {
                let t = parts
                    .types
                    .get(g.type_index.0)
                    .ok_or(KeymapError::TypeOutOfRange { key: code, group })?;
                if g.levels.len() > t.levels.0 {
                    return Err(KeymapError::TooManyLevels { key: code, group });
                }
                groups.push(Group {
                    type_index: g.type_index.0,
                    levels: g.levels,
                });
            }
            keys[slot] = Some(Key {
                name: kp.name,
                groups,
                repeats: kp.repeat == Repeat::On,
                modmap: kp.modmap,
                vmodmap: kp.vmodmap,
            });
        }
        let num_groups = keys
            .iter()
            .flatten()
            .map(|k| k.groups.len())
            .max()
            .unwrap_or(1)
            .max(1);
        let types = parts
            .types
            .into_iter()
            .map(|t| Type {
                name: t.name,
                mask: t.mask,
                map: t.map.iter().map(|e| (e.mods, e.level.0)).collect(),
                preserve: t
                    .map
                    .iter()
                    .filter(|e| e.preserve != 0)
                    .map(|e| (e.mods, e.preserve))
                    .collect(),
                levels: t.levels.0,
            })
            .collect();
        let mut mod_names: Vec<String> = REAL_NAMES.iter().map(|s| s.to_string()).collect();
        mod_names.extend(parts.vmods.iter().map(|v| v.name.clone()));
        Ok(Keymap {
            min_keycode: min.0,
            max_keycode: max.0,
            keys,
            types,
            mod_names,
            vmod_real: parts.vmods.iter().map(|v| v.real).collect(),
            num_groups,
            group_names: parts.group_names,
        })
    }
}
