//! Domain model as a type system.
//!
//! Every rule here is enforced by the compiler rather than by a comment. The
//! doc comments say *which measurement* made each rule necessary, but the rule
//! itself is structural — the wrong program does not build.
//!
//! Four techniques, in order of how much they buy:
//!
//! 1. **Generative brands** for anything whose validity depends on a mutable
//!    context. A `RowIdx` is meaningless once `cols` changes; a branded
//!    lifetime makes reusing one a type error rather than a silent wrong answer.
//! 2. **Typestate** for one-way lifecycles. `push_run` simply does not exist on
//!    a completed line.
//! 3. **Opaque newtypes with no arithmetic.** You cannot add a `LineIdx` to a
//!    `RowIdx` because neither exposes its integer.
//! 4. **Constructor narrowing.** `DisplayWidth` can only be built from a
//!    `WidthTable`, and no font type exists in this crate to pass instead.

#![no_std]
// `put_ascii_run` writes 27% of the cells on the streaming payload and costs
// 5.3x per cell what `slice::fill` does for the other 73%, because it was a
// scalar loop -- `otool -tv` showed no vector register in it at all. This
// feature is what lets it store eight cells at a time.
#![feature(portable_simd)]
// `ModeBit`'s bound on the `u32` bitset counts the variants with
// `core::mem::variant_count` rather than naming the last one, which went stale
// twice (`vt/mode.rs`).
#![feature(variant_count)]
// kitty's `oklch(` and `lab(` colours take square roots
// (`crates/baud-domain/src/themefile/oklab.rs`), and the hardware's is correctly rounded, as
// kitty's libm and Go's `math.Sqrt` are; `core` has it only behind this.
#![feature(core_float_math)]
#![forbid(unsafe_code)]

// `Pixel::zeroed_vec`, for a host with an allocator: the arena from zeroed
// memory. Off by default; `baud-core`'s `alloc` turns it on.
#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "alloc")]
mod admitted;
mod base64;
mod bidi;
#[cfg(feature = "alloc")]
mod owned_text;
mod bidi_data {
    //! Bidirectional data, compiled by `build/bidi.rs` from the sources
    //! pinned in `docs/research/sources/MANIFEST.toml`
    //! (`[[source: unicode-derivedbidiclass]]`, `[[source: unicode-data]]`,
    //! `[[source: unicode-bidimirroring]]`,
    //! `[[source: unicode-bidibrackets]]`,
    //! `[[source: unicode-propertyvaluealiases]]`). BIDI is one byte a code
    //! point: the low five bits `BidiClass`, bit 5 Bidi_Mirrored, bits 6-7
    //! the bracket type; MIRROR is two, the mirroring glyph's index and the
    //! bracket pair; BOX_COUNTERPART is a Box Drawing character's left-right
    //! counterpart.
    include!(concat!(env!("OUT_DIR"), "/bidi_data.rs"));
}
pub mod bmp;
mod brand;
mod cache;
mod caseless;
mod caseless_data {
    //! What a font family name compares, compiled by `build/caseless.rs`
    //! from `[[source: unicode-casefolding]]`'s full case folding (status C
    //! and F) pinned in `docs/research/sources/MANIFEST.toml`, for the
    //! default caseless match of `[[source: unicode17-ch3]]` D144 that
    //! `[[source: css-fonts-3]]` section 5.1 names.
    include!(concat!(env!("OUT_DIR"), "/caseless_data.rs"));
}
mod cell;
mod cluster_data {
    //! **UAX #29 as a transition table**, compiled by `build/cluster.rs`
    //! from the grapheme cluster boundary rules (`[[source: uax29]]`
    //! section 3.1.1). `ClusterRules::is_break_by_rules` walks the GB rules
    //! in order and writes back four fields; both are branchy, and on
    //! emoji-heavy text the branches are exactly the unpredictable ones.
    //! The machine's whole state is `prev`, `ri`, `pict` and `incb` -- 270
    //! combinations nominally and **94 reachable** -- and its input is the
    //! byte the flat property table already returns, four bits of class
    //! and four of lookback. So the transition fits one byte, 94 x 256 =
    //! 24,064 bytes, and the whole machine is a `u8` and one indexed load.
    //! `the_cluster_table_agrees_with_the_rules` replays every reachable
    //! state against every input through the crate's rules.
    include!(concat!(env!("OUT_DIR"), "/cluster_data.rs"));
}
mod clipboard_read;
mod colour_name;
pub mod contrast;
mod copies;
mod link_table;

