//! Straight alpha to premultiplied, the one conversion every presenter
//! makes at its edge: the renderer's frame holds `0xAARRGGBB` straight, and
//! both surfaces a presenter hands it to read premultiplied pixels -- a
//! `wl_shm` buffer, "for all wl_shm formats ... pre-multiplied alpha is used
//! for pixel values" (`[[source: wayland]]`, `wl_shm.format`), and Core
//! Animation's `IOSurface`.
//!
//! **Each channel rounds to the nearest byte, `(C a + 127) / 255`.** The
//! protocol names the encoding and not the rounding. The rounding is what
//! the GPU's 8-bit premultiplied store holds, which the CPU compositor's
//! glass blend is built to give back exactly (`Blend::over_glass` in
//! `baud-render`), and one function on both systems gives the same pixels
//! on every OS.

use crate::{Chan, Pixel};
use core::simd::Simd;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// The words one vector step of [`premultiply_row`] converts.
pub const ROW_LANES: usize = 8;

/// **A premultiplied `0xAARRGGBB` word**: each colour channel already
/// scaled by the alpha, the encoding a presenter's surface reads, so it
/// is shown as it lies. No channel is above the alpha in a word baud
/// makes: [`Pixel::premultiply`], [`Premultiplied::from_parts`], which
/// refuses a channel above it, and [`Premultiplied::over`] of two such
/// words.
///
/// **Bytes too, through zerocopy, read as well as written.** `FromBytes`
/// is there because a lent buffer is read as it lies, and a word read from
/// bytes holds whatever the buffer holds, a channel above its alpha too:
/// the rule is held where baud stores a word, not where it reads one. A
/// buffer whose contents are unknown is painted whole before any of it is
/// read, and `over` keeps each channel in its own byte whatever its words
/// hold. Outside this crate, each `transmute!`, and each `*from_bytes(`
/// on a line naming this type, is held to its crate's line in `cargo
/// xtask audit` (`PIXEL_CASTS`), and a line is lowered as its casts are
/// dropped.
///
/// No constructor takes a bare word:
///
/// ```compile_fail,E0423
/// let _ = baud_domain::Premultiplied(5);
/// ```
#[repr(transparent)]
#[derive(
    Clone, Copy, PartialEq, Eq, Debug, Default, IntoBytes, FromBytes, KnownLayout, Immutable,
)]
pub struct Premultiplied(u32);

impl Premultiplied {
    /// Fully transparent: every channel zero, drawn as nothing.
    pub const CLEAR: Premultiplied = Premultiplied(0);

    /// **The word of `r`, `g` and `b` already scaled by `a`**, or `None`
    /// when a channel is above the alpha, which no premultiplied word
    /// holds.
    pub fn from_parts(r: Chan, g: Chan, b: Chan, a: Chan) -> Option<Premultiplied> {
        let (r, g, b, a) = (r.get(), g.get(), b.get(), a.get());
        match r.max(g).max(b) <= a {
            true => Some(Premultiplied(u32::from_be_bytes([a, r, g, b]))),
            false => None,
        }
    }

    /// The channels, in r, g, b, a order.
    pub fn parts(self) -> (Chan, Chan, Chan, Chan) {
        let [a, r, g, b] = self.0.to_be_bytes();
        (
            Chan::from_u8(r),
            Chan::from_u8(g),
            Chan::from_u8(b),
            Chan::from_u8(a),
        )
    }

    /// **`top` composited source-over this word**: each channel, the alpha
    /// included, `top.c + round(self.c × (255 − top.a) / 255)`, the
    /// premultiplied form of Porter and Duff's `A over B`, whose fractions
    /// are `1` and `1 − αA` (`[[source: porter-duff-1984]]` section 4's table), and
    /// of W3C Compositing 1's source-over, `co = cs + cb × (1 − αs)`
    /// (`[[source: w3c-compositing-1]]` 5.1, 9.1.4). It needs no divide
    /// by an alpha, and the product rounds to the nearest byte as
    /// [`premultiply_chan`] does.
    ///
    /// **No channel exceeds the alpha.** `top.c ≤ top.a` and `self.c ≤
    /// self.a`, and the rounded scaling is monotone in what it scales, so
    /// each colour channel's sum is at most the alpha's; and the alpha's is
    /// at most `top.a + (255 − top.a)`, which is 255.
    ///
    /// **Each channel stays in its own byte**: its sum is held at 255,
    /// which no word baud makes passes, so a word read as it lies, with a
    /// channel above its alpha, carries nothing into the next channel.
    #[inline]
    pub fn over(self, top: Premultiplied) -> Premultiplied {
        let keep = 0xFF - (top.0 >> 24);
        let ch = |shift: u32| {
            ((top.0 >> shift & 0xFF) + scale(self.0 >> shift & 0xFF, keep)).min(0xFF) << shift
        };
        Premultiplied(ch(24) | ch(16) | ch(8) | ch(0))
    }
}

