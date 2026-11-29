//! The generated modules are audited here, since they are written to
//! `OUT_DIR` and the repository's audit walks the source tree: no field is
//! a `bool`, and the fields typed by a raw integer -- directly, through a
//! generated alias of one, or as an array, slice or `Option` of one -- are
//! held at a pinned count, which may go down and never up.

const MODULES: [(&str, &str); 14] = [
    (
        "xproto",
        include_str!(concat!(env!("OUT_DIR"), "/xproto.rs")),
    ),
    (
        "bigreq",
        include_str!(concat!(env!("OUT_DIR"), "/bigreq.rs")),
    ),
    (
        "xc_misc",
        include_str!(concat!(env!("OUT_DIR"), "/xc_misc.rs")),
    ),
    ("ge", include_str!(concat!(env!("OUT_DIR"), "/ge.rs"))),
    (
        "render",
        include_str!(concat!(env!("OUT_DIR"), "/render.rs")),
    ),
    ("shape", include_str!(concat!(env!("OUT_DIR"), "/shape.rs"))),
    (
        "xfixes",
        include_str!(concat!(env!("OUT_DIR"), "/xfixes.rs")),
    ),
    ("randr", include_str!(concat!(env!("OUT_DIR"), "/randr.rs"))),
    ("sync", include_str!(concat!(env!("OUT_DIR"), "/sync.rs"))),
    ("dri3", include_str!(concat!(env!("OUT_DIR"), "/dri3.rs"))),
    (
        "present",
        include_str!(concat!(env!("OUT_DIR"), "/present.rs")),
    ),
    ("shm", include_str!(concat!(env!("OUT_DIR"), "/shm.rs"))),
    ("xkb", include_str!(concat!(env!("OUT_DIR"), "/xkb.rs"))),
    (
        "xinput",
        include_str!(concat!(env!("OUT_DIR"), "/xinput.rs")),
    ),
];

const RAW: [&str; 10] = [
    "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "usize", "isize",
];

/// The raw-integer fields of the generated modules.
const RAW_FIELDS: usize = 2483;

/// Every struct field of every module, as its name and its type with any
/// `Option`, array or slice taken off.
fn fields() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (m, src) in MODULES {
        for line in src.lines() {
            let l = line.trim();
            let Some(body) = l.strip_suffix(',') else {
                continue;
            };
            let body = body.strip_prefix("pub ").unwrap_or(body);
            let Some((name, ty)) = body.split_once(": ") else {
                continue;
            };
            if !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '#')
            {
                continue;
            }
            let mut t = ty.trim();
            for (open, close) in [("Option<", ">"), ("&'a [", "]"), ("[", "]")] {
                if let Some(inner) = t.strip_prefix(open).and_then(|x| x.strip_suffix(close)) {
                    t = inner.split(';').next().unwrap_or(inner).trim();
                }
            }
            out.push((format!("{m}::{name}"), t.to_string()));
        }
    }
    out
}

/// The generated aliases of a raw integer, such as `Timestamp`.
fn aliases() -> Vec<String> {
    let mut out = Vec::new();
    for (_, src) in MODULES {
        for l in src.lines() {
            if let Some((name, ty)) = l
                .strip_prefix("pub type ")
                .and_then(|r| r.strip_suffix(';'))
                .and_then(|r| r.split_once(" = "))
            {
                if RAW.contains(&ty) {
                    out.push(name.to_string());
                }
            }
        }
    }
    out
}

#[test]
fn no_generated_field_is_a_bool() {
    let bools: Vec<_> = fields().into_iter().filter(|(_, t)| t == "bool").collect();
    assert!(bools.is_empty(), "bool fields: {bools:?}");
}

#[test]
fn the_generated_raw_integer_fields_are_at_their_count() {
    let al = aliases();
    let raw = fields()
        .into_iter()
        .filter(|(_, t)| RAW.contains(&t.as_str()) || al.contains(t))
        .count();
    assert!(raw > 0, "the count reads nothing");
    assert_eq!(raw, RAW_FIELDS, "raw-integer fields");
}