/// One entry of the UAX #29 transition table: bit 7 is the break decision,
/// bits 0..7 the next state. Exposed so
/// `the_cluster_table_agrees_with_the_rules` can check the table
/// `build/cluster.rs` compiles against the crate's own rules.
pub fn cluster_next(state: u8, input: u8) -> u8 {
    cluster_data::CLUSTER_NEXT[(state as usize) * 256 + input as usize]
}
pub mod dbus;
mod dec_graphics {
    //! DEC Special Graphics, compiled by `build/dec_graphics.rs` from
    //! `[[source: xterm-charsets]]`' `map_DEC_Spec_Graphic`.
    //!
    //! Indexed by `byte - DEC_GRAPHICS_FIRST`, covering `_` through `~`: the
    //! set's 32 positions. `0x5F`, "Blank" (`[[source: vt100-ug-ch3]]` Table
    //! 3-9), stores U+0020 SPACE, which the macro leaves `UNDEF`; the other 31
    //! are the macro's.
    include!(concat!(env!("OUT_DIR"), "/dec_graphics.rs"));
}
mod dec_sets_data {
    //! The DEC 94-character sets beyond DEC Special Graphics and the
    //! national replacement sets, compiled by `build/dec_sets.rs` from
    //! `[[source: xterm-charsets]]` and `[[source: unicode-jis0201]]`.
    //!
    //! Each table is indexed by `byte - 0x21`, 2/1 through 7/14, and holds
    //! every position: SP and DEL are not graphic characters of a
    //! 94-character set (`[[source: dec-std-070]]` 070-3 §3.4.1-3.4.2) and
    //! never index it. A reserved position holds DEC's error character.
    include!(concat!(env!("OUT_DIR"), "/dec_sets_data.rs"));
}
mod damage;
mod decode;
mod decoration;
mod expression;
mod font;
#[cfg(feature = "alloc")]
mod foreign;
mod frame;
mod frame_plan;
mod frozen;
pub mod gif;
mod grapheme;
mod grapheme_data {
    //! Grapheme-cluster data, compiled by `build/grapheme.rs` from the
    //! sources pinned in `docs/research/sources/MANIFEST.toml`
    //! (`[[source: gbp-data]]`, `[[source: emoji-data]]`,
    //! `[[source: dcp-data]]`, `[[source: gc-data]]`,
    //! `[[source: unicode-propertyvaluealiases]]`). BREAK is one byte a code
    //! point: the low four bits `GraphemeClass`, the high four `Lookback`.
    //! The class and the lookback sets are one table because the cluster
    //! rules need them together: 32,768 bytes against the 21,032 of a class
    //! trie and four range tables, and a probe that added a whole table
    //! lookup to `Width::of` measured flat, so the loads were never the cost
    //! and the binary searches' branches were. SPACING_EXTEND is the 46
    //! ranges of spacing marks UAX #29 classes Extend.
    include!(concat!(env!("OUT_DIR"), "/grapheme_data.rs"));
}
mod grid;
mod group_ask;
mod history;
mod ignorable_data {
    //! `Default_Ignorable_Code_Point`, compiled by `build/ignorable.rs` from
    //! `[[source: dcp-data]]`.
    include!(concat!(env!("OUT_DIR"), "/ignorable_data.rs"));
}
mod image;
mod input;
mod interpolate;
mod interval_map;
mod iso96_data {
    //! The six 96-character sets `ESC - . /` designate, compiled by
    //! `build/iso96.rs` from Unicode's ISO 8859 mapping files.
    //!
    //! Each table is indexed by `code - 0x20`, the 7-bit code, 2/0 through
    //! 7/15: a 96-character set has a character at SP's and DEL's positions
    //! too (`[[source: ecma35]]` 8.3.1). An unassigned position holds DEC's
    //! error character.
    include!(concat!(env!("OUT_DIR"), "/iso96_data.rs"));
}
mod joining;
mod joining_data {
    //! Cursive-joining data, compiled by `build/joining.rs` from the
    //! sources pinned in `docs/research/sources/MANIFEST.toml`
    //! (`[[source: unicode-arabicshaping]]`, `[[source: gc-data]]`,
    //! `[[source: unicode-derivedjoiningtype]]`,
    //! `[[source: unicode-propertyvaluealiases]]`).
    include!(concat!(env!("OUT_DIR"), "/joining_data.rs"));
}
pub mod jpeg;
mod kitty;
mod layout;
mod line;
mod linebreak;
mod linebreak_data {
    //! Line-breaking data, compiled by `build/linebreak.rs` from the
    //! sources pinned in `docs/research/sources/MANIFEST.toml`
    //! (`[[source: unicode-linebreak]]`, `[[source: gc-data]]`,
    //! `[[source: eaw-data]]`, `[[source: emoji-data]]`,
    //! `[[source: unicode-propertyvaluealiases]]`). LINE is one byte a code
    //! point: the low six bits `LineClass` as UAX #14's LB1 resolves it
    //! (`[[source: uax14]]`), bit 6 East_Asian_Width F, W or H, bit 7
    //! Extended_Pictographic and unassigned.
    include!(concat!(env!("OUT_DIR"), "/linebreak_data.rs"));
}
mod merged;
mod merged_data {
    //! **One table for both questions the per-character path asks**,
    //! compiled by `build/merged.rs` from the grapheme and width tables.
    //! `Width::of` and `GraphemeClass::of_with_lookback` are two two-stage
    //! tries over the same `cp >> 8` shape: four loads to answer what is
    //! one question about one codepoint. Packing the fields does not work
    //! -- the grapheme leaf spends all eight bits on four of class and four
    //! of lookback, and width needs more -- but only 33 distinct `(class,
    //! lookback, width)` triples occur in the whole of Unicode, so the leaf
    //! indexes a palette: one byte and two loads, and the Basic
    //! Multilingual Plane flat, one load. `the_merged_table_agrees_with_both_tries`
    //! checks every one of the 1,114,112 codepoints against the two tries.
    include!(concat!(env!("OUT_DIR"), "/merged_data.rs"));
}
mod multicell;
mod nrcs_data;
mod placeholder;
mod placeholder_data {
    //! The Unicode placeholder diacritics, compiled by `build/placeholder.rs`
    //! from the codepoints of kitty's list
    //! (`[[source: kitty-placeholder-diacritics]]`, read from
    //! `[[source: kitty-rowcolumn-diacritics]]`).
    include!(concat!(env!("OUT_DIR"), "/placeholder_data.rs"));
}
pub mod png;
mod pos;
mod premultiply;
mod prompts;
mod quantity;
mod readings;
mod regis;
mod scan;
mod search;
mod search_data {
    //! What a search compares, compiled by `build/search.rs` from the
    //! sources pinned in `docs/research/sources/MANIFEST.toml`:
    //! `[[source: unicode-data]]`'s canonical decompositions and combining
    //! classes and `[[source: unicode-casefolding]]`'s full case folding
    //! (status C and F), for the canonical caseless match of
    //! `[[source: unicode17-ch3]]` D145.
    include!(concat!(env!("OUT_DIR"), "/search_data.rs"));
}
mod sequence;
mod sequence_data {
    //! The sequences the Unicode Standard names, as a trie, compiled by
    //! `build/sequence.rs` from UTS #51's RGI emoji sequences
    //! (`[[source: emoji17-sequences]]`, `[[source: emoji17-zwj-sequences]]`)
    //! and the standardized emoji variation sequences
    //! (`[[source: emoji-variation-sequences]]`).
    include!(concat!(env!("OUT_DIR"), "/sequence_data.rs"));
}
mod shown_controls;
mod sixel;
mod sixel_dump;
mod sniff;
mod source;
#[cfg(feature = "alloc")]
mod span_set;
mod store;
mod style;
mod substitute;
mod term_read;
pub mod terminfo;
pub mod themefile;
mod time;
mod tracked;
pub mod unchecked;
mod variables;
mod variants;
pub mod vs16;
mod vt;
mod width;
mod write_combined;
mod written_runs;
mod width_data {
    //! Width data, compiled by `build/width.rs` from the sources pinned in
    //! `docs/research/sources/MANIFEST.toml` (`[[source: eaw-data]]`,
    //! `[[source: eaw-data-8]]`, `[[source: gc-data]]`,
    //! `[[source: unicode-proplist-17]]`, `[[source: emoji-data]]`,
    //! `[[source: unicode-propertyvaluealiases]]`). WIDTH and WIDTH8 are two
    //! bits a code point, four a byte: 0 narrow, 1 zero, 2 wide, 3
    //! ambiguous, under Unicode 17.0.0's East_Asian_Width and 8.0.0's. A
    //! two-stage trie is consulted once per **non-ASCII codepoint** and
    //! never per byte: printable ASCII, the ~94% path, never reaches it.
    include!(concat!(env!("OUT_DIR"), "/width_data.rs"));
}
pub mod zlib;