impl Pixel {
    /// **This straight word premultiplied**: each colour channel scaled by
    /// the alpha as [`premultiply_chan`] scales it, the alpha kept. An
    /// opaque word is itself.
    #[inline]
    pub fn premultiply(self) -> Premultiplied {
        Premultiplied(premultiply(self.bits()))
    }
}

/// `c` scaled by the alpha `a`, rounded to the nearest byte. `c a` is never
/// a half away from a multiple of 255, so the nearest is unique.
#[inline]
pub fn premultiply_chan(c: Chan, a: Chan) -> Chan {
    let v = scale(u32::from(c.get()), u32::from(a.get()));
    Chan::from_u8(u8::try_from(v).unwrap_or(u8::MAX))
}

/// A straight `0xAARRGGBB` word premultiplied: each colour channel scaled
/// as [`premultiply_chan`] scales it, the alpha kept. An opaque word is
/// itself. Spelled in shifts on the word, not in bytes: per glass pixel
/// per frame it is the truncating form's instructions plus the rounding.
#[inline]
fn premultiply(word: u32) -> u32 {
    let a = word >> 24;
    if a == 0xFF {
        return word;
    }
    let ch = |shift: u32| scale((word >> shift) & 0xFF, a) << shift;
    (a << 24) | ch(16) | ch(8) | ch(0)
}

/// **`src` premultiplied into `dst`**, word for word [`Pixel::premultiply`]'s,
/// over the shorter of the two: the conversion a presenter makes of each
/// row it copies. [`ROW_LANES`] words a step, red with blue in one lane's
/// two halves and green alone, each product rounded as `(t + (t >> 8)) >>
/// 8` of `t = C a + 128`, which is the nearest byte for every `(C, a)`
/// (`a_row_is_each_word_premultiplied`); the rest one word at a time. In
/// sixteen-bit halves of 32-bit lanes it needs no feature past the
/// target's baseline.
///
/// A straight row only, never one already premultiplied:
///
/// ```compile_fail,E0308
/// let src = [baud_domain::Premultiplied::CLEAR; 8];
/// let mut dst = [baud_domain::Premultiplied::CLEAR; 8];
/// baud_domain::premultiply_row(&src, &mut dst);
/// ```
pub fn premultiply_row(src: &[Pixel], dst: &mut [Premultiplied]) {
    type V = Simd<u32, ROW_LANES>;
    let n = src.len().min(dst.len());
    let (src, dst) = (&src[..n], &mut dst[..n]);
    let (lo, half) = (V::splat(0x00FF_00FF), V::splat(0x0080_0080));
    let round = |t: V| ((t + ((t >> 8) & lo)) >> 8) & lo;
    let (dv, dt) = dst.as_chunks_mut::<ROW_LANES>();
    let (sv, st) = src.as_chunks::<ROW_LANES>();
    for (d, s) in dv.iter_mut().zip(sv) {
        let w = V::from_array(s.map(Pixel::bits));
        let a = w >> 24;
        let rb = round((w & lo) * a + half);
        let g = round(((w >> 8) & V::splat(0xFF)) * a + half);
        *d = (a << 24 | rb | g << 8).to_array().map(Premultiplied);
    }
    for (d, &p) in dt.iter_mut().zip(st) {
        *d = p.premultiply();
    }
}

