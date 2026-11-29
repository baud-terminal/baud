//! **`Keymap::from_parts` checks its parts, and builds what `from_text`
//! builds.**

#[path = "support/compare.rs"]
mod compare;

use baud_xkb::*;
use std::path::PathBuf;

fn text(name: &str) -> String {
    let p =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/keymap-{name}.xkb"));
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[test]
fn the_parts_of_a_text_keymap_build_the_same_keymap() {
    for name in ["us", "de", "us_intl", "us_de_ru__grp_win_space_toggle"] {
        let km = Keymap::from_text(&text(name)).unwrap();
        let back = Keymap::from_parts(compare::parts_of(&km)).unwrap();
        assert_eq!(compare::keymap_difference(&km, &back), None, "{name}");
    }
}

/// One two-level type and one key at 10 in 8..=20.
fn small() -> KeymapParts {
    KeymapParts {
        min: Keycode(8),
        max: Keycode(20),
        types: vec![TypeParts {
            name: "TWO_LEVEL".to_string(),
            mask: 1,
            map: vec![TypeEntry {
                mods: 1,
                level: Level(1),
                preserve: 0,
            }],
            levels: LevelCount(2),
        }],
        keys: vec![(
            Keycode(10),
            KeyParts {
                name: "AE01".to_string(),
                groups: vec![GroupParts {
                    type_index: TypeIndex(0),
                    levels: vec![vec![Keysym(0x31)], vec![Keysym(0x21)]],
                }],
                repeat: Repeat::On,
                modmap: 0,
                vmodmap: 0,
            },
        )],
        vmods: Vec::new(),
        group_names: vec!["English (US)".to_string()],
    }
}

#[test]
fn small_parts_make_a_keymap_that_looks_keys_up() {
    let km = Keymap::from_parts(small()).unwrap();
    let mut st = State::new(&km);
    assert_eq!(st.sym(Keycode(10)), Keysym(0x31));
    st.update(
        Mods {
            depressed: 1,
            latched: 0,
            locked: 0,
        },
        0,
    );
    assert_eq!(st.sym(Keycode(10)), Keysym(0x21));
    assert!(st.repeats(Keycode(10)));
    assert_eq!(km.keycode_named("AE01"), Some(Keycode(10)));
}

#[test]
fn a_group_naming_a_missing_type_is_refused() {
    let mut p = small();
    p.keys[0].1.groups[0].type_index = TypeIndex(1);
    assert_eq!(
        Keymap::from_parts(p).unwrap_err(),
        KeymapError::TypeOutOfRange {
            key: Keycode(10),
            group: 0
        }
    );
}

#[test]
fn a_group_with_more_levels_than_its_type_is_refused() {
    let mut p = small();
    p.keys[0].1.groups[0].levels.push(vec![Keysym(0x32)]);
    assert_eq!(
        Keymap::from_parts(p).unwrap_err(),
        KeymapError::TooManyLevels {
            key: Keycode(10),
            group: 0
        }
    );
}

#[test]
fn a_group_with_as_many_levels_as_its_type_is_taken() {
    let p = small();
    assert_eq!(p.keys[0].1.groups[0].levels.len(), p.types[0].levels.0);
    assert!(Keymap::from_parts(p).is_ok());
}

#[test]
fn a_key_outside_the_range_is_refused() {
    for code in [7, 21] {
        let mut p = small();
        p.keys[0].0 = Keycode(code);
        assert_eq!(
            Keymap::from_parts(p).unwrap_err(),
            KeymapError::KeycodeOutOfRange(Keycode(code))
        );
    }
    for code in [8, 20] {
        let mut p = small();
        p.keys[0].0 = Keycode(code);
        assert!(Keymap::from_parts(p).is_ok(), "{code}");
    }
}

#[test]
fn a_minimum_above_the_maximum_is_refused() {
    let mut p = small();
    p.min = Keycode(21);
    assert_eq!(Keymap::from_parts(p).unwrap_err(), KeymapError::MinAboveMax);
    let mut p = small();
    (p.min, p.max) = (Keycode(10), Keycode(10));
    assert!(Keymap::from_parts(p).is_ok());
}