#[cfg(feature = "alloc")]
pub use admitted::*;
pub use base64::*;
pub use bidi::*;
pub use brand::*;
pub use cache::*;
pub use caseless::*;
pub use cell::*;
pub use clipboard_read::*;
pub use copies::*;
pub use damage::*;
pub use dec_graphics::*;
pub use decode::*;
pub use decoration::*;
pub use expression::*;
pub use font::*;
#[cfg(feature = "alloc")]
pub use foreign::*;
pub use frame::*;
pub use frame_plan::*;
pub use frozen::*;
pub use grapheme::*;
pub use grid::*;
pub use group_ask::*;
pub use history::*;
pub use image::*;
pub use input::*;
pub use interpolate::*;
pub use interval_map::*;
pub use joining::*;
pub use kitty::*;
pub use layout::*;
pub use line::*;
pub use linebreak::*;
pub use link_table::*;
pub use merged::*;
pub use multicell::*;
pub use nrcs_data::*;
#[cfg(feature = "alloc")]
pub use owned_text::*;
pub use placeholder::*;
pub use pos::*;
pub use premultiply::*;
pub use prompts::*;
pub use quantity::*;
pub use readings::*;
pub use regis::*;
pub use scan::*;
pub use search::*;
pub use shown_controls::*;
pub use sixel::*;
pub use sixel_dump::*;
pub use sniff::*;
pub use source::*;
#[cfg(feature = "alloc")]
pub use span_set::*;
pub use store::*;
pub use style::*;
pub use substitute::*;
pub use term_read::*;
pub use time::*;
pub use tracked::*;
pub use variables::*;
pub use variants::*;
pub use vs16::Vs16Width;
pub use vt::*;
pub use width::*;
pub use write_combined::*;
pub use written_runs::{
    MarkedSlice, RunsOwed, StampedRuns, WriteStamp, WrittenRuns, WrittenSerial,
};