/// `c a / 255` rounded, for `c` and `a` at most 255: at most 255 itself.
///
/// **The division is spelled as the multiply LLVM makes of it**, `n *
/// 0x8081 >> 23`, which is `n / 255` for every `n` below `2^16`
/// (`the_reciprocal_is_the_division`). Written `/ 255`, LLVM narrows the
/// numerator to sixteen bits and masks each channel before the multiply.
/// The truncating form it replaced had no such mask.
#[inline]
const fn scale(c: u32, a: u32) -> u32 {
    ((c * a + 127) * 0x8081) >> 23
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    /// **The reciprocal is the division** over every numerator `scale`
    /// can form, `255 * 255 + 127` at most, and on to `2^16`.
    #[test]
    fn the_reciprocal_is_the_division() {
        for n in 0..(1u32 << 16) {
            assert_eq!((n * 0x8081) >> 23, n / 255, "{n}");
        }
    }

    /// **Every `(C, a)` pair is the nearest byte**, in each of R, G and B
    /// with other values beside it, the alpha passed through: `255 r` is
    /// within 127 of `c a`, which no other byte is, and `premultiply_chan`
    /// gives the same byte.
    #[test]
    fn every_pair_rounds_to_the_nearest() {
        let mut wrong = 0u32;
        for a in 0..=255u32 {
            for c in 0..=255u32 {
                let byte = |v: u32| Chan::from_u8(u8::try_from(v).unwrap());
                let one = u32::from(premultiply_chan(byte(c), byte(a)).get());
                let ok = [16u32, 8, 0].iter().all(|&shift| {
                    let rest = 0x5a_c3_96 & !(0xff << shift);
                    let got = premultiply((a << 24) | rest | (c << shift));
                    let ch = (got >> shift) & 0xff;
                    got >> 24 == a && (255 * ch).abs_diff(c * a) <= 127 && ch == one
                });
                if !ok {
                    wrong += 1;
                }
            }
        }
        assert_eq!(wrong, 0, "(C, a) pairs off the nearest, of 65536");
    }

    /// **A row is each word premultiplied**: [`premultiply_row`] gives
    /// [`Pixel::premultiply`]'s word for every `(C, a)` pair in each of R,
    /// G and B, and for every length up to three vectors from every start,
    /// so the vector body and the tail both meet them; over the shorter
    /// slice when the two differ, the rest of `dst` untouched.
    #[test]
    fn a_row_is_each_word_premultiplied() {
        let mut words = Vec::new();
        for a in 0..=255u32 {
            for c in 0..=255u32 {
                for shift in [16u32, 8, 0] {
                    let rest = 0x5a_c3_96 & !(0xff << shift);
                    words.push(Pixel::from_bits((a << 24) | rest | (c << shift)));
                }
            }
        }
        let want: Vec<Premultiplied> = words.iter().map(|&w| w.premultiply()).collect();
        let mut got = vec![Premultiplied::CLEAR; words.len()];
        premultiply_row(&words, &mut got);
        let wrong = got.iter().zip(&want).filter(|(g, w)| g != w).count();
        assert_eq!(wrong, 0, "words off premultiply, of {}", words.len());
        let seven = Premultiplied(7);
        for start in 0..ROW_LANES {
            for len in 0..=3 * ROW_LANES {
                let at = start * 977;
                let mut dst = vec![Premultiplied::CLEAR; len];
                premultiply_row(&words[at..at + len], &mut dst);
                assert_eq!(dst, want[at..at + len], "from {start}, {len} words");
                let mut long = vec![seven; len + ROW_LANES + 1];
                premultiply_row(&words[at..at + len], &mut long);
                assert_eq!(long[..len], want[at..at + len], "dst longer, {len}");
                assert!(long[len..].iter().all(|&w| w == seven), "past src, {len}");
            }
        }
    }

    /// The premultiplied word of channels at most `a`.
    fn word(r: u32, g: u32, b: u32, a: u32) -> Premultiplied {
        let c = |v: u32| Chan::from_u8(u8::try_from(v).unwrap());
        Premultiplied::from_parts(c(r), c(g), c(b), c(a)).unwrap()
    }

    /// **`over` is source-over rounded to the nearest byte**: for every
    /// alpha of `top`, a sweep of its channels and a sweep of the word
    /// under it, each channel of the result, the alpha included, is `t +
    /// round(d × (255 − top.a) / 255)` of `top`'s channel `t` and the one
    /// under it `d`: at least `t`, and `255 × (result − t)` within 127 of
    /// `d × (255 − top.a)`, which no other byte is.
    #[test]
    fn over_is_source_over_rounded_to_the_nearest() {
        let near = |out: u8, t: u32, d: u32, keep: u32| {
            let out = u32::from(out);
            out >= t && (255 * (out - t)).abs_diff(d * keep) <= 127
        };
        let (mut wrong, mut cases) = (0u32, 0u32);
        for ta in 0..=255u32 {
            let keep = 255 - ta;
            for tc in [0, ta / 3, ta / 2, ta] {
                for da in [0u32, 1, 17, 128, 200, 254, 255] {
                    for dc in [0, da / 3, da / 2, da] {
                        let (top, under) = (word(tc, ta / 2, ta, ta), word(dc, da, da / 2, da));
                        let (r, g, b, a) = under.over(top).parts();
                        let ok = near(r.get(), tc, dc, keep)
                            && near(g.get(), ta / 2, da, keep)
                            && near(b.get(), ta, da / 2, keep)
                            && near(a.get(), ta, da, keep);
                        wrong += u32::from(!ok);
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(wrong, 0, "words off source-over, of {cases}");
    }

    /// **No channel is above the alpha after `over`**: for every pair of
    /// alphas, each word's channels at its alpha and below it, the result
    /// is a word `from_parts` makes of its own `parts`.
    #[test]
    fn over_holds_no_channel_above_its_alpha() {
        let mut wrong = 0u32;
        for ta in 0..=255u32 {
            for da in 0..=255u32 {
                let out = word(da, da, da / 3, da).over(word(ta, ta / 2, 0, ta));
                let (r, g, b, a) = out.parts();
                wrong += u32::from(Premultiplied::from_parts(r, g, b, a) != Some(out));
            }
        }
        assert_eq!(
            wrong, 0,
            "pairs of alphas with a channel above it, of 65536"
        );
    }

    /// **A word read as it lies keeps each channel in its byte under
    /// `over`**: a lent buffer's word can hold a channel above its alpha,
    /// and `over` with one on top carries no channel into the next. Opaque
    /// white under a word of alpha 0 and channels 255 stays opaque white,
    /// each channel's sum held at 255.
    #[test]
    fn over_keeps_each_channel_in_its_byte_for_a_word_read_as_it_lies() {
        let lies = Premultiplied::read_from_bytes(0x00FF_FFFF_u32.as_bytes()).unwrap();
        let c = Chan::from_u8;
        let white = word(255, 255, 255, 255);
        assert_eq!(white.over(lies).parts(), (c(255), c(255), c(255), c(255)));
    }

    /// **`from_parts` refuses a channel above the alpha**, each of r, g and
    /// b one above it; channels at the alpha make a word, which `parts`
    /// gives back in r, g, b, a order.
    #[test]
    fn from_parts_refuses_a_channel_above_its_alpha() {
        let c = Chan::from_u8;
        let above = [(0x81, 0x10, 0x20), (0x10, 0x81, 0x20), (0x10, 0x20, 0x81)];
        for (i, (r, g, b)) in above.into_iter().enumerate() {
            let made = Premultiplied::from_parts(c(r), c(g), c(b), c(0x80));
            assert_eq!(made, None, "channel {i} above the alpha");
        }
        let at = Premultiplied::from_parts(c(0x80), c(0x40), c(0x7F), c(0x80));
        assert_eq!(
            at.map(Premultiplied::parts),
            Some((c(0x80), c(0x40), c(0x7F), c(0x80)))
        );
        assert_eq!(Premultiplied::CLEAR.parts(), (c(0), c(0), c(0), c(0)));
    }

    /// **A pixel premultiplies to the raw word**, for every `(C, a)` pair
    /// in each of R, G and B with other values beside it: the alpha kept,
    /// the channel the nearest byte to `C a / 255`, and the word
    /// [`premultiply`]'s.
    #[test]
    fn a_pixel_premultiplies_to_the_raw_word() {
        let mut wrong = 0u32;
        for a in 0..=255u32 {
            for c in 0..=255u32 {
                for shift in [16u32, 8, 0] {
                    let rest = 0x5a_c3_96 & !(0xff << shift);
                    let w = (a << 24) | rest | (c << shift);
                    let got = Pixel::from_bits(w).premultiply().0;
                    let ch = (got >> shift) & 0xff;
                    let ok = got == premultiply(w)
                        && got >> 24 == a
                        && (255 * ch).abs_diff(c * a) <= 127;
                    wrong += u32::from(!ok);
                }
            }
        }
        assert_eq!(wrong, 0, "words off the raw word, of {}", 3 * 65536);
    }
}
