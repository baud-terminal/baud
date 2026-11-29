//! Every generated decoder, given the bytes of a message it accepts cut
//! short anywhere, answers `Malformed::Short` and never panics.

use alloc::vec::Vec;
use proptest::prelude::*;

use crate::wire::{Decoder, Malformed};

fn all() -> Vec<&'static Decoder> {
    [
        crate::xproto::DECODERS,
        crate::bigreq::DECODERS,
        crate::xc_misc::DECODERS,
        crate::ge::DECODERS,
        crate::render::DECODERS,
        crate::shape::DECODERS,
        crate::xfixes::DECODERS,
        crate::randr::DECODERS,
        crate::sync::DECODERS,
        crate::dri3::DECODERS,
        crate::present::DECODERS,
        crate::shm::DECODERS,
        crate::xkb::DECODERS,
        crate::xinput::DECODERS,
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Runs `d` over `bytes`, its header stamped in, and every cut of what it
/// accepted.
fn check(d: &Decoder, mut bytes: Vec<u8>, len_word: u8) -> Result<bool, TestCaseError> {
    bytes[..d.head.len()].copy_from_slice(d.head);
    if matches!(d.head.first(), Some(1 | 35)) {
        bytes[4..8].copy_from_slice(&[len_word, 0, 0, 0]);
    }
    let accepted = (d.run)(&bytes);
    if let Ok(used) = accepted {
        prop_assert!(
            used <= bytes.len(),
            "{}: used {used} of {}",
            d.name,
            bytes.len()
        );
        for cut in 0..used {
            let r = (d.run)(&bytes[..cut]);
            prop_assert!(
                matches!(r, Err(Malformed::Short { .. })),
                "{}: cut to {cut} of {used} gave {r:?}",
                d.name
            );
        }
    }
    Ok(accepted.is_ok())
}

#[test]
fn every_decoder_is_listed_and_accepts_zeroed_bytes() {
    let ds = all();
    assert!(ds.len() >= 446, "{} decoders", ds.len());
    for d in ds {
        let b = alloc::vec![0u8; 512];
        let ok = check(d, b, 120).unwrap_or_else(|e| panic!("{e}"));
        assert!(ok, "{} refuses zeroed bytes", d.name);
    }
}

/// Mostly zero, so that counts stay small and decoders accept.
fn sparse() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(
        prop_oneof![6 => Just(0u8), 3 => 0u8..4, 1 => any::<u8>()],
        64..600,
    )
}

proptest! {
    #[test]
    fn a_decoder_given_its_bytes_cut_short_is_short(
        pick in any::<prop::sample::Index>(),
        bytes in sparse(),
        len_word in 0u8..8,
    ) {
        let ds = all();
        check(ds[pick.index(ds.len())], bytes, len_word)?;
    }
}