#[cfg(test)]
mod endian_gates {
    extern crate std;
    use std::string::String;
    use std::vec::Vec;

    /// The lines of `src` holding a `cfg` that names a byte order other
    /// than little-endian, whose block does not open on `compile_error!`.
    fn unchecked(src: &str) -> Vec<String> {
        let lines: Vec<&str> = src.lines().collect();
        let mut found = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") || !code.starts_with("#[cfg(") {
                continue;
            }
            let little = concat!("target_endian = ", "\"little\"");
            let other = code.contains(concat!("not(target_", "endian"))
                || (code.contains(concat!("target_", "endian")) && !code.contains(little));
            if !other {
                continue;
            }
            let next: String = lines[i + 1..]
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty() && !l.starts_with("//"))
                .take(2)
                .collect();
            if !next.starts_with(concat!("{compile_", "error!(")) {
                found.push(String::from(code));
            }
        }
        found
    }

    /// **No big-endian arm is left unchecked**: every `cfg` in this crate
    /// that names a byte order other than little-endian opens a block whose
    /// first item is `compile_error!`, since every target baud builds for is
    /// little-endian. The control: the matcher finds the one unchecked arm
    /// of a fixed source holding a refusing arm too.
    #[test]
    fn no_big_endian_arm_is_left_unchecked() {
        let control = concat!(
            "#[cfg(target_endian = \"big\")]\n{\n    compile_",
            "error!(\"no\")\n}\n",
            "#[cfg(not(target_endian = \"little\"))]\nfor x in y {}\n",
        );
        assert_eq!(unchecked(control).len(), 1, "the control's one arm");
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut paths = std::vec![std::path::PathBuf::from(src)];
        let mut found = Vec::new();
        while let Some(p) = paths.pop() {
            if p.is_dir() {
                for e in std::fs::read_dir(&p).expect("a source folder") {
                    paths.push(e.expect("an entry").path());
                }
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).expect("a source file");
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            for arm in unchecked(&text) {
                found.push(std::format!("{}: {arm}", name.clone().unwrap_or_default()));
            }
        }
        found.sort();
        assert!(found.is_empty(), "unchecked big-endian arms: {found:?}");
    }
}
