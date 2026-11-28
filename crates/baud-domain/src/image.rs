//! Image storage for Sixel and Kitty graphics: a caller-provided ARGB arena, a
//! bounded image-slot table and a bounded placement table, all
//! **refuse-and-count**. Pure, `no_std`, allocation-free -- the caller owns the
//! pixels, the slots and the placements exactly as it owns the grid and the
//! arena.
//!
//! An image is decoded **once, into the arena in place** (a Sixel into the
//! gap it claims as its body arrives, [`SixelStream`], or a [`SixelCanvas`]
//! over the slice [`ImageStore::store`] returns), which is the
//! zero-extra-copy path the register describes: the pixels land where a
//! renderer will read them rather than in a scratch that is then copied. A
//! Sixel is moved once, at its terminator, when a gap lower than its claim
//! holds it, so the store lays images out as `store` would. What a renderer
//! reads is [`Pixel`]s, straight ARGB, and never palette indices, decided in
//! the register on the shader-sampling ground -- a palette index in the cell
//! shader is a second dependent texture fetch. **A picture's animation
//! keeps its frames past the one shown as palette indices** where a
//! frame's changed pixels have 255 colours or fewer ([`frames`]), and the
//! ground still holds: they are composed on the CPU into the ARGB canvas
//! [`ImageStore::image`] returns, once at the tick before a draw, and no
//! index reaches a texture or a shader. README's logo film, 320 frames of
//! 840 by 580, takes 22.9 MiB so. As ARGB words, the boxes round the
//! pixels that differ from the frame before take about 81 MiB of the 95
//! the app gives images, and the GIF's own frame rectangles 94.3 MiB; the
//! frames whole take 594.7 MiB. The table is the changed pixels' colours,
//! at most 251 in a logo frame, and not the rectangle's, which reach 627.
//!
//! **Alpha is stored straight**, the colour not multiplied by its opacity:
//! "The colour values in a pixel are not premultiplied by the alpha value
//! assigned to the pixel" (`[[source: w3c-png-2003]]` 6.2), and kitty's
//! `f=32` is "32-bit RGBA" stored "directly as ... 4 bytes per pixel"
//! (`[[source: kitty-graphics]]`, "RGB and RGBA data"), which says nothing
//! of premultiplying. A renderer premultiplies once, where it blends. Each
//! image is marked at decode as [`ImageAlpha::OpaqueOrClear`] -- every pixel
//! drawn whole or not at all, a Sixel's case -- or [`ImageAlpha::Partial`],
//! because only the first can be blitted again over its own last blit and
//! leave the pixel as it was.
//!
//! Three bounded structures, the [`ClusterStore`] pattern a fourth time --
//! **refuse rather than evict, and count the refusal**, because an evicted image
//! is a wrong picture on screen:
//!
//! * the pixel arena, a bump-or-reuse allocator over caller memory;
//! * the image-slot table, mapping a live [`ImageId`] to its span;
//! * the placement table, `{ image, line, column, z }`, screen-space with its
//!   own storage rather than a per-cell reference -- because `CellFlags` is full
//!   at sixteen bits with zero spare, and Kitty's own model is placements with a
//!   `z` index, which avoids the cell-bits problem by construction.
//!
//! An image is freed when its last placement is gone (or by an explicit
//! [`ImageStore::free`], the Kitty delete), which returns its span to the arena.
//! Reclaim is **inherent, not bookkept**: free space is the gaps between live
//! spans, recomputed per allocation (`ImageStore::lowest_gap`), so a free is a
//! slot cleared and nothing else -- baud's "compute the gaps rather than keep a
//! free list" instinct, and correct for every free order rather than only a
//! stack.

use crate::pos::LineIdx;
use crate::quantity::{Col, Cols, Count, EventCount, Rows};

mod frames;
use crate::style::Chan;
pub use frames::{
    AnimState, Animated, FrameBlend, FrameCompose, FrameControl, FrameDeleted, FrameDepth,
    FrameLoad, FrameNo, FrameRefusal, FrameWait, ImageMotion, RowMap,
};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout};

/// **One image pixel, straight ARGB**: `0xAARRGGBB`, the colour not
/// multiplied by its alpha (`[[source: w3c-png-2003]]` 6.2). Zero is
/// [`Pixel::CLEAR`], which a Sixel leaves where its data sets no bit, so a
/// zeroed arena is a clear one. The word is the one a renderer's `Argb`
/// and a `BGRA8Unorm` texture read, so an image goes to either unconverted.
///
/// **Bytes too, through zerocopy**, so a decoder whose output is a byte
/// stream -- inflate, whose output buffer is also its window, and PNG's
/// RGBA8 rows -- writes the reserved span in place, and
/// [`Pixel::from_memory_rgba`] turns each four bytes into the word where they lie.
#[repr(transparent)]
#[derive(
    Clone, Copy, PartialEq, Eq, Debug, Default, FromBytes, IntoBytes, KnownLayout, Immutable,
)]
pub struct Pixel(u32);

impl Pixel {
    /// Fully transparent: drawn as nothing.
    pub const CLEAR: Pixel = Pixel(0);

    /// **A position a Sixel's `P2` of 0 or 2 sets to the background
    /// colour**, "Pixel positions specified as 0 are set to the current
    /// background color" (`[[source: vt3xx-sixel]]`): stored as this word
    /// and drawn in the colour a renderer resolves at each frame, the
    /// default background, only in an image whose [`ImageGround`] is
    /// [`ImageGround::Filled`]. Black at an alpha of one, so a reader that
    /// does not resolve it draws next to nothing; and not clear, so an
    /// erase counts it among the pixels it clears.
    pub const FILL: Pixel = Pixel(0x0100_0000);

    /// **A pixel a shared Sixel drew with a register that has no colour
    /// yet**: one no Sixel defined, painting the default Sixel colour while
    /// the terminal has not said its foreground ([`crate::SixelBegin::ink`]
    /// clear). Stored only in a picture that keeps its register numbers
    /// ([`ImageStore::registers`]), so a later definition of its register
    /// recolours it as it recolours a pixel drawn in a foreground said
    /// ([`crate::SixelStream::recolour`]) -- a clear word could not be told
    /// from a position the data left at zero. **Drawn as a clear pixel
    /// is**: its alpha is zero, which every path draws as nothing, and in an
    /// image with a fill ([`ImageGround::Filled`]) as the fill, which a
    /// clear pixel there became. Not clear, so it counts as lit and an erase
    /// clears it.
    pub const UNSAID: Pixel = Pixel(0x0000_0001);

    /// **`n` pixels, every one [`Pixel::CLEAR`], from zeroed memory**: what
    /// `vec![Pixel::CLEAR; n]` holds, without writing it. `vec!` takes the
    /// allocator's zeroed path only for the primitive types it knows to be
    /// zero, and wrote all `n` words of a newtype, so an arena committed
    /// every page at construction whether or not an image came; zeroed
    /// pages stay uncommitted until an image writes them. Allocation failure
    /// is `vec!`'s: the allocator's error handler, or a capacity overflow.
    #[cfg(feature = "alloc")]
    pub fn zeroed_vec(n: usize) -> alloc::vec::Vec<Pixel> {
        match Pixel::new_vec_zeroed(n) {
            Ok(v) => v,
            Err(_) => match core::alloc::Layout::array::<Pixel>(n) {
                Ok(layout) => alloc::alloc::handle_alloc_error(layout),
                Err(_) => panic!("capacity overflow"),
            },
        }
    }

    /// A fully opaque pixel of three bytes, for a table built at compile
    /// time, where [`Pixel::opaque`]'s channels cannot be made.
    pub(crate) const fn opaque_bytes(r: u8, g: u8, b: u8) -> Pixel {
        Pixel(0xFF00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }

    /// A fully opaque pixel of `r`, `g`, `b`.
    pub fn opaque(r: Chan, g: Chan, b: Chan) -> Pixel {
        Pixel::straight(Chan::from_u8(0xFF), r, g, b)
    }

    /// A pixel of `r`, `g`, `b` at opacity `a`, the colour not premultiplied.
    pub fn straight(a: Chan, r: Chan, g: Chan, b: Chan) -> Pixel {
        Pixel(
            u32::from(a.get()) << 24
                | u32::from(r.get()) << 16
                | u32::from(g.get()) << 8
                | u32::from(b.get()),
        )
    }

    /// The opacity: 0 clear, 255 opaque.
    pub fn alpha(self) -> Chan {
        Chan::from_u8((self.0 >> 24) as u8)
    }

    /// The straight colour.
    pub fn rgb(self) -> (Chan, Chan, Chan) {
        (
            Chan::from_u8((self.0 >> 16) as u8),
            Chan::from_u8((self.0 >> 8) as u8),
            Chan::from_u8(self.0 as u8),
        )
    }

    /// The word, `0xAARRGGBB`.
    pub fn bits(self) -> u32 {
        self.0
    }

    /// The pixel whose word is `bits`: a decoder's own word in a span
    /// nothing draws yet, such as a Sixel's register numbers before its
    /// terminator ([`crate::SixelStream`]).
    pub(crate) const fn from_bits(bits: u32) -> Pixel {
        Pixel(bits)
    }

    /// The words of `px` as the bytes they lie in, for a decoder that
    /// writes its own bytes in place before the pixels are made.
    pub fn bytes_mut(px: &mut [Pixel]) -> &mut [u8] {
        px.as_mut_bytes()
    }

    /// **Half way to `other`**, channel by channel in encoded sRGB,
    /// rounded half up, this pixel's opacity kept: what a renderer draws
    /// faint text as over its page, `SGR 2`'s mix, which
    /// `baud-render`'s `Argb::faint_on` spells the same way.
    pub fn faint_on(self, other: Pixel) -> Pixel {
        let half = |shift: u32| {
            let (x, y) = ((self.0 >> shift) & 0xFF, (other.0 >> shift) & 0xFF);
            (x + y).div_ceil(2) << shift
        };
        Pixel((self.0 & 0xFF00_0000) | half(16) | half(8) | half(0))
    }

    /// The pixel whose four bytes in memory are `r, g, b, a` in that order,
    /// as PNG's RGBA8 and kitty's `f=32` lay them out: the word a byte
    /// decoder left in place, read back as the straight ARGB it means.
    /// `to_ne_bytes` reads the bytes in memory order on either endianness.
    pub fn from_memory_rgba(self) -> Pixel {
        let [r, g, b, a] = self.0.to_ne_bytes();
        Pixel(u32::from_be_bytes([a, r, g, b]))
    }
}

/// **The words of an image still being decoded**, lent by
/// [`ImageStore::decoding_mut`]: not yet pixels. A decoder writes them as
/// bytes ([`DecodingWords::bytes_mut`]); only baud-domain's own decoders,
/// writing finished pixels, have them as [`Pixel`]s. A reader sees an
/// image's words as pixels through [`ImageStore::image`], once it is
/// complete.
///
/// Outside the crate the words are not pixels, and they cannot be indexed:
///
/// ```compile_fail,E0624
/// fn f(mut w: baud_domain::DecodingWords<'_>) -> &mut [baud_domain::Pixel] { w.pixels_mut() }
/// ```
///
/// ```compile_fail,E0608
/// fn f(w: &baud_domain::DecodingWords<'_>) -> baud_domain::Pixel { w[0] }
/// ```
///
/// The legal path:
///
/// ```
/// fn f(mut w: baud_domain::DecodingWords<'_>) -> usize { w.bytes_mut().len() + w.len() }
/// ```
pub struct DecodingWords<'a>(&'a mut [Pixel]);

#[allow(
    clippy::len_without_is_empty,
    reason = "the count is all a decoder asks of the words"
)]
impl<'a> DecodingWords<'a> {
    /// `px`, lent as a decoding image's words.
    pub(crate) fn lend(px: &'a mut [Pixel]) -> DecodingWords<'a> {
        DecodingWords(px)
    }

    /// How many words: the image's pixels.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The words as the bytes they lie in, for a decoder writing packed
    /// samples in place.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.0.as_mut_bytes()
    }

    /// The words as pixels: for a writer of finished pixels, and for the
    /// widening of packed samples into pixels.
    pub(crate) fn pixels_mut(&mut self) -> &mut [Pixel] {
        &mut *self.0
    }
}

/// **How an image's pixels blend**, marked once at decode: what decides
/// whether a renderer that keeps its last frame may blit the image again
/// over its own last blit.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ImageAlpha {
    /// Every pixel opaque or clear: drawn over anything, each pixel is
    /// itself or leaves what is under it, so a second blit over the first
    /// changes nothing. A Sixel is always this.
    OpaqueOrClear,
    /// Some pixel partly transparent: it is blended with what is under it,
    /// so a second blit over the first blends it twice. A renderer that
    /// keeps its last frame never blits it over its own last blit
    /// (`baud-render` blits every image only into the rows a frame
    /// repaints).
    Partial,
}

impl ImageAlpha {
    /// The mark of `self`'s pixels and `p` together: partial once any is.
    pub fn with(self, p: Pixel) -> ImageAlpha {
        match (self, p.alpha().get()) {
            (ImageAlpha::OpaqueOrClear, 0 | 0xFF) => ImageAlpha::OpaqueOrClear,
            _ => ImageAlpha::Partial,
        }
    }

    /// What `pixels` hold: [`ImageAlpha::Partial`] when any alpha lies
    /// strictly between clear and opaque. For a decoder that does not know
    /// from its format.
    pub fn of(pixels: &[Pixel]) -> ImageAlpha {
        match pixels.iter().any(|p| !matches!(p.alpha().get(), 0 | 0xFF)) {
            true => ImageAlpha::Partial,
            false => ImageAlpha::OpaqueOrClear,
        }
    }
}

/// **Whether an image's [`Pixel::FILL`] words are its background**: a Sixel
/// whose `P2` of 0 or 2 asked for its zero positions to be set to the
/// background colour is [`ImageGround::Filled`], every other image
/// [`ImageGround::Clear`], whatever its words, so a kitty image's own
/// pixels are never read as a fill. `Filled` carries how far the Sixel's
/// data reached, which the fill may pass: text written over the data frees
/// the image, and text written over the fill alone clears it in its cells.
/// Under [`ImageGround::Filled`] a [`Pixel::UNSAID`] word draws as the fill
/// too, as it was the fill before a definition could reach it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageGround {
    Clear,
    Filled { data_w: ImagePx, data_h: ImagePx },
}

/// A pixel dimension of a stored image, width or height. `u16` covers any image
/// a terminal draws -- 65535 pixels a side is far past a screen -- and the area
/// is a `usize` so the arena index cannot overflow the type it is stored at.
///
/// A pixel dimension carries no arithmetic operators: the extent of n cells
/// comes through span, which saturates at u16::MAX, so no extent wraps to a
/// small area that does not exist.
///
/// ```compile_fail,E0369
/// let _ = baud_domain::ImagePx::of(72) * 2048usize;
/// ```
///
/// The legal path:
///
/// ```
/// let _: baud_domain::ImagePx = baud_domain::ImagePx::of(72).span(2048);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, FromZeros)]
pub struct ImagePx(u16);

impl ImagePx {
    /// The empty dimension; an image slot at width [`ImagePx::ZERO`] is free.
    pub const ZERO: ImagePx = ImagePx(0);

    /// A dimension of `n` pixels.
    pub fn of(n: u16) -> ImagePx {
        ImagePx(n)
    }

    /// The raw pixel count.
    pub fn raw(self) -> u16 {
        self.0
    }

    /// As an index or a length.
    pub fn index(self) -> usize {
        usize::from(self.0)
    }

    fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// The extent of `cells` cells of this size, **saturating** at the
    /// widest dimension a report or a `winsize` can carry.
    ///
    /// Saturating rather than wrapping: 2048 columns of a 72-pixel cell is
    /// 147,456 pixels, which a `u16` cannot hold, and a wrapped answer names
    /// a small text area that does not exist where a saturated one says only
    /// "at least this big".
    pub fn span(self, cells: usize) -> ImagePx {
        ImagePx(u16::try_from(self.index().saturating_mul(cells)).unwrap_or(u16::MAX))
    }
}

/// A signed draw-order index, the Kitty `z` (`[[source: kitty-graphics]]`).
/// Negative draws below text; ties are broken by image id elsewhere. It is
/// stored on a placement and read by the renderer, never on the ingest path.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, FromZeros)]
pub struct ZIndex(i32);

impl ZIndex {
    /// Above text, the default for a placement that names no `z`.
    pub const ZERO: ZIndex = ZIndex(0);

    /// A draw order of `n`.
    pub fn of(n: i32) -> ZIndex {
        ZIndex(n)
    }

    /// The raw index, for the renderer's ordering.
    pub fn raw(self) -> i32 {
        self.0
    }
}

/// A handle to a stored image. `NONE` is zero, so a zeroed slot names no image;
/// a live handle is [`ImageId::from_index`] of the slot it occupies, the
/// `ClusterId`/`LinkId` shape.
///
/// A live image handle is the slot the store gave it: the field, from_index and
/// index are private, so outside baud-domain an ImageId is NONE or one an
/// ImageStore returned, never a made-up slot number.
///
/// ```compile_fail,E0423
/// let _ = baud_domain::ImageId(1);
/// ```
///
/// The legal path:
///
/// ```
/// let _: bool = baud_domain::ImageId::NONE.is_none();
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, FromZeros)]
pub struct ImageId(u32);

impl ImageId {
    /// Names no image.
    pub const NONE: ImageId = ImageId(0);

    /// The store's query probe ([`ImageStore::reserve_probe`]): past every
    /// slot, so no slot lookup finds it.
    const PROBE: ImageId = ImageId(u32::MAX);

    fn from_index(i: usize) -> ImageId {
        ImageId((i as u32).wrapping_add(1))
    }

    fn index(self) -> Option<usize> {
        usize::try_from(self.0).ok()?.checked_sub(1)
    }

    /// Whether this handle names no image.
    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// A monotonic epoch bumped whenever the set of stored images or any
/// image's pixels change -- a `store`, an edit, a `free`, an `unplace` that
/// drops an image, or a `reset` -- each through `ImageStore::moved`.
///
/// A GPU texture cache keyed on `(generation, id)` drops stale textures:
/// an image slot reused after a `reset` (RIS) lands under a new epoch, so
/// the cache cannot return the old texture for a reused id. The corpus
/// stores an image a handful of times a session, so the coarse key
/// re-uploads nothing that is hot. **Which images a move drew is kept per
/// slot as well** (`ImageSlot::drawn`, read through
/// [`ImageStore::since`]), so a renderer that has to know whether one
/// image's pixels moved since an epoch -- the CPU path's kept frame, which
/// places nothing -- asks of that image and not of the store's every
/// change.
///
/// An image epoch is minted only by the store: the field is private and bumped
/// is private, so outside baud-domain an epoch is ZERO or what
/// ImageStore::generation returns, and a texture cache cannot key on an epoch
/// the store never reached.
///
/// ```compile_fail,E0423
/// let _ = baud_domain::ImageGen(1);
/// ```
///
/// The legal path:
///
/// ```
/// let _: u32 = baud_domain::ImageGen::ZERO.raw();
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ImageGen(u32);

impl ImageGen {
    /// The epoch of a store that has held nothing.
    pub const ZERO: ImageGen = ImageGen(0);

    /// The raw counter, for a cache key.
    pub fn raw(self) -> u32 {
        self.0
    }

    fn bumped(self) -> ImageGen {
        ImageGen(self.0.wrapping_add(1))
    }

    /// **Whether this epoch is `then` or later**, both taken at or before
    /// `now`: counted back from `now`, so the 32-bit epoch wrapping between
    /// them reads right as long as fewer than 2^32 moves lie between the
    /// older and `now`.
    fn at_or_after(self, then: ImageGen, now: ImageGen) -> bool {
        now.0.wrapping_sub(self.0) <= now.0.wrapping_sub(then.0)
    }
}

/// **How many placements a store has made**: moves on every
/// [`ImageStore::place`], and so on every kitty graphics and ReGIS placement, which
/// place through it, where [`ImageGen`] moves on a change to the pixels. A
/// reader holding a copy of the placements copies them again when it reads
/// a count other than the one it holds. Compared for equality only.
///
/// Named break: an `Add` impl added -- two counts sum to one no store
/// made, and this witness compiles:
///
/// ```compile_fail,E0369
/// let a = baud_domain::ImagePlaced::ZERO;
/// let _ = a + a;
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ImagePlaced(u32);

impl ImagePlaced {
    /// A store that has placed nothing.
    pub const ZERO: ImagePlaced = ImagePlaced(0);

    /// The count after this one: a placement made.
    #[must_use]
    pub const fn next(self) -> ImagePlaced {
        ImagePlaced(self.0.wrapping_add(1))
    }
}

/// **Whether an image still shows the pixels it showed at an epoch**
/// ([`ImageStore::since`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageSince {
    /// The image is not held: freed, still decoding, or its slot holding
    /// another image now.
    Gone,
    /// Held, and its pixels were written at or after that epoch.
    Redrawn,
    /// Held, and no pixel of it written since.
    Same,
}

/// **Which images' pixels an epoch move wrote** ([`ImageStore::moved`]):
/// every move names one, so no change to an image's pixels moves the epoch
/// without its slot being stamped (`ImageSlot::drawn`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Drew {
    /// The image in this slot: stamped by the move.
    Slot(usize),
    /// Each slot whose pixels the caller wrote, stamped by the caller
    /// ([`ImageStore::drew`]) before the move.
    Stamped,
    /// None: images freed (their slots emptied) or placements dropped.
    Freed,
}

/// **Which image stored in a store's life**: every image stored takes the
/// next, so of two the one stored later has the higher. Its own counter,
/// and not the [`ImageGen`] epoch that a free, an unplace or a reset bumps
/// too: an epoch in 32 bits that mpv bumps two or three times a frame wraps
/// in months at 60 frames a second, and after it a new image would order
/// under old ones. 64 bits, bumped once a store, do not wrap.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct ImageAge(u64);

impl ImageAge {
    /// No image stored.
    pub const ZERO: ImageAge = ImageAge(0);

    fn next(self) -> ImageAge {
        ImageAge(self.0 + 1)
    }
}

/// A handle to a placement. `NONE` is zero, the [`ImageId`] shape.
///
/// **It is also an entry of the placement index**, which finds a kitty
/// placement by its image and placement id: an open-addressed table of
/// handles, `NONE` an empty entry, lent to [`ImageStore::new`] beside the
/// placement table at [`PlacementId::index_len`] entries.
#[derive(Clone, Copy, PartialEq, Eq, Debug, FromZeros)]
#[repr(transparent)]
pub struct PlacementId(u32);

impl PlacementId {
    /// Names no placement.
    pub const NONE: PlacementId = PlacementId(0);

    /// **The index length for a table of `slots` placements**: a power of
    /// two at least twice as many, so the index is never more than half
    /// full and a lookup ends at an empty entry in a step or two. A table
    /// sized to a 400x150 screen, 60,000 slots, has 131,072 entries, 512
    /// KiB of address space beside the table's 9.1 MB.
    pub fn index_len(slots: usize) -> usize {
        slots.saturating_mul(2).max(2).next_power_of_two()
    }

    /// **An empty index for a table of `slots` placements**, from zeroed
    /// memory as [`PlacementSlot::zeroed_vec`]'s table is, so a page is
    /// committed only when an entry first lands on it.
    #[cfg(feature = "alloc")]
    pub fn zeroed_index(slots: usize) -> alloc::vec::Vec<PlacementId> {
        let n = PlacementId::index_len(slots);
        match PlacementId::new_vec_zeroed(n) {
            Ok(v) => v,
            Err(_) => match core::alloc::Layout::array::<PlacementId>(n) {
                Ok(layout) => alloc::alloc::handle_alloc_error(layout),
                Err(_) => panic!("capacity overflow"),
            },
        }
    }

    fn from_index(i: usize) -> PlacementId {
        PlacementId((i as u32).wrapping_add(1))
    }

    /// Whether this handle names no placement.
    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// A kitty image id, the `i` key (`[[source: kitty-graphics]]`, "Control
/// data reference"): "an arbitrary positive integer up to 4294967295", zero
/// meaning none was given. The client's name for an image, not the store's
/// [`ImageId`], which is a slot.
///
/// The client's name for an image is its own type, apart from the store's slot
/// handle ImageId: a kitty id reaches a slot only through
/// ImageStore::kitty_image, never by passing one for the other.
///
/// ```compile_fail,E0308
/// let _: baud_domain::ImageId = baud_domain::KittyId::of(1);
/// ```
///
/// The legal path:
///
/// ```
/// let _: baud_domain::KittyId = baud_domain::KittyId::of(1);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct KittyId(u32);

impl KittyId {
    /// No id: an image sent without `i` or `I`.
    pub const NONE: KittyId = KittyId(0);

    /// The id `n`.
    pub fn of(n: u32) -> KittyId {
        KittyId(n)
    }

    /// The raw id, for a reply.
    pub fn raw(self) -> u32 {
        self.0
    }

    /// Whether this names no image.
    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// A kitty image number, the `I` key: not unique, and a command naming one
/// acts on "the newest image with that number" (`[[source: kitty-graphics]]`,
/// "Requesting image ids from the terminal").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct KittyNumber(u32);

impl KittyNumber {
    /// No number.
    pub const NONE: KittyNumber = KittyNumber(0);

    /// The number `n`.
    pub fn of(n: u32) -> KittyNumber {
        KittyNumber(n)
    }

    /// The raw number, for a reply.
    pub fn raw(self) -> u32 {
        self.0
    }

    /// Whether no number was given.
    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// A kitty placement id, the `p` key: with the image id, it names one
/// placement, and a second put with the same pair replaces the first.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, FromZeros)]
pub struct KittyPlacement(u32);

impl KittyPlacement {
    /// No placement id.
    pub const NONE: KittyPlacement = KittyPlacement(0);

    /// The placement id `n`.
    pub fn of(n: u32) -> KittyPlacement {
        KittyPlacement(n)
    }

    /// The raw id, for a reply.
    pub fn raw(self) -> u32 {
        self.0
    }

    /// Whether no placement id was given.
    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// **Which placement made in a store's life**: every placement, on screen
/// or virtual, takes the next when it is made, so a parent named by its
/// slot is not mistaken for another placement made in the slot after it
/// went, and of two placements of one image the older is the lower. Zero
/// names none.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, FromZeros)]
pub struct PlaceSerial(u32);

impl PlaceSerial {
    /// No placement.
    pub const NONE: PlaceSerial = PlaceSerial(0);

    /// Whether this names no placement.
    pub fn is_none(self) -> bool {
        self.0 == 0
    }

    /// The next serial, skipping [`PlaceSerial::NONE`] when it wraps.
    fn next(self) -> PlaceSerial {
        PlaceSerial(self.0.wrapping_add(1).max(1))
    }
}

/// **What a relative placement is placed against** (`P`, `Q`, `H` and `V`,
/// `[[source: kitty-graphics]]`, "Relative placements"): its parent, a
/// placement on screen by its slot and serial or a virtual one by its
/// serial, and the cells it sits right of and below the parent's top-left
/// cell, "Negative values move left and up". [`KittyParent::NONE`] for a
/// placement placed at the cursor.
#[derive(Clone, Copy, PartialEq, Eq, Debug, FromZeros)]
pub struct KittyParent {
    /// The parent placement's slot, or none: no parent, or a virtual one.
    pub slot: PlacementId,
    /// The parent's serial: the slot's when it was named, or the virtual
    /// placement's.
    pub serial: PlaceSerial,
    /// Whether the parent is a virtual placement, kept in the kitty
    /// stream's own table rather than the store's.
    pub on: ParentOn,
    /// `H`, the cells right of the parent's top-left cell.
    pub h: i32,
    /// `V`, the cells below it.
    pub v: i32,
}

/// Where a relative placement's parent is kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug, FromZeros)]
#[repr(u8)]
pub enum ParentOn {
    /// No parent.
    Nothing,
    /// A placement on screen, in the store's table.
    Screen,
    /// A virtual placement, in the kitty stream's table: its position is
    /// "derived from all the actual Unicode placeholder images that refer
    /// to it", known only where the placeholders are drawn.
    Virtual,
}

impl KittyParent {
    /// No parent.
    pub const NONE: KittyParent = KittyParent {
        slot: PlacementId::NONE,
        serial: PlaceSerial::NONE,
        on: ParentOn::Nothing,
        h: 0,
        v: 0,
    };

    /// Whether this places against a parent.
    pub fn is_relative(&self) -> bool {
        self.on != ParentOn::Nothing
    }
}

/// **Where a relative placement's chain of parents ends**
/// ([`ImageStore::kitty_root`]): at a placement on screen, which it is
/// placed against by the summed offsets; at a virtual placement, which
/// only the drawing can place; or broken, an ancestor gone or the chain
/// past [`KITTY_PARENT_DEPTH`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KittyRoot {
    /// A placement on screen at slot `slot`, `h` columns and `v` rows from
    /// its top-left cell.
    Screen { slot: usize, h: i64, v: i64 },
    /// The virtual placement with this serial.
    Virtual { serial: PlaceSerial, h: i64, v: i64 },
    /// An ancestor gone, or more of them than the depth allows.
    Broken,
}

/// **How many parents a relative placement may have above it**: kitty's
/// `PARENT_DEPTH_LIMIT` (`[[source: kitty-graphics-c]]`
/// `has_good_ancestry`), where the text sets only a floor: "implementation
/// must allow a chain of length at least 8. If the implementation max
/// depth is exceeded, the terminal must respond with the ETOODEEP error
/// code".
pub const KITTY_PARENT_DEPTH: usize = 8;

/// Why a relative placement's chain is refused
/// ([`ImageStore::kitty_link_check`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkRefusal {
    /// The parent is the placement being replaced, or below it: "Terminals
    /// are required to reject the creation of a relative placement that
    /// would create a cycle".
    Cycle,
    /// More parents above it than [`KITTY_PARENT_DEPTH`].
    TooDeep,
}

/// **Which plane the page being drawn shows**: its own, the first
/// surface's, or another, the second's under ReGIS `S(P1)`, and whether a
/// clear took its count to 0 while it did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PageShows {
    Own,
    Other,
    OtherCleared,
}

/// **Which protocol stored an image**, because they free it differently.
/// A Sixel or an embedder's image is freed with its last placement, and text
/// written over it erases it. A kitty image outlives its placements -- `a=t`
/// stores one with none, and a lowercase delete removes placements "without
/// necessarily freeing up the stored image data" (`[[source: kitty-graphics]]`,
/// "Deleting images") -- and "The other commands to erase text must have no
/// effect on graphics" ("Interaction with other terminal actions").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageOwner {
    /// A Sixel, or [`ImageStore::store`]'s caller.
    Local,
    /// A kitty transmission, with the screen it was sent on and the
    /// client's id and number. **Each screen names its own images**: an id
    /// or a number names an image sent on the screen live when the command
    /// is, and never the other screen's (`[[source: kitty-screen-c]]`
    /// `screen_toggle_screen_buffer()`). An image with neither can never be
    /// named again, so it goes with its last placement as a local one does
    /// (`[[source: kitty-graphics-c]]` `filter_refs` and
    /// `modify_refs`).
    Kitty(ImageScreen, KittyId, KittyNumber),
    /// A ReGIS page ([`ImageStore::store_page`]): drawn on after it is
    /// stored, and written over by text a cell at a time rather than freed
    /// whole, as a Sixel is. It goes with its last placement as a local
    /// image does.
    Regis,
    /// An iTerm2 inline picture ([`ImageStore::set_iterm`]): drawn as a
    /// Sixel is, one pixel a device pixel, and written over by text a cell
    /// at a time, as iTerm2's image characters are, the rest of the picture
    /// staying. It goes with its last placement.
    Iterm,
}

/// **Whether a stored image's pixels are all there.** A kitty image is
/// reserved and placed when its size is known and decoded afterwards, in
/// steps; "terminals must not display anything, until the entire sequence is
/// received and validated" (`[[source: kitty-graphics]]`, "Remote client"),
/// so [`ImageStore::image`] does not show it until it is
/// [`ImageState::Ready`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageState {
    /// Reserved; its pixels are still being written.
    Decoding,
    /// Every pixel written.
    Ready,
}

/// Where a kitty placement draws from and over what: the source rectangle
/// in image pixels (`x`, `y`, `w`, `h`; a zero width or height is the rest
/// of the image), the offset inside the first cell (`X`, `Y`), the cells it
/// covers, from `c` and `r` or from the image and the cell size, and which
/// of the two counts the client gave. What the deletes that name a cell, a
/// row or a column intersect, what the cursor moves by, and what
/// [`KittyPlace::draw`] turns into the pixels the renderer draws.
#[derive(Clone, Copy, PartialEq, Eq, Debug, FromZeros)]
pub struct KittyPlace {
    /// The client's placement id, or none.
    pub id: KittyPlacement,
    /// The source rectangle's left edge, in image pixels.
    pub src_x: ImagePx,
    /// Its top edge.
    pub src_y: ImagePx,
    /// Its width; zero is the image's width past `src_x`.
    pub src_w: ImagePx,
    /// Its height; zero is the image's height past `src_y`.
    pub src_h: ImagePx,
    /// The offset inside the anchor cell, `X`.
    pub cell_x: ImagePx,
    /// The offset inside the anchor cell, `Y`.
    pub cell_y: ImagePx,
    /// The cells it covers across.
    pub cols: Cols,
    /// The rows it covers down.
    pub rows: Rows,
    /// Which of [`KittyPlace::cols`] and [`KittyPlace::rows`] the client
    /// gave, and so how the image is scaled into them.
    pub fit: KittyFit,
    /// The rows of [`KittyPlace::rows`] clipped off its top by a margin
    /// scroll: the placement's line is its first shown row, these rows
    /// above it.
    pub cut_top: Rows,
    /// The rows clipped off its bottom by a margin scroll.
    pub cut_bottom: Rows,
    /// What it is placed against, for a relative placement.
    pub parent: KittyParent,
    /// **How far left of column zero a relative placement's cell is**:
    /// its column is clamped to zero, and it is drawn this many columns
    /// further left, off the screen's edge, where its parent and `H` put it.
    pub over_cols: Cols,
    /// How far above the screen's first line it is, the same way.
    pub over_rows: Rows,
}

/// **Which of `c` and `r` a kitty placement gave**, because the text scales
/// each case its own way (`[[source: kitty-graphics]]`, "Controlling
/// displayed image layout"): the counts a placement stores are the cells
/// it covers whichever it was, and from them alone a derived count and a
/// given one cannot be told apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug, FromZeros)]
#[repr(u8)]
pub enum KittyFit {
    /// Neither: "the entire image will be displayed", one image pixel a
    /// device pixel.
    Natural,
    /// `c` alone: the image as wide as the columns less `X`, and "the other
    /// one is computed based on the source image aspect ratio".
    Cols,
    /// `r` alone: as tall as the rows less `Y`, the width from the aspect.
    Rows,
    /// Both: "the image is letterboxed/pillarboxed to prevent distortion",
    /// fitted into the box with its aspect kept and centred in it (the
    /// text does not say where in the box).
    Box,
}

/// A rectangle in pixels, `x` and `y` its top-left from an origin the user
/// names, `w` and `h` its size. Four fields of one unit, so a `u32` each:
/// the source rectangle is in image pixels and the drawn one in device
/// pixels, and [`ImageDraw`] keeps them apart by name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct PxRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl PxRect {
    /// Whether it covers no pixel.
    pub fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }
}

/// **What one placement draws**: `src`, the part of the image shown, in
/// image pixels, and `dest`, where it lands, in device pixels from the
/// anchor cell's top-left. The one description every drawing path reads
/// ([`KittyPlace::draw`]), so the paths cannot disagree about a placement's
/// geometry.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ImageDraw {
    pub src: PxRect,
    pub dest: PxRect,
}

impl ImageDraw {
    /// **The source pixel shown at drawn pixel `d`** of a span `dest` long mapping
    /// `src` source pixels from `off`: the one under the drawn pixel's centre,
    /// `off + floor((d + 1/2) src / dest)`, nearest neighbour. The text names no
    /// filter, so nearest neighbour is the interim choice and an open question,
    /// against kitty's `GL_LINEAR` (`[[source: kitty-shaders-c]]`) and ghostty's
    /// `filter::linear` (`[[source: ghostty-shaders-metal]]`). At one drawn pixel a
    /// source pixel it is `off + d`, so an unscaled image is copied. Integer
    /// arithmetic, so the CPU and the GPU, which reads a table of these, cannot
    /// round apart.
    pub fn nearest(d: u32, dest: u32, off: u32, src: u32) -> u32 {
        let q = match dest {
            0 => 0,
            n => (2 * u64::from(d) + 1) * u64::from(src) / (2 * u64::from(n)),
        };
        off.saturating_add(u32::try_from(q).unwrap_or(u32::MAX))
    }
}

/// `a * b`, saturating at `u32::MAX`.
fn mul_px(a: u32, b: u32) -> u32 {
    u32::try_from(u64::from(a) * u64::from(b)).unwrap_or(u32::MAX)
}

/// `a * b / c` to the nearest integer, a half up; zero when `c` is.
fn scale_px(a: u32, b: u32, c: u32) -> u32 {
    match c {
        0 => 0,
        c => {
            let (a, b, c) = (u64::from(a), u64::from(b), u64::from(c));
            u32::try_from((2 * a * b + c) / (2 * c)).unwrap_or(u32::MAX)
        }
    }
}

impl KittyPlace {
    /// **What this placement draws** of an `iw` by `ih` image at a
    /// `cell_w` by `cell_h` cell, from the text's "Controlling displayed
    /// image layout" (`[[source: kitty-graphics]]`):
    ///
    /// * the source is "the intersection of the specified rectangle with
    ///   the source image rectangle", a zero width or height the rest of
    ///   the image;
    /// * the image is drawn "from the upper left corner of the current
    ///   cell", offset by `X` and `Y`;
    /// * with neither count, at its own size; with `c` alone, as wide as
    ///   the columns less `X` -- the offset "is not added to the number of
    ///   rows/columns" -- and as tall as the source's aspect makes that,
    ///   to the nearest pixel; `r` alone the same way round; both, fitted
    ///   into the box the counts less the offset make, aspect kept, and
    ///   centred on the axis with room to spare.
    ///
    /// Kitty's practice stretches a placement with both counts to the box
    /// (`[[source: kitty-graphics-c]]` `grman_update_layers`), where the
    /// text letterboxes it; the text is followed. With the cell size
    /// unknown, a box is empty and nothing is drawn.
    pub fn draw(&self, iw: ImagePx, ih: ImagePx, cell_w: ImagePx, cell_h: ImagePx) -> ImageDraw {
        let (iw, ih) = (u32::from(iw.raw()), u32::from(ih.raw()));
        let sx = u32::from(self.src_x.raw()).min(iw);
        let sy = u32::from(self.src_y.raw()).min(ih);
        let rest = |want: ImagePx, all: u32, from: u32| match want.raw() {
            0 => all - from,
            w => u32::from(w).min(all - from),
        };
        let (sw, sh) = (rest(self.src_w, iw, sx), rest(self.src_h, ih, sy));
        let (ox, oy) = (u32::from(self.cell_x.raw()), u32::from(self.cell_y.raw()));
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let box_w = mul_px(count(self.cols.index()), u32::from(cell_w.raw())).saturating_sub(ox);
        let box_h = mul_px(count(self.rows.index()), u32::from(cell_h.raw())).saturating_sub(oy);
        let (mut x, mut y) = (ox, oy);
        let (w, h) = match self.fit {
            KittyFit::Natural => (sw, sh),
            KittyFit::Cols => (box_w, scale_px(box_w, sh, sw)),
            KittyFit::Rows => (scale_px(box_h, sw, sh), box_h),
            KittyFit::Box => {
                // Wider for its height than the box: fit the width.
                if u64::from(box_w) * u64::from(sh) < u64::from(box_h) * u64::from(sw) {
                    let h = scale_px(box_w, sh, sw);
                    y = y.saturating_add((box_h - h.min(box_h)) / 2);
                    (box_w, h)
                } else {
                    let w = scale_px(box_h, sw, sh);
                    x = x.saturating_add((box_w - w.min(box_w)) / 2);
                    (w, box_h)
                }
            }
        };
        let src = PxRect {
            x: sx,
            y: sy,
            w: sw,
            h: sh,
        };
        // A source of no pixels draws none, whatever box it was given.
        let (w, h) = match src.is_empty() {
            true => (0, 0),
            false => (w, h),
        };
        ImageDraw {
            src,
            dest: PxRect { x, y, w, h },
        }
    }
}

impl KittyPlace {
    /// The rows it shows: [`KittyPlace::rows`] less what a margin scroll
    /// clipped, and at least one, as a delete counts a placement's rows.
    pub fn shown(&self) -> Rows {
        let cut = self.cut_top.index().saturating_add(self.cut_bottom.index());
        Rows::of_count(self.rows.index().saturating_sub(cut).max(1))
    }
}

impl KittyPlace {
    /// No kitty geometry: a Sixel's or an embedder's placement.
    pub const NONE: KittyPlace = KittyPlace {
        id: KittyPlacement::NONE,
        src_x: ImagePx::ZERO,
        src_y: ImagePx::ZERO,
        src_w: ImagePx::ZERO,
        src_h: ImagePx::ZERO,
        cell_x: ImagePx::ZERO,
        cell_y: ImagePx::ZERO,
        cols: Cols(0),
        rows: Rows(0),
        fit: KittyFit::Natural,
        cut_top: Rows(0),
        cut_bottom: Rows(0),
        parent: KittyParent::NONE,
        over_cols: Cols(0),
        over_rows: Rows(0),
    };
}

/// Whether a kitty delete frees the images it leaves with no placement: the
/// uppercase specifiers "delete the image data as well", the lowercase ones
/// only an image no id names (`[[source: kitty-graphics]]`, "Deleting
/// images").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KittyFree {
    /// Lowercase: placements go, named images stay.
    Placements,
    /// Uppercase: an image left with no placement goes too.
    Data,
}

/// A rectangle of a page's pixels, `(x0, y0, x1, y1)`.
type PageSpan = (usize, usize, usize, usize);

/// **The plane's pixels a scaled or windowed ReGIS page shows over its
/// pixels `(x0, y0, x1, y1)`**, a whole block each, held to the plane, `w`
/// by `h` as the page is; `None` where the window shows no pixel of the
/// plane there. With them, the page pixels those blocks are shown over
/// joined with the rectangle, held to the page.
fn plane_under(
    z: crate::regis::RegisZoom,
    (x0, y0, x1, y1): PageSpan,
    (w, h): (usize, usize),
) -> (Option<PageSpan>, PageSpan) {
    use crate::regis::RegisRect;
    let i = |v: usize| i32::try_from(v).unwrap_or(i32::MAX);
    let u = |v: i32| usize::try_from(v).unwrap_or(0);
    let held = |r: RegisRect| RegisRect {
        x0: r.x0.clamp(0, i(w)),
        y0: r.y0.clamp(0, i(h)),
        x1: r.x1.clamp(0, i(w)),
        y1: r.y1.clamp(0, i(h)),
    };
    let page = RegisRect {
        x0: i(x0),
        y0: i(y0),
        x1: i(x1),
        y1: i(y1),
    };
    let pr = held(z.plane_rect(page));
    if pr.x0 >= pr.x1 || pr.y0 >= pr.y1 {
        return (None, (x0, y0, x1, y1));
    }
    let sr = held(z.shown(pr));
    (
        Some((u(pr.x0), u(pr.y0), u(pr.x1), u(pr.y1))),
        (
            u(sr.x0).min(x0),
            u(sr.y0).min(y0),
            u(sr.x1).max(x1),
            u(sr.y1).max(y1),
        ),
    )
}

/// [`ImageStore::shift_rows`] for a plane of byte indices, `stride` bytes
/// a row.
fn shift_byte_rows(
    bytes: &mut [u8],
    stride: usize,
    w: usize,
    (y0, y1): (usize, usize),
    k: usize,
    way: BandMove,
) {
    let len = bytes.len();
    let fits = |y: usize| y * stride + w <= len;
    match way {
        BandMove::Up => {
            for y in y0..y1 {
                match y + k < y1 && fits(y + k) {
                    true => bytes.copy_within((y + k) * stride..(y + k) * stride + w, y * stride),
                    false if fits(y) => bytes[y * stride..y * stride + w].fill(0),
                    false => {}
                }
            }
        }
        BandMove::Down => {
            for y in (y0..y1).rev() {
                match y >= y0 + k && fits(y) {
                    true => bytes.copy_within((y - k) * stride..(y - k) * stride + w, y * stride),
                    false if fits(y) => bytes[y * stride..y * stride + w].fill(0),
                    false => {}
                }
            }
        }
    }
}

/// One image-slot: where a live image's pixels are in the arena, its size, and
/// how many placements reference it. Empty when [`ImageSlot::width`] is
/// [`ImagePx::ZERO`] -- a zero-width image is meaningless, the `ClusterSlot`
/// `len == 0` precedent, so no `bool` is needed to say a slot is free.
#[derive(Clone, Copy)]
pub struct ImageSlot {
    offset: u32,
    width: ImagePx,
    height: ImagePx,
    /// How its pixels blend, marked when it was stored.
    alpha: ImageAlpha,
    /// The reference count: how many live placements name this image. An image
    /// is freed when this reaches zero after having been placed.
    placements: Count,
    /// Which protocol stored it, and the client's names for a kitty image.
    owner: ImageOwner,
    /// Whether its pixels are all written.
    state: ImageState,
    /// When it was stored ([`ImageAge`]): which of two images with one
    /// kitty number is the newer, which the quota deletes first, and which
    /// of two placements that tie on `z` and id draws over the other.
    born: ImageAge,
    /// How many of a Sixel's or an embedder's pixels are not clear, counted
    /// the first time an erase reaches it and lowered by what each erase
    /// clears, so freeing the image once none is left reads no pixel twice
    /// ([`ImageStore::erase`]). `None` until counted. **A ReGIS page's is
    /// kept from the start**, zero when stored and moved by every write to
    /// its pixels by what that write changed in the pixels it touched: a
    /// repaint ([`ImageStore::repaint_page`]), text over it, an erase, a
    /// band's move. So a page with nothing left lit is freed without a
    /// pixel read twice.
    lit: Option<u32>,
    /// Whether its [`Pixel::FILL`] words, and a shared Sixel's
    /// [`Pixel::UNSAID`] ones, are a background to draw.
    ground: ImageGround,
    /// **Its kitty animation**: the frames after the first, laid after it
    /// in its span, and the state `a=a` sets ([`frames`]).
    anim: frames::Frames,
    /// Whether a register number for each pixel follows its pixels in its
    /// span: a Sixel drawn under shared colour registers ([`Plane`]).
    plane: Plane,
    /// **The store's epoch when its pixels were last written**, taken
    /// before the move that write makes ([`ImageStore::moved`]): its pixels
    /// moved since epoch `e` exactly when this is `e` or later
    /// ([`ImageStore::since`]). A stamp taken where nothing then moved
    /// reads as a write, never the other way.
    drawn: ImageGen,
}

/// **Whether an image keeps the colour register each pixel was drawn
/// with**, a byte a pixel laid after its pixels in its span. A Sixel drawn
/// under shared registers (`?1070` reset) does, for its life, so a later
/// Sixel that redefines one of those registers recolours it
/// ([`ImageStore::recolour`]): "You can draw an image, then change its
/// appearance by changing the associated output map location"
/// (`[[source: vt3xx-screen-control]]`, "Output Mapping"). Every other
/// image is its ARGB alone, a private-register Sixel included: its
/// registers end with it, and a redefinition inside its own body is
/// mapped at its terminator ([`crate::SixelStream`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Plane {
    /// No register numbers.
    None,
    /// One byte a pixel, `area.div_ceil(4)` words after the pixels.
    Registers,
}

impl Plane {
    /// The words the plane takes after `area` pixels.
    pub(crate) fn words(self, area: usize) -> usize {
        match self {
            Plane::None => 0,
            Plane::Registers => area.div_ceil(4),
        }
    }

    /// **How many of `px`, pixels of an image with this plane, are lit**,
    /// which an erase counts to free the image once none is left: any
    /// alpha, and in a picture that keeps its register numbers a pixel
    /// drawn in a clear ink, [`Pixel::UNSAID`], which a definition can
    /// still colour -- a picture drawn in a foreground said is lit there,
    /// and one drawn with none is too. The plane is matched once, outside
    /// the loop, so every other image counts as it did before.
    pub(crate) fn lit(self, px: &[Pixel]) -> usize {
        match self {
            Plane::None => px.iter().filter(|p| p.alpha().get() != 0).count(),
            Plane::Registers => px
                .iter()
                .filter(|&&p| p.alpha().get() != 0 || p == Pixel::UNSAID)
                .count(),
        }
    }
}

impl ImageSlot {
    /// A free slot.
    pub const EMPTY: ImageSlot = ImageSlot {
        offset: 0,
        width: ImagePx::ZERO,
        height: ImagePx::ZERO,
        alpha: ImageAlpha::OpaqueOrClear,
        placements: Count::ZERO,
        owner: ImageOwner::Local,
        state: ImageState::Ready,
        born: ImageAge::ZERO,
        lit: None,
        ground: ImageGround::Clear,
        anim: frames::Frames::ONE,
        plane: Plane::None,
        drawn: ImageGen::ZERO,
    };

    fn is_empty(self) -> bool {
        self.width.is_zero()
    }

    /// Whether the kitty quota may delete this image for space
    /// ([`ImageStore::quota_victim`]): a kitty image whose pixels are all
    /// written, placed or not.
    fn quota_evictable(self) -> bool {
        !self.is_empty()
            && self.state == ImageState::Ready
            && matches!(self.owner, ImageOwner::Kitty(..))
    }

    /// Whether this image goes with its last placement: a local one, or a
    /// kitty one no id names.
    fn goes_with_placements(self) -> bool {
        match self.owner {
            ImageOwner::Local | ImageOwner::Regis | ImageOwner::Iterm => true,
            ImageOwner::Kitty(_, id, _) => id.is_none(),
        }
    }

    /// The words its span takes: one frame's pixels for an image with no
    /// animation, and for an animated one every frame it has room for and
    /// a word for each frame's gap and depth after the first
    /// ([`frames::Frames`]), and the register plane after them for an
    /// image that keeps one ([`Plane`]).
    fn span_len(self) -> usize {
        let area = self.width.index() * self.height.index();
        self.anim.span(area) + self.plane.words(area)
    }

    /// The words of one frame's pixels.
    fn area(self) -> usize {
        self.width.index() * self.height.index()
    }

    fn start(self) -> usize {
        self.offset as usize
    }

    fn end(self) -> usize {
        self.start() + self.span_len()
    }
}

/// **Which screen a placement is on**, because the two number their lines
/// apart. The primary screen's lines run on through its history; the
/// alternate screen keeps no history and its lines are the editor's, gone
/// when the editor leaves. A placement is drawn only while its screen is up
/// -- the shell's image is not drawn over the editor -- and the alternate
/// screen's are deleted when it is left, which is foot's rule for its
/// Sixels; kitty, xterm and ghostty keep them with the screen's text.
#[derive(Clone, Copy, PartialEq, Eq, Debug, FromZeros)]
#[repr(u8)]
pub enum ImageScreen {
    Primary,
    Alternate,
}

impl ImageScreen {
    fn slot(self) -> usize {
        match self {
            ImageScreen::Primary => 0,
            ImageScreen::Alternate => 1,
        }
    }
}

/// **Which way rows moved inside a band of the screen**: toward its top
/// line, as a region scrolls up or `DL` pulls rows in, or toward its bottom,
/// as a region scrolls down or `IL` pushes rows out. A type rather than a
/// `bool`, so a call site names the direction it means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BandMove {
    Up,
    Down,
}

/// **What [`ImageStore::expire`] and [`ImageStore::put_back_band`] do with
/// a placement anchored at or past the rows a screen keeps**, below its
/// window. A type rather than a `bool`, so a call site names the rule it
/// means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BelowWindow {
    /// It goes with its row where the row is gone: a change of the
    /// screen's geometry or of the cell's height, a top region's rotation
    /// writing over it, or the screen being left.
    Goes,
    /// A placement of the terminal graphics protocol (APC G) there stays and
    /// every other goes: the alternate screen's scroll, which keeps no row
    /// below its window and keeps such a picture a reverse scroll pushed
    /// there on its screen row through a scroll inside margins; and a
    /// resize to the geometry the screen already has.
    KittyStays,
}

/// **The lines a screen's placements lie between**, inclusive: a bound no
/// placement is outside, so a check whose rows miss it skips the scan. It is
/// widened by every placement and tightened by every scan; a placement
/// removed between scans leaves it wide, which costs a scan that finds
/// nothing and never a missed one.
///
/// It is what makes an image on screen cheap for the text after it. Every
/// glyph write asks whether it lands on an image, and every scroll asks
/// whether one's row just left: both are a scan of the placement table,
/// and with an image anywhere in the history -- where one stays for two
/// thousand lines -- both would run once a run and once a line. The rows
/// being written and scrolled are past the image, so the bound answers.
#[derive(Clone, Copy)]
struct Reach {
    first: LineIdx,
    last: LineIdx,
    /// The earliest line past a placement's last row: no placement's
    /// rows all lie before it, so a scroll whose oldest retained line is
    /// not past it drops nothing. A new placement widens it by its
    /// anchor's row alone, which only lowers it, and a scan sets it from
    /// the rows each is drawn over ([`ImageStore::rows_over`]).
    ends: LineIdx,
}

/// What a band move does to a kitty placement: leaves it, moves it with
/// what is left of it, or takes it.
enum Clip {
    Stays,
    Moves(LineIdx, KittyPlace),
    Goes,
}

/// [`ImageStore::scroll_band`]'s kitty rule for placement `s` in the band
/// `[lo, hi)` moving `n` rows `way`: moved only if its shown rows are all
/// in the band, and clipped to it.
fn clipped(s: PlacementSlot, lo: LineIdx, hi: LineIdx, n: Rows, way: BandMove) -> Clip {
    let shown = u64::try_from(s.kitty.shown().index()).unwrap_or(u64::MAX);
    let (top, lo, hi) = (s.line.value(), lo.value(), hi.value());
    let bottom = top.saturating_add(shown);
    if top < lo || bottom > hi {
        return Clip::Stays;
    }
    let n = u64::try_from(n.index()).unwrap_or(u64::MAX);
    let rows = |v: u64| Rows::of_count(usize::try_from(v).unwrap_or(usize::MAX));
    let mut k = s.kitty;
    match way {
        BandMove::Up => {
            if bottom.saturating_sub(n) <= lo {
                return Clip::Goes;
            }
            let to = top.saturating_sub(n);
            let cut = lo.saturating_sub(to);
            k.cut_top = rows(u64::try_from(k.cut_top.index()).unwrap_or(0) + cut);
            Clip::Moves(LineIdx::of(to.max(lo)), k)
        }
        BandMove::Down => {
            let to = top.saturating_add(n);
            if to >= hi {
                return Clip::Goes;
            }
            let cut = to.saturating_add(shown).saturating_sub(hi);
            k.cut_bottom = rows(u64::try_from(k.cut_bottom.index()).unwrap_or(0) + cut);
            Clip::Moves(LineIdx::of(to), k)
        }
    }
}

/// Where a view's top is in a screen's numbering: the screen, and the
/// absolute line at the view's top row. A placement on that screen is drawn
/// at screen row `line - top`; one on the other screen is not drawn. The
/// core answers this, with the same clamp its own view uses, so the grid row
/// and the image row cannot disagree.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImageOrigin {
    pub screen: ImageScreen,
    pub top: LineIdx,
}

/// A placement's progress through one reflow: not in one, or staged at its
/// row in the old layout, or mapped to its row in the new one. Rows count
/// from the oldest retained row, which a reflow does not move.
#[derive(Clone, Copy, PartialEq, Eq, FromZeros)]
#[repr(u8)]
enum Staged {
    Idle,
    From(Rows),
    To(Rows, Col),
}

/// One placement: an image drawn at an absolute line and column with a draw
/// order. The anchor is an **absolute line** (`[[source: kitty-graphics]]` and
/// rio both anchor to the scrollback row), so output scrolling under it moves it
/// with its line; the scroll and view arithmetic is the renderer's, and this
/// only holds the anchor. Empty when [`PlacementSlot::image`] is
/// [`ImageId::NONE`].
#[derive(Clone, Copy, FromZeros)]
pub struct PlacementSlot {
    /// The image this places, or [`ImageId::NONE`] for a free slot.
    pub image: ImageId,
    /// The screen whose numbering [`PlacementSlot::line`] is in.
    pub screen: ImageScreen,
    /// The absolute line the anchor cell is on.
    pub line: LineIdx,
    /// The column the anchor cell is at.
    pub col: Col,
    /// The draw order; higher draws later, negative below text.
    pub z: ZIndex,
    /// Where in the anchor's row the cell the row began with when the image
    /// was placed now sits: zero until a narrower re-cut lands that cell
    /// part-way along a row that begins earlier in the line. What a reflow
    /// maps the anchor by, so a round trip through a narrower width brings
    /// an anchor on a continuation row back to its row
    /// (`an_anchor_on_a_wrapped_row_comes_back_on_its_row_after_a_round_trip`).
    follows: Col,
    staged: Staged,
    /// When it was made ([`PlaceSerial`]).
    pub serial: PlaceSerial,
    /// The geometry and id of a placement of the terminal graphics protocol
    /// (APC G); [`KittyPlace::NONE`] for any other.
    pub kitty: KittyPlace,
}

impl PlacementSlot {
    /// A free slot.
    pub const EMPTY: PlacementSlot = PlacementSlot {
        image: ImageId::NONE,
        screen: ImageScreen::Primary,
        line: LineIdx::FIRST,
        col: Col::ZERO,
        z: ZIndex::ZERO,
        follows: Col::ZERO,
        staged: Staged::Idle,
        serial: PlaceSerial::NONE,
        kitty: KittyPlace::NONE,
    };

    fn is_empty(self) -> bool {
        self.image.is_none()
    }

    /// **`n` free slots from zeroed memory**: [`PlacementSlot::EMPTY`] is
    /// all zero bytes, so the table comes from the allocator's zeroed pages
    /// and a page is committed only when a placement first lands on it --
    /// a table sized to a 400x150 screen, 60,000 slots, is 9.1 MB of
    /// address space and none of it resident until used, where writing
    /// `EMPTY` into each slot would make it all resident at construction.
    /// Allocation failure is `vec!`'s, as [`Pixel::zeroed_vec`]'s is.
    #[cfg(feature = "alloc")]
    pub fn zeroed_vec(n: usize) -> alloc::vec::Vec<PlacementSlot> {
        match PlacementSlot::new_vec_zeroed(n) {
            Ok(v) => v,
            Err(_) => match core::alloc::Layout::array::<PlacementSlot>(n) {
                Ok(layout) => alloc::alloc::handle_alloc_error(layout),
                Err(_) => panic!("capacity overflow"),
            },
        }
    }
}

/// How much caller memory an image store is given: the pixel arena in
/// [`Pixel`]s. A type rather than a loose size, so `baud-core`'s
/// provisioning method takes one rather than a raw `usize`, which its
/// signature budget forbids.
///
/// **It is the only limit on an image's size**, with the 65535 a coordinate
/// holds and the slot table. Until 2026-10-14 it carried a second, the bytes
/// of Sixel-body scratch a raw body was held in before it decoded; a Sixel
/// is decoded as it arrives since ([`SixelStream`]), and holds no body.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImageBudget {
    /// [`Pixel`]s of arena.
    pub pixels: usize,
}

impl ImageBudget {
    /// A budget of `pixels` arena words.
    pub fn of(pixels: usize) -> ImageBudget {
        ImageBudget { pixels }
    }

    /// **The pixels of the kitty query probe that go with it**
    /// ([`ImageStore::with_probe`]): [`KITTY_PROBE`] when there is an arena
    /// at all, none when there is not, so a terminal that draws no images
    /// answers a query as it answers a transmission.
    pub fn probe(self) -> usize {
        match self.pixels {
            0 => 0,
            _ => KITTY_PROBE,
        }
    }

    /// **The bytes of kitty PNG scratch that go with it: eight a pixel.** A
    /// PNG waits whole in the scratch with its inflated scanlines after it
    /// (`[[source: w3c-png-2003]]`'s filtered rows, a byte more each): an
    /// 8-bit RGBA image the size of the whole arena is four bytes a pixel of
    /// scanlines, and its compressed file is smaller than that in all but a
    /// stored stream, so eight holds the largest picture the arena does.
    /// A 16-bit RGBA one that large needs more and is refused for it,
    /// counted and answered.
    pub fn scratch(self) -> usize {
        self.pixels.saturating_mul(8)
    }
}

/// **The kitty query probe, 64 x 64 pixels (16 KiB)**: where a query
/// (`a=q`) decodes, outside the arena and its quota, because the text says
/// a query "will try to load the image and respond with either OK or an
/// error ... but it will not replace an existing image with the same id,
/// nor will it store the image" (`[[source: kitty-graphics]]`, "Querying
/// support and available transmission mediums"). Kitten's detection sends a
/// 1 x 1 query a medium (`[[source: kitty-icat-detect]]`); 64 x 64 holds
/// that and a dummy the size of an icon, at a sixty-fourth of the app's
/// smallest arena. A larger query decodes in the arena if a gap holds it,
/// deleting nothing, and is answered ENOSPC if none does.
pub const KITTY_PROBE: usize = 64 * 64;

/// Which limit refused an image, with the size that hit it -- what
/// [`ImageStore::refuse`] is told, and what [`ImageRefusals`] counts. Each
/// variant is a different fix: the arena is `[images] pixels_mb` in the
/// app, the slot table is a provisioning constant, and an image with no
/// pixels or past 65535 either way is no limit at all. **No refusal is for
/// a body's bytes**: a Sixel is decoded as it arrives ([`SixelStream`]),
/// and until 2026-10-14 a `Body` refusal counted a raw body past its
/// scratch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageRefusal {
    /// An image with no pixels: an empty Sixel, one whose data paints
    /// nothing, or a zero dimension handed to [`ImageStore::store`]. No limit
    /// refused it and none raised would draw it.
    Empty,
    /// Every image slot held a live image.
    Slot,
    /// No gap in the pixel arena held a `width` x `height` image -- larger
    /// than the whole arena, or larger than what the live images leave free.
    /// An unprovisioned store's empty arena is this for every image.
    Arena(ImagePx, ImagePx),
    /// An image wider or taller than 65535 pixels, the most an image
    /// coordinate holds: no limit refused it and none raised would draw it.
    TooLarge,
}

/// The image refusals split by the limit each hit, with the size the last one
/// of each carried. [`ImageStore::images_refused`] is their total, and stays
/// the one number for a caller that only asks how many. The split names the
/// limit that refused each image, because each limit is a different knob:
/// an image the arena cannot hold is not an image with no pixels or no
/// free slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImageRefusals {
    /// Images refused for having no pixels.
    pub empty: usize,
    /// Images refused because every image slot held a live image.
    pub slot: usize,
    /// Images refused because no gap in the pixel arena held them.
    pub arena: usize,
    /// The width of the last image refused for want of an arena gap.
    pub arena_width: ImagePx,
    /// Its height.
    pub arena_height: ImagePx,
    /// Images refused for being wider or taller than 65535 pixels.
    pub too_large: usize,
}

impl ImageRefusals {
    /// Nothing refused.
    pub const NONE: ImageRefusals = ImageRefusals {
        empty: 0,
        slot: 0,
        arena: 0,
        arena_width: ImagePx::ZERO,
        arena_height: ImagePx::ZERO,
        too_large: 0,
    };

    /// Every refusal, whatever its cause: what
    /// [`ImageStore::images_refused`] equals.
    pub fn total(&self) -> usize {
        self.empty + self.slot + self.arena + self.too_large
    }
}

/// **How an embedder gives freed pages back to the operating system**: its
/// page size and a function handed whole, page-aligned pages of memory no
/// live image holds, which it may unmap or advise away. The store calls it
/// when an image's span is freed and the kitty stream when a PNG's use of
/// its scratch ends ([`ImageStore::set_release`]); the core stays `no_std`
/// and free of `unsafe`, and the system call is the embedder's.
///
/// **What the pages hold afterwards is unspecified, and the function
/// may fail.** Linux's `MADV_DONTNEED` reads zero "after a successful"
/// call on a private anonymous mapping and says nothing of a failed one
/// (`[[source: linux-madvise-2]]`); Darwin's `mmap.2` says what a
/// successful `MAP_FIXED` replaces and nothing of what a failed one
/// leaves (`[[source: darwin-mmap-2]]`); `MADV_FREE_REUSABLE` left every
/// page reading its old bytes, measured on this Mac, and is not what
/// baud-app calls. Nothing in the store reads a byte of a freed span
/// before writing it -- a reserve "holds whatever the arena held", a
/// Sixel clears each row as it reaches it, a kitty load short of its
/// pixels is freed -- so the store assumes nothing and re-clears nothing,
/// and tests lend a function that fills what it is handed with a pattern
/// no image wrote and one that fails and leaves the old picture.
///
/// **Which pages are handed: those that just became wholly free.** When a
/// span is freed, the whole pages that touch it and that no live span and
/// no open Sixel claim touches; so a page two neighbours share goes back
/// with the second of them, a page may be handed again without an image
/// writing it in between, when a span reserved and never written is freed
/// (a kitty load refused at once), and a page past the arena's ends is
/// never handed. The page size is the embedder's because a page smaller
/// than the system's would have the call round outward on Linux, where
/// `madvise` rounds its length up, and zero a neighbour.
#[derive(Clone, Copy)]
pub struct PageRelease {
    page: usize,
    give_back: fn(&mut [u8]) -> PagesBack,
}

/// **What a [`PageRelease`]'s function did with the pages it was handed**:
/// gave them back, or kept them because the system call failed. Only
/// pages given back count in [`ImageStore::bytes_released`]; kept ones
/// hold what they held, which the store never reads before writing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PagesBack {
    /// The system took them.
    Released,
    /// The call failed: the pages are as they were, or as the system left
    /// them.
    Kept,
}

impl PageRelease {
    /// Pages of `page` bytes, given back through `give_back`; `None`
    /// unless `page` is a power of two.
    pub fn new(page: usize, give_back: fn(&mut [u8]) -> PagesBack) -> Option<PageRelease> {
        page.is_power_of_two()
            .then_some(PageRelease { page, give_back })
    }

    /// The page size this release rounds to.
    pub fn page(self) -> usize {
        self.page
    }

    /// Give back the whole pages strictly inside `span`, and say how many
    /// bytes the system took. Off the per-byte path: once per freed span.
    #[cold]
    #[inline(never)]
    fn release(self, span: &mut [u8]) -> usize {
        // `align_offset` may answer `usize::MAX` where alignment cannot be
        // computed; `get_mut` then hands nothing.
        let lo = span.as_ptr().align_offset(self.page);
        let Some(rest) = span.get_mut(lo..) else {
            return 0;
        };
        let n = rest.len() - rest.len() % self.page;
        match n {
            0 => 0,
            _ => match (self.give_back)(&mut rest[..n]) {
                PagesBack::Released => n,
                PagesBack::Kept => 0,
            },
        }
    }
}

/// A read view of a stored image: its pixels, its size and how it blends.
pub struct ImageView<'a> {
    /// The straight ARGB pixels, `width * height` of them, row-major.
    pub pixels: &'a [Pixel],
    /// The image width in pixels.
    pub width: ImagePx,
    /// The image height in pixels.
    pub height: ImagePx,
    /// Whether any pixel is partly transparent, marked when it was stored.
    pub alpha: ImageAlpha,
    /// Whether its [`Pixel::FILL`] words, and a shared Sixel's
    /// [`Pixel::UNSAID`] ones, are a background to draw.
    pub ground: ImageGround,
    /// Which frame of a kitty animation these pixels are, the first for
    /// every other image: with the image and the epoch, what a renderer
    /// keys its copy of them by.
    pub frame: FrameNo,
}

/// **What the image path did, counted**: each count one event the store
/// already acts on, added once at that event and never per pixel or byte.
/// Kept under baud-domain's `traffic` feature; without it every count
/// stays zero ([`ImageStore::traffic`]).
///
/// The counts are read through their readers, never as fields, so no
/// caller can set one:
///
/// ```compile_fail,E0616
/// let t = baud_domain::ImageTraffic::ZERO;
/// let _ = t.composed;
/// ```
///
/// The legal path:
///
/// ```
/// let t = baud_domain::ImageTraffic::ZERO;
/// assert_eq!(t.composed().count(), 0);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ImageTraffic {
    composed: EventCount,
    jumps: EventCount,
    jump_records: EventCount,
    edit_refusals: EventCount,
    evicted_slots: EventCount,
    evicted_arena: EventCount,
}

impl ImageTraffic {
    /// Every count zero.
    pub const ZERO: ImageTraffic = ImageTraffic {
        composed: EventCount::ZERO,
        jumps: EventCount::ZERO,
        jump_records: EventCount::ZERO,
        edit_refusals: EventCount::ZERO,
        evicted_slots: EventCount::ZERO,
        evicted_arena: EventCount::ZERO,
    };

    /// Records applied making a picture's canvas the frame it shows, as
    /// [`ImageStore::compose_frames`] composes it: one on an advance to the
    /// next frame, the chain's length on a jump.
    pub fn composed(&self) -> EventCount {
        self.composed
    }

    /// Changes of the frame shown that are neither to the next frame nor a
    /// wrap to the first.
    pub fn jumps(&self) -> EventCount {
        self.jumps
    }

    /// The records those [`ImageTraffic::jumps`] applied.
    pub fn jump_records(&self) -> EventCount {
        self.jump_records
    }

    /// Edits of an animation kept as records refused for space: an
    /// `a=f` with `r=`, an `a=c`, or a frame delete.
    pub fn edit_refusals(&self) -> EventCount {
        self.edit_refusals
    }

    /// [`ImageStore::images_evicted`] for want of a free image slot.
    pub fn evicted_slots(&self) -> EventCount {
        self.evicted_slots
    }

    /// [`ImageStore::images_evicted`] for want of a gap in the arena, a
    /// free slot there being.
    pub fn evicted_arena(&self) -> EventCount {
        self.evicted_arena
    }

    /// `f`'s counts added: what [`ImageStore`] does at each event, with
    /// the `traffic` feature, which alone keeps the counts.
    #[cfg_attr(not(feature = "traffic"), allow(dead_code))]
    #[inline(always)]
    pub(crate) fn add(&mut self, f: impl FnOnce(&mut ImageTraffic)) {
        f(self);
    }
}

/// A bounded, caller-owned store of images and their placements.
///
/// The three caller buffers are the arena (straight ARGB pixels, and after
/// a shared-register Sixel's its register numbers), the image-slot table
/// and the placement table, with a fourth, the kitty query probe, outside
/// the arena ([`ImageStore::with_probe`]); all are refuse-and-count, and the counters are
/// public and never silent, the [`ClusterStore`] contract. The one exception is
/// the kitty quota: a new kitty image deletes older kitty images to make
/// space before it is refused, those without placements first
/// ([`ImageStore::reserve_evicting`], counted in `images_evicted`).
///
/// A store over caller-lent memory with its tables, cursors and epoch private:
/// built only by new, refusals counted in its public counters, and the epoch
/// read through generation and moved only by the store's own changes.
///
/// ```compile_fail,E0616
/// fn f(s: &baud_domain::ImageStore<'_>) -> baud_domain::ImageGen {
///     s.epoch
/// }
/// ```
///
/// The legal path:
///
/// ```
/// fn f(s: &baud_domain::ImageStore<'_>) -> baud_domain::ImageGen {
///     s.generation()
/// }
/// ```
pub struct ImageStore<'b> {
    pixels: &'b mut [Pixel],
    /// The kitty query probe ([`ImageStore::with_probe`]): outside the
    /// arena, so a query is answered on a full one.
    probe: &'b mut [Pixel],
    /// The size of the query decoding in the probe, `None` while it is free.
    probe_size: Option<(ImagePx, ImagePx)>,
    slots: &'b mut [ImageSlot],
    placements: &'b mut [PlacementSlot],
    /// **The kitty placements by image and placement id**
    /// ([`ImageStore::find_kitty`]): open addressing over the lent index's
    /// largest power-of-two prefix, linear probing, and a removal that
    /// shifts the entries after it back, so no tombstone lengthens a probe
    /// as a client erases and places again.
    index: &'b mut [PlacementId],
    /// The index's length less one, a power of two less one; zero with no
    /// usable index.
    index_mask: usize,
    /// How many placements the store holds: the table's length, or half
    /// the index's usable length if that is fewer, so the index is never
    /// more than half full.
    place_cap: usize,
    /// Images refused, whatever the cause. Never silent: a refused image is
    /// not drawn, and how often is a number. [`ImageStore::refusals`] says
    /// which limit each hit, and this is their total.
    pub images_refused: usize,
    /// The refusals by cause: the slot table, the arena, an image with no
    /// pixels, or one past 65535 either way. Every refusal in the tree goes through
    /// [`ImageStore::refuse`], which bumps `images_refused` with it, so the
    /// total and its causes agree.
    pub refusals: ImageRefusals,
    /// Placements that did not fit -- no free placement slot.
    pub placements_refused: usize,
    /// Images freed, by a last placement leaving or an explicit delete.
    pub images_dropped: usize,
    /// Bytes of freed spans and spent PNG scratch the embedder's
    /// [`PageRelease`] gave back to the operating system: whole pages it
    /// reported [`PagesBack::Released`], so a page it kept on a failed call
    /// adds nothing. An address range, not a resident size: a page handed
    /// that no image had written since it last went back counts too. Zero
    /// while none is lent.
    pub bytes_released: usize,
    /// Kitty images deleted to make space for a new one: the oldest with no
    /// placement first, then the oldest with one, "to make space for the
    /// new one" (`[[source: kitty-graphics]]`, "Image persistence and
    /// storage quotas"). Each is in `images_dropped` too.
    pub images_evicted: usize,
    /// Placements removed because their rows no longer exist: the last of
    /// them left the retained history or the alternate screen's top, a
    /// scroll blanked the anchor's as it came in, a reflow dropped its
    /// line, or its screen was the alternate one and was left. Never
    /// silent -- an image that vanished has a count.
    pub placements_expired: usize,
    /// **Index entries examined finding a kitty placement by its image
    /// and placement id**, for a put that replaces and a delete that names
    /// one: a step or two each, where a walk of the table was one a
    /// placement already made.
    pub key_probes: usize,
    /// Sixels stored with a background fill: a `P2` of 0 or 2, or none,
    /// which is 0, sets the positions its data leaves at zero to the
    /// background colour ([`Pixel::FILL`], [`ImageGround::Filled`]).
    /// Counted at the terminator after the image stores, not when its
    /// parameters parse, so a refused image, which drew nothing, is not.
    pub sixels_filled: usize,
    /// **Sixels that asked for a horizontal grid size**, a third envelope
    /// parameter above zero, drawn at baud's one actual grid instead: one
    /// device pixel a sixel column, the aspect ratio kept. `[[source:
    /// dec-std-070]]` 070-9 §12 lets a device fall back from a grid it does
    /// not image and asks it to "clearly state in their product
    /// documentation how grid sizes fall back" (PDF p. 928); this is that
    /// fallback, stated in `docs/vt-coverage.md`, and counted so it is not
    /// silent. Counted as the Sixel begins.
    pub sixel_grids_fixed: usize,
    /// The epoch, bumped whenever the set of stored images changes. A GPU
    /// texture cache keyed on it drops a texture whose image was freed and
    /// its id reused. See [`ImageGen`].
    epoch: ImageGen,
    /// Placements made ([`ImagePlaced`]).
    placings: ImagePlaced,
    /// What the image path did ([`ImageStore::traffic`]).
    #[cfg(feature = "traffic")]
    traffic: ImageTraffic,
    /// The age the last image stored took ([`ImageAge`]).
    stored: ImageAge,
    /// How many placements are live: the O(1) gate so the per-write
    /// overwrite check (does this write land on an image, so free it) costs
    /// one comparison on the common path where no image is on screen.
    placed: usize,
    /// How many of them are on each screen, by [`ImageScreen::slot`]
    /// ([`ImageStore::any_placed_on`]).
    placed_on: [usize; 2],
    /// **One past the highest placement slot that can be live**: every
    /// slot at or above it is free, so every walk of the table stops here
    /// and costs the placements a client made, not the table's length. A
    /// table sized to the screen (60,000 slots for a 400x150 one) walked
    /// whole on every put, delete, scroll and frame would cost a
    /// per-cell picture's 660 puts 40 million slot visits. Raised by a
    /// placement past it, lowered past the free slots below it whenever a
    /// slot is freed ([`ImageStore::trim`]), zero with nothing placed.
    live: usize,
    /// **No slot below it is free**: where the search for a free slot
    /// starts, so filling the table one put after another is a step a put
    /// rather than a walk over every slot already taken. Raised past a
    /// slot a placement takes, lowered to any slot freed below it.
    free_from: usize,
    /// **How many live placements show a local image**, a Sixel's or the
    /// embedder's, or a ReGIS page: the ones text written over erases, a
    /// local image whole and a page a cell at a time. The gate for
    /// [`ImageStore::overwrite`], so a screen of kitty placements -- yazi's
    /// preview puts 660, and redraws its file list in the same rows --
    /// pays one compare a write, not a walk of them all.
    local_placed: usize,
    /// The ReGIS page being drawn and the plane of indices it is drawn
    /// from ([`ImageStore::link_page`]), so text written over the page
    /// clears both.
    page_plane: Option<(ImageId, ImageId)>,
    /// **Which plane the page being drawn shows**, the last it was
    /// repainted from ([`ImageStore::repaint_page`]). While it shows
    /// another, its lit count is that plane's, and a count of 0 says
    /// nothing of its own plane's picture: text or an erase that clears
    /// the page then frees neither, and the page is freed when it shows
    /// its own again with nothing lit.
    page_shows: PageShows,
    /// How the page being drawn shows its plane, `S(S)`
    /// ([`ImageStore::set_page_zoom`]): scaled, a move of its rows or text
    /// over it moves or clears whole blocks of page pixels.
    page_zoom: crate::regis::RegisZoom,
    /// Each screen's [`Reach`], `None` when nothing was placed on it since
    /// the last scan found it empty.
    reach: [Option<Reach>; 2],
    /// The tallest image stored since the store was last reset, in pixels:
    /// with the cell height, how far below its anchor any image can reach.
    /// Widened by every store and never narrowed -- a bound, like `reach`.
    tallest: ImagePx,
    /// The cell height in device pixels, which a Sixel's or an
    /// embedder's image is drawn over `ceil(h / cell_h)` rows of; zero
    /// until the embedder says, and then one row.
    cell_h: ImagePx,
    /// The embedder's way to give freed pages back, `None` until lent.
    release: Option<PageRelease>,
    /// The serial the next placement made takes ([`PlaceSerial`]).
    serial: PlaceSerial,
    /// **How many images have a second frame**: the gate for a tick of
    /// the animation clock, one compare when none has.
    framed: usize,
    /// Whether the last tick ran the clock or held it.
    held: ImageMotion,
    /// Whether the user's input arrived since the last tick, for frames
    /// that wait for it ([`frames::FrameWait::Input`]).
    input: frames::InputSeen,
    /// **Pictures' canvases composed**, one a picture a tick whose frame
    /// to show moved ([`ImageStore::compose_frames`]): the count that says
    /// the work is a drawn frame's and not a byte's.
    pub frames_composed: usize,
    /// **How many live placements are relative** ([`KittyParent`]): the
    /// gate for following a parent that moved and deleting what a parent
    /// leaves, so a store with none pays one compare.
    relatives: usize,
    /// What the open Sixel claim has written, words `[start, end)` of the
    /// arena: a gap the slot table does not record, so a page it touches
    /// is not given back when a span beside it is freed ([`SixelStream`]).
    /// Only the written words: a page past them that a free makes wholly
    /// free goes back then, and the Sixel writes it again if it grows.
    claim: Option<(usize, usize)>,
}

/// **The most images a command keeps from the kitty quota**
/// ([`ImageStore::quota_kept`]): its own and those their placements hang
/// under. A command that would keep more deletes nothing for space, and is
/// refused when it does not fit.
const QUOTA_KEPT: usize = 32;

/// The images a command keeps from the kitty quota, by where their spans
/// start: two live spans never share a start.
struct QuotaKept {
    starts: [usize; QUOTA_KEPT],
    n: usize,
}

impl QuotaKept {
    fn has(&self, start: usize) -> bool {
        self.starts[..self.n].contains(&start)
    }
}

/// Whether a kept image hangs under a virtual placement, so every image
/// one holds is kept too.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeldKept {
    No,
    Yes,
}

impl<'b> ImageStore<'b> {
    /// A store over caller memory: `pixels` the arena, `slots` the
    /// image-slot table, `placements` the placement table and `index` its
    /// index, [`PlacementId::index_len`] of the table's length, all
    /// [`PlacementId::NONE`]. A shorter index holds fewer placements: half
    /// its largest power-of-two prefix.
    pub fn new(
        pixels: &'b mut [Pixel],
        slots: &'b mut [ImageSlot],
        placements: &'b mut [PlacementSlot],
        index: &'b mut [PlacementId],
    ) -> ImageStore<'b> {
        let usable = match index.len() {
            0 | 1 => 0,
            n => 1 << n.ilog2(),
        };
        let place_cap = placements.len().min(usable / 2);
        ImageStore {
            pixels,
            probe: Default::default(),
            probe_size: None,
            slots,
            placements,
            index,
            index_mask: usable.saturating_sub(1),
            place_cap,
            images_refused: 0,
            refusals: ImageRefusals::NONE,
            placements_refused: 0,
            images_dropped: 0,
            bytes_released: 0,
            images_evicted: 0,
            placements_expired: 0,
            key_probes: 0,
            sixels_filled: 0,
            sixel_grids_fixed: 0,
            epoch: ImageGen::ZERO,
            placings: ImagePlaced::ZERO,
            #[cfg(feature = "traffic")]
            traffic: ImageTraffic::ZERO,
            stored: ImageAge::ZERO,
            placed: 0,
            placed_on: [0; 2],
            live: 0,
            free_from: 0,
            local_placed: 0,
            page_plane: None,
            page_shows: PageShows::Own,
            page_zoom: crate::regis::RegisZoom::ONE,
            reach: [None; 2],
            tallest: ImagePx::ZERO,
            cell_h: ImagePx::ZERO,
            release: None,
            claim: None,
            serial: PlaceSerial::NONE,
            relatives: 0,
            framed: 0,
            held: ImageMotion::Play,
            input: frames::InputSeen::No,
            frames_composed: 0,
        }
    }

    /// **Lend the way freed pages go back to the operating system**: from
    /// here every freed image's span and every spent PNG scratch hands its
    /// whole pages to `release` ([`PageRelease`]). An embedder setting,
    /// which `RIS` keeps.
    pub fn set_release(&mut self, release: PageRelease) {
        self.release = Some(release);
    }

    /// Hand the whole pages inside `span`, memory no live image holds, to
    /// the lent release, and count those it gave back: the kitty PNG
    /// scratch, outside the arena.
    pub fn release_span(&mut self, span: &mut [u8]) {
        if let Some(r) = self.release {
            self.bytes_released += r.release(span);
        }
    }

    /// **Free slot `i`**: the slot emptied and the pages that became
    /// wholly free given back ([`ImageStore::release_free`]). The one place
    /// a slot is emptied, so no free keeps its pages. The caller counts and
    /// moves the epoch.
    fn forget(&mut self, i: usize) {
        let Some(s) = self.slots.get_mut(i) else {
            return;
        };
        let (start, end) = (s.start(), s.end());
        if s.anim.animated() {
            self.framed = self.framed.saturating_sub(1);
        }
        let s = &mut self.slots[i];
        *s = ImageSlot::EMPTY;
        // A slot reused must not be taken for the page being drawn or its
        // plane, whose indices text written over the page clears.
        if self
            .page_plane
            .is_some_and(|(page, plane)| page.index() == Some(i) || plane.index() == Some(i))
        {
            self.page_plane = None;
        }
        self.release_free(start, end);
    }

    /// Record what the open Sixel claim has written, words `[start, end)`,
    /// or none.
    pub(crate) fn set_claim(&mut self, claim: Option<(usize, usize)>) {
        self.claim = claim;
    }

    /// **Give back the whole pages that touch words `[lo, hi)` of the
    /// arena and that no live span and no open claim touches**: called
    /// once those words stop being used, so each page handed is one that
    /// just became wholly free. A page partly outside the arena is never
    /// handed; it is the allocator's neighbour's too. Off the per-byte
    /// path: once per freed span, with one call to the embedder for each
    /// run of pages between what is still live.
    #[cold]
    #[inline(never)]
    pub(crate) fn release_free(&mut self, lo: usize, hi: usize) {
        let Some(r) = self.release else {
            return;
        };
        let page = r.page();
        let px = core::mem::size_of::<Pixel>();
        let len = core::mem::size_of_val(self.pixels);
        // Byte `lead + k * page` of the arena starts a page.
        let lead = self.pixels.as_ptr().cast::<u8>().align_offset(page);
        if lead >= len || hi <= lo {
            return;
        }
        let top = lead + (len - lead) / page * page;
        let down = |b: usize| match b < lead {
            true => 0,
            false => lead + (b - lead) / page * page,
        };
        let up = |b: usize| match b <= lead {
            true => lead,
            false => lead + (b - lead).div_ceil(page) * page,
        };
        let first = down(lo * px).max(lead);
        let last = up(hi * px).min(top);
        let mut at = first;
        while at < last {
            // What is still in use, each rounded out to its pages: the one
            // overlapping `[at, last)` that starts lowest.
            let next = self
                .slots
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| (s.start(), s.end()))
                .chain(self.claim)
                // A claim that has written nothing keeps no page.
                .filter(|&(s, e)| e > s)
                .map(|(s, e)| (down(s * px), up(e * px)))
                .filter(|&(s, e)| e > at && s < last)
                .min_by_key(|&(s, _)| s);
            let to = next.map_or(last, |(s, _)| s);
            if to > at {
                if let Some(span) = self.pixels.as_mut_bytes().get_mut(at..to) {
                    self.bytes_released += r.release(span);
                }
            }
            at = match next {
                Some((_, e)) => e.max(at),
                None => last,
            };
        }
    }

    /// **Give the store a kitty query probe** ([`KITTY_PROBE`] pixels,
    /// [`ImageBudget::probe`]): caller memory beside the arena, never counted
    /// against it, never shown, never placed. Without one every query
    /// decodes in the arena.
    pub fn with_probe(mut self, probe: &'b mut [Pixel]) -> ImageStore<'b> {
        self.probe = probe;
        self
    }

    /// **Reserve the probe for a `width` x `height` query**: an id that
    /// [`ImageStore::decoding_mut`] lends the probe's first `width * height`
    /// pixels under, [`ImageStore::size_of`] sizes and [`ImageStore::free`]
    /// releases. It takes no slot, moves no epoch and frees nothing: the
    /// store is as it was once the query is answered. `None` if the query
    /// is larger than the probe or the probe is taken.
    pub fn reserve_probe(&mut self, width: ImagePx, height: ImagePx) -> Option<ImageId> {
        let area = width.index().checked_mul(height.index())?;
        if area == 0 || area > self.probe.len() || self.probe_size.is_some() {
            return None;
        }
        self.probe_size = Some((width, height));
        Some(ImageId::PROBE)
    }

    /// Widen `screen`'s reach to hold a placement anchored at `line` whose
    /// last shown row ends before `ends`.
    fn widen(&mut self, screen: ImageScreen, line: LineIdx, ends: LineIdx) {
        let r = &mut self.reach[screen.slot()];
        *r = Some(match *r {
            None => Reach {
                first: line,
                last: line,
                ends,
            },
            Some(Reach {
                first,
                last,
                ends: e,
            }) => Reach {
                first: first.min(line),
                last: last.max(line),
                ends: e.min(ends),
            },
        });
    }

    /// Recompute `screen`'s reach from its live placements, exactly.
    fn rescan(&mut self, screen: ImageScreen) {
        self.reach[screen.slot()] = None;
        for i in 0..self.live {
            let p = self.placements[i];
            if !p.is_empty() && p.screen == screen {
                self.widen(screen, p.line, p.line.plus(self.rows_over(p)));
            }
        }
    }

    /// **The rows placement `p` is drawn over, from its anchor down**: a
    /// kitty placement's shown rows ([`KittyPlace::shown`]), and a
    /// Sixel's or an embedder's `ceil(h / cell_h)` at the cell height
    /// [`ImageStore::set_cell_height`] last gave, the rows text written
    /// over it counts ([`ImageStore::overwrite`]); one while no height
    /// was given.
    fn rows_over(&self, p: PlacementSlot) -> Rows {
        let ch = self.cell_h.index();
        match p.image.index().and_then(|i| self.slots.get(i)) {
            Some(img)
                if matches!(
                    img.owner,
                    ImageOwner::Local | ImageOwner::Regis | ImageOwner::Iterm
                ) && ch != 0 =>
            {
                Rows::of_count(img.height.index().div_ceil(ch).max(1))
            }
            _ => p.kitty.shown(),
        }
    }

    /// Whether placement `p` shows a kitty image.
    fn is_kitty(&self, p: PlacementSlot) -> bool {
        p.image
            .index()
            .and_then(|i| self.slots.get(i))
            .is_some_and(|i| matches!(i.owner, ImageOwner::Kitty(..)))
    }

    /// **Tell the store the cell height in device pixels**, which sizes
    /// the rows a Sixel's or an embedder's image is drawn over
    /// ([`ImageStore::rows_over`]). Each screen's reach is recounted, so
    /// a taller cell, fewer rows, is seen by the next
    /// [`ImageStore::expire`]. An embedder setting, which `RIS` keeps.
    pub fn set_cell_height(&mut self, h: ImagePx) {
        self.cell_h = h;
        self.rescan(ImageScreen::Primary);
        self.rescan(ImageScreen::Alternate);
    }

    /// The store's epoch: bumped on every `store`, every write to an
    /// image's pixels, `free`, `reset`, and every `unplace` that drops an
    /// image. A GPU texture cache keyed on it and the [`ImageId`] survives
    /// an image being freed and its slot reused.
    pub fn generation(&self) -> ImageGen {
        self.epoch
    }

    /// See [`ImagePlaced`].
    pub fn placed(&self) -> ImagePlaced {
        self.placings
    }
    /// **What the image path has done**: compositions, jumps, refused
    /// edits and evictions by cause ([`ImageTraffic`]), all zero without
    /// the `traffic` feature.
    #[cfg(feature = "traffic")]
    pub fn traffic(&self) -> ImageTraffic {
        self.traffic
    }

    /// **What the image path has done**: all zero, the `traffic` feature
    /// being off, which keeps no counts.
    #[cfg(not(feature = "traffic"))]
    pub fn traffic(&self) -> ImageTraffic {
        ImageTraffic::ZERO
    }

    /// `f` added to the counts ([`ImageTraffic::add`]).
    #[cfg(feature = "traffic")]
    #[inline(always)]
    fn traffic_add(&mut self, f: impl FnOnce(&mut ImageTraffic)) {
        self.traffic.add(f);
    }

    /// Nothing: the `traffic` feature is off, and `f` is not called.
    #[cfg(not(feature = "traffic"))]
    #[inline(always)]
    fn traffic_add(&mut self, _: impl FnOnce(&mut ImageTraffic)) {}

    /// **Whether image `id`, stored at `born`, still shows the pixels it
    /// showed at epoch `then`**: [`ImageSince::Gone`] if no image stored at
    /// `born` is held under `id` -- freed, still decoding, or its slot
    /// holding another image now, which `born` tells apart -- else
    /// [`ImageSince::Redrawn`] if its pixels were written at or after
    /// `then` (`ImageSlot::drawn`), and [`ImageSince::Same`] if not. Per
    /// image, where [`ImageStore::generation`] moves for every image's
    /// change. The frame an animation shows is not a write:
    /// [`ImageView::frame`] says which.
    pub fn since(&self, id: ImageId, born: ImageAge, then: ImageGen) -> ImageSince {
        let held = id
            .index()
            .and_then(|i| self.slots.get(i))
            .filter(|s| !s.is_empty() && s.state != ImageState::Decoding && s.born == born);
        match held {
            None => ImageSince::Gone,
            Some(s) if s.drawn.at_or_after(then, self.epoch) => ImageSince::Redrawn,
            Some(_) => ImageSince::Same,
        }
    }

    /// **The one move of the epoch**, naming the images whose pixels it
    /// wrote ([`Drew`]): a slot it stamps, the slots the caller stamped
    /// ([`ImageStore::drew`]), or none. Each stamp is the epoch before the
    /// move, so an image written after a renderer took the epoch reads as
    /// written since it ([`ImageStore::since`]).
    fn moved(&mut self, drew: Drew) {
        if let Drew::Slot(i) = drew {
            self.drew(i);
        }
        self.epoch = self.epoch.bumped();
    }

    /// Stamps slot `i`'s pixels written at the epoch now, before the move
    /// a write makes ([`Drew::Stamped`]).
    fn drew(&mut self, i: usize) {
        let now = self.epoch;
        if let Some(s) = self.slots.get_mut(i) {
            s.drawn = now;
        }
    }

    /// Reserve a `width` x `height` span and return its id and the slice to
    /// decode into. The caller paints the slice in place -- a [`SixelCanvas`]
    /// over it, or a memcpy of raw Kitty pixels -- so nothing is copied
    /// afterwards.
    ///
    /// **`alpha` is the decoder's mark** for what it writes: a format with no
    /// alpha, or one whose pixels are each opaque or clear, is
    /// [`ImageAlpha::OpaqueOrClear`]; one that may hold a partly transparent
    /// pixel is [`ImageAlpha::Partial`], or [`ImageAlpha::of`] the pixels
    /// once written. A `Partial` mark on opaque pixels costs a repaint of
    /// their rows each frame; an `OpaqueOrClear` mark on partial ones
    /// sends them through a renderer's opaque blit, which stores or draws
    /// each drawn pixel whole without blending it.
    ///
    /// **The slice holds whatever the arena held there**, the pixels of the
    /// last image freed from that span included: it is not cleared here, so a
    /// caller that writes every word (the memcpy) writes each once. A caller
    /// that leaves any word unwritten clears the slice first. A Sixel does not
    /// come through here: it decodes as it arrives into the gap it claimed
    /// ([`SixelStream`]), clearing each row as the image reaches it, because
    /// before `sixel_end` cleared its span a Sixel showed a freed preview
    /// through its unset bits.
    ///
    /// Refused, counted, and `None`, if the dimensions are zero, if no image
    /// slot is free, or if no gap in the arena holds the span. Never truncated:
    /// half an image is a wrong image.
    pub fn store(
        &mut self,
        width: ImagePx,
        height: ImagePx,
        alpha: ImageAlpha,
    ) -> Option<(ImageId, &mut [Pixel])> {
        let area = match width.index().checked_mul(height.index()) {
            Some(a) if a > 0 => a,
            _ => {
                self.refuse(ImageRefusal::Empty);
                return None;
            }
        };
        let at = self.lowest_gap(area);
        let id = self.store_at(at, width, height, alpha)?;
        let start = at?;
        Some((id, &mut self.pixels[start..start + area]))
    }

    /// Record a `width` x `height` image whose pixels are already at word
    /// `at` of the arena -- `None` when no gap held it. Refused and counted
    /// in [`ImageStore::store`]'s order: no free slot, then the arena, which
    /// is also what a span past the arena's end or over a live image is, so
    /// a caller that named a wrong offset gets a refusal rather than a
    /// corrupted image. `width * height` is not zero here.
    pub(crate) fn store_at(
        &mut self,
        at: Option<usize>,
        width: ImagePx,
        height: ImagePx,
        alpha: ImageAlpha,
    ) -> Option<ImageId> {
        self.store_span(at, width, height, alpha, Plane::None)
    }

    /// [`ImageStore::store_at`] for an image whose span holds `plane` after
    /// its pixels ([`Plane`]): the whole span, pixels and plane, is what
    /// must lie in the arena clear of every live image, or it is refused
    /// for the arena at the picture's size.
    pub(crate) fn store_span(
        &mut self,
        at: Option<usize>,
        width: ImagePx,
        height: ImagePx,
        alpha: ImageAlpha,
        plane: Plane,
    ) -> Option<ImageId> {
        let Some(slot) = self.free_slot() else {
            self.refuse(ImageRefusal::Slot);
            return None;
        };
        let area = width.index() * height.index();
        let span = at.and_then(|a| {
            let end = a.checked_add(area + plane.words(area))?;
            let offset = u32::try_from(a).ok()?;
            let clear = end <= self.pixels.len()
                && !self
                    .slots
                    .iter()
                    .any(|s| !s.is_empty() && a < s.end() && s.start() < end);
            clear.then_some(offset)
        });
        let Some(offset) = span else {
            self.refuse(ImageRefusal::Arena(width, height));
            return None;
        };
        self.stored = self.stored.next();
        self.slots[slot] = ImageSlot {
            offset,
            width,
            height,
            alpha,
            placements: Count::ZERO,
            owner: ImageOwner::Local,
            state: ImageState::Ready,
            born: self.stored,
            lit: None,
            ground: ImageGround::Clear,
            anim: frames::Frames::ONE,
            plane,
            drawn: ImageGen::ZERO,
        };
        self.moved(Drew::Slot(slot));
        self.tallest = self.tallest.max(height);
        Some(ImageId::from_index(slot))
    }

    /// **Recolour every picture that keeps its register numbers**
    /// ([`Plane::Registers`]): each pixel still drawn -- neither clear nor
    /// the background fill, so an erased one stays erased, and one drawn
    /// in a clear ink ([`Pixel::UNSAID`]) included -- whose register
    /// `colour` names a colour for takes it. What a shared register's new
    /// definition does to the pictures drawn with it, as a VT340's one
    /// colour map does: "you do not have to redraw an image to change its
    /// color" (`[[source: vt3xx-screen-control]]`, "Output Mapping"). A
    /// colour is opaque, so a pixel drawn stays drawn and its image's lit
    /// count, which counts a clear ink's pixel ([`Plane::lit`]), holds. The
    /// epoch moves when any pixel changed, so every renderer's copy is made
    /// again from the new pixels. Once a read in a
    /// terminal that finishes bodies with
    /// [`crate::SixelStream::finish_deferring`]
    /// ([`crate::SixelStream::recolour`]); once a body through
    /// [`crate::SixelStream::finish`]. A pass reads every such picture
    /// whole.
    pub(crate) fn recolour(&mut self, colour: impl Fn(u8) -> Option<Pixel>) {
        let mut changed = false;
        for i in 0..self.slots.len() {
            let s = self.slots[i];
            if s.is_empty() || s.plane != Plane::Registers {
                continue;
            }
            let (px, plane) = self.pixels[s.start()..s.end()].split_at_mut(s.area());
            let mut this = false;
            for (p, &r) in px.iter_mut().zip(plane.as_bytes()) {
                if *p == Pixel::CLEAR || *p == Pixel::FILL {
                    continue;
                }
                if let Some(c) = colour(r).filter(|c| c != p) {
                    *p = c;
                    this = true;
                }
            }
            if this {
                self.drew(i);
                changed = true;
            }
        }
        if changed {
            self.moved(Drew::Stamped);
        }
    }

    /// The register numbers of image `id`, a byte a pixel, row-major, when
    /// it keeps them, a Sixel drawn under shared registers; `None` for
    /// every other image.
    pub fn registers(&self, id: ImageId) -> Option<&[u8]> {
        let s = *self.slots.get(id.index()?)?;
        if s.is_empty() || s.plane != Plane::Registers {
            return None;
        }
        let at = s.start() + s.area();
        self.pixels[at..s.end()].as_bytes().get(..s.area())
    }

    /// **Reserve a `width` x `height` image for a decoder that writes it
    /// later**, as `owner`: recorded at once, so nothing else is stored over
    /// its span, and [`ImageState::Decoding`], so [`ImageStore::image`] does
    /// not show it until [`ImageStore::complete`]. Refused and counted as
    /// [`ImageStore::store`] refuses. The span holds whatever the arena held;
    /// [`ImageStore::decoding_mut`] lends it.
    pub fn reserve(
        &mut self,
        width: ImagePx,
        height: ImagePx,
        owner: ImageOwner,
    ) -> Option<ImageId> {
        let area = match width.index().checked_mul(height.index()) {
            Some(a) if a > 0 => a,
            _ => {
                self.refuse(ImageRefusal::Empty);
                return None;
            }
        };
        let at = self.lowest_gap(area);
        let id = self.store_at(at, width, height, ImageAlpha::OpaqueOrClear)?;
        let s = &mut self.slots[id.index()?];
        s.owner = owner;
        s.state = ImageState::Decoding;
        Some(id)
    }

    /// **Reserve a kitty image, deleting older ones to make space**:
    /// "When adding a new image, if the total size exceeds the quota, the
    /// terminal emulator should delete older images to make space for the
    /// new one", and "existing images without placements will be
    /// preferentially deleted" (`[[source: kitty-graphics]]`, "Image
    /// persistence and storage quotas" and "Deleting images"). While no
    /// slot is free or no gap holds `width` x `height`, a whole kitty image
    /// goes, each counted in `images_evicted`, in
    /// this order: the oldest with no placement,
    /// on screen or in the history, and once none is left the oldest with
    /// one, its placements with it, a virtual placement's hold included.
    /// Only if deleting every one of them would not make space does none
    /// go, and the reserve is refused and counted once, as
    /// [`ImageStore::reserve`] refuses. One still decoding, and a Sixel,
    /// an iTerm2 or an embedder image, are never deleted for space.
    pub fn reserve_evicting(
        &mut self,
        width: ImagePx,
        height: ImagePx,
        owner: ImageOwner,
    ) -> Option<ImageId> {
        self.reserve_keeping(width, height, owner, [ImageId::NONE; 2])
    }

    /// [`ImageStore::reserve_evicting`] deleting anything but `spare`: an
    /// animation frame's data, whose image must outlive it, as kitty spares
    /// the image a frame is added to (`[[source: kitty-graphics-c]]`
    /// `handle_animation_frame_load_command()`).
    pub fn reserve_sparing(
        &mut self,
        width: ImagePx,
        height: ImagePx,
        owner: ImageOwner,
        spare: ImageId,
    ) -> Option<ImageId> {
        self.reserve_keeping(width, height, owner, [spare, ImageId::NONE])
    }

    /// [`ImageStore::reserve_evicting`] deleting none of `keep`, nor any
    /// image a placement of one hangs under ([`ImageStore::quota_kept`]):
    /// the image a frame is added to, and the parent a new image is put
    /// against, which a delete of a parent would take with it.
    pub fn reserve_keeping(
        &mut self,
        width: ImagePx,
        height: ImagePx,
        owner: ImageOwner,
        keep: [ImageId; 2],
    ) -> Option<ImageId> {
        let area = width.index().saturating_mul(height.index());
        let fits = |st: &ImageStore, live: &dyn Fn(&ImageSlot) -> bool| {
            st.slots.iter().any(|s| !live(s)) && st.lowest_gap_among(area, live).is_some()
        };
        let taken = |s: &ImageSlot| !s.is_empty();
        if area > 0 && !fits(self, &taken) {
            if let Some(kept) = self.quota_kept(keep) {
                let spared = |s: &ImageSlot| kept.has(s.start());
                let evictable = |s: &ImageSlot| s.quota_evictable() && !spared(s);
                if fits(self, &|s| taken(s) && !evictable(s)) {
                    while !fits(self, &taken) {
                        let Some(old) = self.quota_victim(spared) else {
                            break;
                        };
                        let slot_free = self.slots.iter().any(|s| s.is_empty());
                        self.free(old);
                        self.images_evicted += 1;
                        self.traffic_add(|c| match slot_free {
                            true => c.evicted_arena.bump(),
                            false => c.evicted_slots.bump(),
                        });
                    }
                }
            }
        }
        self.reserve(width, height, owner)
    }

    /// **Whether a `width` x `height` image would be reserved as things
    /// stand**: a free slot, and a gap of the arena that holds it. What
    /// [`ImageStore::reserve_keeping`] tests before it deletes anything,
    /// asked without reserving, deleting or counting.
    pub fn fits(&self, width: ImagePx, height: ImagePx) -> bool {
        let area = width.index().saturating_mul(height.index());
        self.free_slot().is_some() && self.lowest_gap(area).is_some()
    }

    /// **The images the kitty quota must not delete for a command that
    /// needs `keep`**, by where their spans start: each of them, and every
    /// image a placement of one hangs under, up its chain of parents, and
    /// theirs in turn -- "If its parent is deleted, it is deleted as well.
    /// If the image that the relative placement is a placement of, has no
    /// more placements, the image is deleted as well" (`[[source:
    /// kitty-graphics]]`, "Relative placements"), so deleting one for space
    /// would take the image the command works on with it. A chain that
    /// ends at a virtual placement, which the kitty stream keeps, keeps
    /// every image a virtual placement holds. `None`, and nothing deleted,
    /// when more than [`QUOTA_KEPT`] images would be kept.
    fn quota_kept(&self, keep: [ImageId; 2]) -> Option<QuotaKept> {
        let mut k = QuotaKept {
            starts: [0; QUOTA_KEPT],
            n: 0,
        };
        let mut images = [ImageId::NONE; QUOTA_KEPT];
        let live_slot = |id: ImageId| {
            id.index()
                .and_then(|i| self.slots.get(i))
                .filter(|s| !s.is_empty())
        };
        let push = |k: &mut QuotaKept, images: &mut [ImageId; QUOTA_KEPT], id: ImageId| {
            let Some(s) = live_slot(id) else {
                return Some(());
            };
            if k.has(s.start()) {
                return Some(());
            }
            let n = k.n;
            *k.starts.get_mut(n)? = s.start();
            images[n] = id;
            k.n += 1;
            Some(())
        };
        for id in keep {
            push(&mut k, &mut images, id)?;
        }
        let mut held = HeldKept::No;
        let mut next = 0;
        while next < k.n {
            let img = images[next];
            next += 1;
            for p in 0..self.live {
                let s = self.placements[p];
                if s.is_empty() || s.image != img {
                    continue;
                }
                let mut link = s.kitty.parent;
                for _ in 0..KITTY_PARENT_DEPTH {
                    match link.on {
                        ParentOn::Nothing => break,
                        ParentOn::Virtual => {
                            held = HeldKept::Yes;
                            break;
                        }
                        ParentOn::Screen => {
                            let Some(q) = pid_index(link.slot)
                                .and_then(|q| self.placements.get(q))
                                .filter(|q| !q.is_empty() && q.serial == link.serial)
                            else {
                                break;
                            };
                            push(&mut k, &mut images, q.image)?;
                            link = q.kitty.parent;
                        }
                    }
                }
            }
        }
        if held == HeldKept::Yes {
            for i in 0..self.slots.len() {
                let s = self.slots[i];
                let shown = self.placements[..self.live]
                    .iter()
                    .filter(|p| !p.is_empty() && p.image.index() == Some(i))
                    .count();
                if !s.is_empty() && s.placements.index() > shown {
                    push(&mut k, &mut images, ImageId::from_index(i))?;
                }
            }
        }
        Some(k)
    }

    /// **The kitty image the quota deletes next**, of those `spared` does
    /// not keep: the oldest with no placement, and only once none is left
    /// the oldest with one -- "existing images without placements will be
    /// preferentially deleted", and "the terminal emulator should delete
    /// older images to make space for the new one" (`[[source:
    /// kitty-graphics]]`). Oldest by when it was stored ([`ImageAge`]),
    /// where kitty orders by when it was last added or put
    /// (`apply_storage_quota()`, `atime`, `[[source: kitty-graphics-c]]`),
    /// so an image placed again late goes earlier here than there; and
    /// one at a time until the new image fits, where kitty first deletes
    /// every image with no placement.
    pub(crate) fn quota_victim(&self, spared: impl Fn(&ImageSlot) -> bool) -> Option<ImageId> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.quota_evictable() && !spared(s))
            .min_by_key(|(_, s)| (s.placements.index() > 0, s.born))
            .map(|(i, _)| ImageId::from_index(i))
    }

    /// **Mark a stored image an iTerm2 picture** ([`ImageOwner::Iterm`]),
    /// which text clears a cell at a time.
    pub fn set_iterm(&mut self, id: ImageId) {
        if let Some(s) = id.index().and_then(|i| self.slots.get_mut(i)) {
            if !s.is_empty() {
                s.owner = ImageOwner::Iterm;
            }
        }
    }

    /// **Store `src` resampled to a `w` by `h` image**, the first `w` of
    /// `full_w` drawn columns -- a picture drawn `full_w` by `h` device
    /// pixels and cut at the screen's edge -- each pixel the source pixel
    /// under its centre, [`ImageDraw::nearest`], the filter every drawing
    /// path samples with, so a picture resampled here draws as one scaled
    /// at draw time would. An animation is resampled frame by frame into a
    /// picture of rectangles (`ImageStore::rects_from`), its timing and
    /// state with it. Refused and counted as [`ImageStore::store`] refuses;
    /// `src` is left as it was.
    pub fn store_resampled(
        &mut self,
        src: ImageId,
        w: ImagePx,
        h: ImagePx,
        full_w: u32,
    ) -> Option<ImageId> {
        let (sw, sh) = self.size_of(src)?;
        let si = src.index()?;
        let s = *self.slots.get(si)?;
        let (sw, sh) = (u32::from(sw.raw()), u32::from(sh.raw()));
        let dh = u32::from(h.raw());
        let near = |x: usize, y: usize| {
            let sy = ImageDraw::nearest(u32::try_from(y).unwrap_or(0), dh, 0, sh) as usize;
            let sx = ImageDraw::nearest(u32::try_from(x).unwrap_or(0), full_w, 0, sw) as usize;
            sy * sw as usize + sx
        };
        if s.anim.animated() {
            let id = self.rects_from(si, w, h, |from, x, y| from[near(x, y)])?;
            self.time_as(si, id.index()?);
            return Some(id);
        }
        let id = self.store(w, h, ImageAlpha::OpaqueOrClear)?.0;
        let to = self.slots.get(id.index()?)?.start();
        let from = s.start();
        let (w, h) = (w.index(), h.index());
        for y in 0..h {
            for x in 0..w {
                self.pixels[to + y * w + x] = self.pixels[from + near(x, y)];
            }
        }
        Some(id)
    }

    /// The words of an image still being decoded, to write in place
    /// ([`DecodingWords`]); `None` once it is complete or if `id` names
    /// none.
    pub fn decoding_mut(&mut self, id: ImageId) -> Option<DecodingWords<'_>> {
        if id == ImageId::PROBE {
            let (w, h) = self.probe_size?;
            return self
                .probe
                .get_mut(..w.index() * h.index())
                .map(DecodingWords::lend);
        }
        let s = *self.slots.get(id.index()?)?;
        match !s.is_empty() && s.state == ImageState::Decoding {
            true => Some(DecodingWords::lend(
                &mut self.pixels[s.start()..s.start() + s.area()],
            )),
            false => None,
        }
    }

    /// **Mark an image's pixels complete, with the mark they earn**: a
    /// decoding image starts showing, and an embedder's image is held to its
    /// pixels rather than its caller's word. The epoch moves, so a texture
    /// cache keyed on it uploads the pixels now there.
    pub fn complete(&mut self, id: ImageId, alpha: ImageAlpha) {
        // The probe is never shown, so completing it changes nothing.
        let Some(i) = id.index() else {
            return;
        };
        let Some(s) = self.slots.get_mut(i) else {
            return;
        };
        if s.is_empty() {
            return;
        }
        s.state = ImageState::Ready;
        s.alpha = alpha;
        self.moved(Drew::Slot(i));
    }

    /// The size of a live image, decoding or not.
    pub fn size_of(&self, id: ImageId) -> Option<(ImagePx, ImagePx)> {
        if id == ImageId::PROBE {
            return self.probe_size;
        }
        let s = *self.slots.get(id.index()?)?;
        (!s.is_empty()).then_some((s.width, s.height))
    }

    /// **When a live image was stored** ([`ImageAge`]): of two, the one
    /// stored later has the higher. What orders two placements that tie on
    /// `z` and on the client's id. kitty orders every tie on `z` by the
    /// internal id it gives each image in the order they are made
    /// (`[[source: kitty-graphics-c]]`, the render sort's `lt`); baud orders
    /// by the client's id first, as the text says, and by this only where
    /// the ids tie.
    pub fn born(&self, id: ImageId) -> Option<ImageAge> {
        let s = *self.slots.get(id.index()?)?;
        (!s.is_empty()).then_some(s.born)
    }

    /// The live image a kitty id names on `screen`
    /// ([`ImageOwner::Kitty`]): what a command sent there names.
    pub fn kitty_image_on(&self, screen: ImageScreen, id: KittyId) -> Option<ImageId> {
        if id.is_none() {
            return None;
        }
        self.slots
            .iter()
            .position(|s| {
                !s.is_empty()
                    && matches!(s.owner, ImageOwner::Kitty(on, i, _) if on == screen && i == id)
            })
            .map(ImageId::from_index)
    }

    /// The live image a kitty id names on either screen, the primary's
    /// first: for a reader that sent the id on one screen alone.
    pub fn kitty_image(&self, id: KittyId) -> Option<ImageId> {
        self.kitty_image_on(ImageScreen::Primary, id)
            .or_else(|| self.kitty_image_on(ImageScreen::Alternate, id))
    }

    /// The newest live image a kitty number names on `screen`.
    pub fn kitty_newest_on(&self, screen: ImageScreen, number: KittyNumber) -> Option<ImageId> {
        self.newest_named(Some(screen), number)
    }

    /// The newest live image a kitty number names on either screen: for a
    /// reader that sent the number on one screen alone.
    pub fn kitty_newest(&self, number: KittyNumber) -> Option<ImageId> {
        self.newest_named(None, number)
    }

    /// The newest live image `number` names, on `screen` or with none on
    /// either.
    fn newest_named(&self, screen: Option<ImageScreen>, number: KittyNumber) -> Option<ImageId> {
        if number.is_none() {
            return None;
        }
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                !s.is_empty()
                    && matches!(s.owner, ImageOwner::Kitty(on, _, n)
                        if n == number && screen.is_none_or(|w| w == on))
            })
            .max_by_key(|(_, s)| s.born)
            .map(|(i, _)| ImageId::from_index(i))
    }

    /// The kitty id and number of a live image; `None` for one no kitty
    /// transmission stored.
    pub fn kitty_names(&self, id: ImageId) -> Option<(KittyId, KittyNumber)> {
        let s = *self.slots.get(id.index()?)?;
        match (s.is_empty(), s.owner) {
            (false, ImageOwner::Kitty(_, i, n)) => Some((i, n)),
            _ => None,
        }
    }

    /// The screen whose names a live kitty image is in; `None` for one no
    /// kitty transmission stored.
    pub fn kitty_screen(&self, id: ImageId) -> Option<ImageScreen> {
        let s = *self.slots.get(id.index()?)?;
        match (s.is_empty(), s.owner) {
            (false, ImageOwner::Kitty(on, _, _)) => Some(on),
            _ => None,
        }
    }

    /// **Place a kitty image**, replacing the placement of the same image
    /// with the same non-zero placement id: "If you send two placements with
    /// the same image id and placement id the second one will replace the
    /// first" (`[[source: kitty-graphics]]`, "Display images on screen"). The
    /// old one goes first, so the image is not freed between them.
    pub fn place_kitty(
        &mut self,
        id: ImageId,
        screen: ImageScreen,
        line: LineIdx,
        col: Col,
        z: ZIndex,
        place: KittyPlace,
    ) -> PlacementId {
        // The replaced placement's children stay its children: "When the
        // parent placement moves, the relative placement moves along with
        // it", and a replacement is the parent moving, as kitty updates
        // the one ref in place (`[[source: kitty-graphics-c]]`
        // `handle_put_command`).
        let mut old = None;
        if let Some(p) = self.find_kitty(id, place.id) {
            old = Some((p, self.placements[p].serial));
            self.vacate(p);
            if let Some(s) = id.index().and_then(|i| self.slots.get_mut(i)) {
                s.placements = Count::of(s.placements.index().saturating_sub(1));
            }
        }
        let pid = self.place(id, screen, line, col, z);
        if let Some(p) = pid_index(pid) {
            self.placements[p].kitty = place;
            if !place.id.is_none() {
                self.index_insert(p);
            }
            if place.parent.is_relative() {
                self.relatives += 1;
            }
            // The one ref keeps its age too: kitty's keeps its
            // `internal_id`, so the oldest of an image's placements is
            // still the one made first.
            if let Some((_, serial)) = old {
                self.placements[p].serial = serial;
            }
            if let (Some((from, serial)), true) = (old, self.relatives > 0) {
                let to = PlacementId::from_index(p);
                for q in 0..self.live {
                    let k = &mut self.placements[q].kitty.parent;
                    if k.on == ParentOn::Screen
                        && pid_index(k.slot) == Some(from)
                        && k.serial == serial
                    {
                        k.slot = to;
                    }
                }
                self.settle_relatives();
            }
        }
        // The old one went and none came: its children go with it.
        if pid.is_none() && old.is_some() {
            self.trim();
        }
        pid
    }

    /// **Delete the kitty placement of `image` with placement id `pid`**,
    /// found by the pair, and the image with it as
    /// [`ImageStore::kitty_delete`] would: a delete with `i` and `p`, or
    /// `I` and `p`, takes "only the placement with the specified image id
    /// and placement id" (`[[source: kitty-graphics]]`, "Deleting
    /// images"). Returns how many placements went, one or none.
    pub fn kitty_delete_placement(
        &mut self,
        free: KittyFree,
        image: ImageId,
        pid: KittyPlacement,
    ) -> usize {
        let Some(p) = self.find_kitty(image, pid) else {
            return 0;
        };
        let Some(i) = image.index() else {
            return 0;
        };
        self.vacate(p);
        self.drop_ref(i, free);
        self.trim();
        1
    }

    /// One placement of image `i` gone: its count lowered, and the image
    /// freed with its last as `free` or its namelessness says, kitty's
    /// `filter_refs` (`[[source: kitty-graphics-c]]`).
    fn drop_ref(&mut self, i: usize, free: KittyFree) {
        let s = &mut self.slots[i];
        s.placements = Count::of(s.placements.index().saturating_sub(1));
        if s.placements.index() == 0 && (free == KittyFree::Data || s.goes_with_placements()) {
            self.forget(i);
            self.images_dropped += 1;
            self.moved(Drew::Freed);
        }
    }

    /// The index entry a kitty placement's pair starts its probe at: the
    /// high bits of a multiplicative hash of the image and placement ids,
    /// as `StyleId::bucket` takes them, since a client's
    /// ids run in sequence and low bits would collide them.
    fn bucket(&self, image: ImageId, pid: KittyPlacement) -> usize {
        let key = u64::from(image.0) << 32 | u64::from(pid.raw());
        let bits = self.index_mask.count_ones();
        match bits {
            0 => 0,
            b => usize::try_from(key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - b)).unwrap_or(0),
        }
    }

    /// The pair a placement slot is indexed by.
    fn key_of(&self, p: usize) -> (ImageId, KittyPlacement) {
        let s = &self.placements[p];
        (s.image, s.kitty.id)
    }

    /// **The slot of the kitty placement of `image` with id `pid`**, from
    /// the index: the probe from the pair's bucket ends at it or at an
    /// empty entry, each entry examined counted in
    /// [`ImageStore::key_probes`]. `None` for a placement id of none,
    /// which names no placement.
    fn find_kitty(&mut self, image: ImageId, pid: KittyPlacement) -> Option<usize> {
        if pid.is_none() || self.index_mask == 0 {
            return None;
        }
        let mut j = self.bucket(image, pid);
        // Bounded by the index, which is never more than half full: the
        // probe meets an empty entry long before the bound.
        for _ in 0..=self.index_mask {
            self.key_probes += 1;
            let p = pid_index(self.index[j])?;
            if self.key_of(p) == (image, pid) {
                return Some(p);
            }
            j = (j + 1) & self.index_mask;
        }
        None
    }

    /// Index slot `p`, a kitty placement with a placement id that no other
    /// live placement of its image has.
    fn index_insert(&mut self, p: usize) {
        let (image, pid) = self.key_of(p);
        let mut j = self.bucket(image, pid);
        for _ in 0..=self.index_mask {
            if self.index[j].is_none() {
                self.index[j] = PlacementId::from_index(p);
                return;
            }
            j = (j + 1) & self.index_mask;
        }
    }

    /// **Take slot `p` out of the index** while it still holds its pair,
    /// shifting back each entry after it that its probe passed through, so
    /// every remaining probe still ends where it did.
    fn index_remove(&mut self, p: usize) {
        let (image, pid) = self.key_of(p);
        if pid.is_none() || self.index_mask == 0 {
            return;
        }
        let me = PlacementId::from_index(p);
        let mask = self.index_mask;
        let mut hole = self.bucket(image, pid);
        let mut seen = 0;
        while self.index[hole] != me {
            if self.index[hole].is_none() || seen == mask {
                return;
            }
            hole = (hole + 1) & mask;
            seen += 1;
        }
        let mut k = hole;
        for _ in 0..mask {
            k = (k + 1) & mask;
            let Some(q) = pid_index(self.index[k]) else {
                break;
            };
            let (qi, qp) = self.key_of(q);
            let home = self.bucket(qi, qp);
            // It stays unless its home is no nearer `k` than the hole is.
            if (k.wrapping_sub(home) & mask) >= (k.wrapping_sub(hole) & mask) {
                self.index[hole] = self.index[k];
                hole = k;
            }
        }
        self.index[hole] = PlacementId::NONE;
    }

    /// **Delete the kitty placements `hit` picks**, and with them each
    /// image they leave with no placement that `free` or its namelessness
    /// says goes -- kitty's `filter_refs` (`[[source: kitty-graphics-c]]`):
    /// an image is freed only if a placement of it matched. `hit` sees the
    /// placement and its image's kitty names, and only the images
    /// `screen` names ([`ImageOwner::Kitty`]) are looked at. Returns how
    /// many placements went. Sixel and embedder placements are never
    /// touched: the delete command names kitty images alone.
    pub fn kitty_delete(
        &mut self,
        screen: ImageScreen,
        free: KittyFree,
        hit: impl Fn(&PlacementSlot, KittyId, KittyNumber) -> bool,
    ) -> usize {
        self.delete_shown(screen, free, |_, s| Some(*s), hit)
    }

    /// **[`ImageStore::kitty_delete`] by a place on the screen**: `hit`
    /// sees each placement where it is drawn, so a relative placement
    /// under a virtual parent is tested at `drawn`'s cell for that parent
    /// (its serial) plus the offsets down its chain -- "Delete all
    /// placements that intersect a specific cell" (`[[source:
    /// kitty-graphics]]`, "Deleting images") -- and with no cell, drawn
    /// nowhere, is not hit.
    pub fn kitty_delete_drawn(
        &mut self,
        screen: ImageScreen,
        free: KittyFree,
        drawn: impl Fn(PlaceSerial) -> Option<(LineIdx, Col)>,
        hit: impl Fn(&PlacementSlot, KittyId, KittyNumber) -> bool,
    ) -> usize {
        self.delete_shown(screen, free, |st, s| st.drawn_slot(s, &drawn), hit)
    }

    /// Placement `s` where it is drawn: itself, or under a virtual parent
    /// at `drawn`'s cell plus the offsets, clamped as
    /// [`ImageStore::kitty_anchor`] clamps; `None` when it is drawn
    /// nowhere.
    fn drawn_slot(
        &self,
        s: &PlacementSlot,
        drawn: &impl Fn(PlaceSerial) -> Option<(LineIdx, Col)>,
    ) -> Option<PlacementSlot> {
        if !s.kitty.parent.is_relative() {
            return Some(*s);
        }
        let KittyRoot::Virtual { serial, h, v } = self.kitty_root_of(s.kitty.parent) else {
            return Some(*s);
        };
        let (line, col) = drawn(serial)?;
        let ((c, oc), (l, ol)) = (hang(col.index() as i64 + h), hang(line.value() as i64 + v));
        let mut t = *s;
        t.line = LineIdx::of(l as u64);
        t.col = Col(c);
        t.kitty.over_cols = Cols(oc);
        t.kitty.over_rows = Rows::of_count(ol);
        Some(t)
    }

    /// [`ImageStore::kitty_delete`]'s work, `shown` placing each
    /// placement where `hit` tests it.
    fn delete_shown(
        &mut self,
        screen: ImageScreen,
        free: KittyFree,
        shown: impl Fn(&Self, &PlacementSlot) -> Option<PlacementSlot>,
        hit: impl Fn(&PlacementSlot, KittyId, KittyNumber) -> bool,
    ) -> usize {
        let mut n = 0;
        for p in 0..self.live {
            let slot = self.placements[p];
            if slot.is_empty() {
                continue;
            }
            let Some(i) = slot.image.index() else {
                continue;
            };
            let ImageOwner::Kitty(on, kid, num) = self.slots[i].owner else {
                continue;
            };
            if on != screen {
                continue;
            }
            if !shown(self, &slot).is_some_and(|s| hit(&s, kid, num)) {
                continue;
            }
            self.vacate(p);
            n += 1;
            self.drop_ref(i, free);
        }
        self.trim();
        n
    }

    /// **Hold a reference on a live image without a placement on screen**:
    /// a kitty virtual placement (`U=1`), which is kept in the kitty
    /// stream's own table, counts as a placement of its image so the quota
    /// does not delete an image placeholders show, and an uppercase delete
    /// frees it only when it was the last. `false` when `id` names no live
    /// image.
    pub fn hold(&mut self, id: ImageId) -> bool {
        match id.index().and_then(|i| self.slots.get_mut(i)) {
            Some(s) if !s.is_empty() => {
                s.placements = Count::of(s.placements.index() + 1);
                true
            }
            _ => false,
        }
    }

    /// **Let go of a reference [`ImageStore::hold`] took**, freeing the
    /// image when it was its last and `free` or its namelessness says it
    /// goes, as [`ImageStore::kitty_delete`] frees one.
    pub fn release(&mut self, id: ImageId, free: KittyFree) {
        let Some(i) = id.index() else {
            return;
        };
        let Some(s) = self.slots.get_mut(i) else {
            return;
        };
        if s.is_empty() {
            return;
        }
        s.placements = Count::of(s.placements.index().saturating_sub(1));
        if s.placements.index() == 0 && (free == KittyFree::Data || s.goes_with_placements()) {
            // Through `forget`, the one place a slot is emptied, so its
            // pages go back as every other free's do.
            self.forget(i);
            self.images_dropped += 1;
            self.moved(Drew::Freed);
        }
    }

    /// **The serial the last placement made took**, none before the first:
    /// two reads of it differ when a placement was made between them, a
    /// virtual one or a kitty replacement included, so an embedder can ask
    /// whether the bytes it fed drew an image. It never goes back, but past
    /// `u32::MAX` placements, where it wraps: a reset leaves it, so a
    /// reset and as many placements as were made before it cannot bring
    /// it back to a value read before them.
    pub fn last_serial(&self) -> PlaceSerial {
        self.serial
    }

    /// The serial the next placement made takes: [`ImageStore::place`]'s,
    /// and a virtual placement's, which the kitty stream keeps in its own
    /// table, so one clock orders both.
    pub fn take_serial(&mut self) -> PlaceSerial {
        self.serial = self.serial.next();
        self.serial
    }

    /// **The placement of `image` on `screen` a relative placement names as
    /// its parent**, with its serial: the one with placement id `pid`, or
    /// with none the oldest live one (kitty takes the first of its map,
    /// `[[source: kitty-graphics-c]]` `handle_put_command`, and the text
    /// names no rule). `None` when it has none there.
    pub fn kitty_parent_slot(
        &mut self,
        image: ImageId,
        pid: KittyPlacement,
        screen: ImageScreen,
    ) -> Option<(PlacementId, PlaceSerial)> {
        let p = match pid.is_none() {
            false => self.find_kitty(image, pid)?,
            true => (0..self.live)
                .filter(|&p| {
                    let s = &self.placements[p];
                    !s.is_empty() && s.image == image && s.screen == screen
                })
                .min_by_key(|&p| self.placements[p].serial)?,
        };
        let s = &self.placements[p];
        (s.screen == screen).then_some((PlacementId::from_index(p), s.serial))
    }

    /// **Whether a placement may take `parent`**, replacing the placement
    /// in slot `replacing` if any: refused when the chain upward from the
    /// parent reaches the placement being replaced -- "Terminals are
    /// required to reject the creation of a relative placement that would
    /// create a cycle" -- or holds more than [`KITTY_PARENT_DEPTH`]
    /// parents, kitty's outcome (`[[source: kitty-graphics-c]]`
    /// `has_good_ancestry`, which tests the cycle before the depth at each
    /// step): a loop met within the bound is ECYCLE, and one longer than
    /// the bound ETOODEEP, as there. A virtual parent ends the chain: it
    /// has none.
    pub fn kitty_link_check(
        &self,
        parent: KittyParent,
        replacing: Option<PlacementId>,
    ) -> Result<(), LinkRefusal> {
        let replacing = replacing.and_then(pid_index);
        let mut link = parent;
        for _ in 0..KITTY_PARENT_DEPTH {
            let Some(p) = (link.on == ParentOn::Screen)
                .then(|| pid_index(link.slot))
                .flatten()
            else {
                return Ok(());
            };
            if Some(p) == replacing {
                return Err(LinkRefusal::Cycle);
            }
            match self.placements.get(p) {
                Some(s) if !s.is_empty() && s.serial == link.serial => link = s.kitty.parent,
                _ => return Ok(()),
            }
            if !link.is_relative() {
                return Ok(());
            }
        }
        Err(LinkRefusal::TooDeep)
    }

    /// The slot of the kitty placement of `image` with placement id `pid`,
    /// a placement a put of the same pair replaces.
    pub fn kitty_slot(&mut self, image: ImageId, pid: KittyPlacement) -> Option<PlacementId> {
        self.find_kitty(image, pid).map(PlacementId::from_index)
    }

    /// **Where the chain of parents above `link` ends**, and the cells the
    /// offsets along it sum to: "The origin is the top left cell of the
    /// parent placement", each link adding its `H` and `V`.
    pub fn kitty_root_of(&self, mut link: KittyParent) -> KittyRoot {
        let (mut h, mut v) = (0i64, 0i64);
        for _ in 0..KITTY_PARENT_DEPTH {
            h += i64::from(link.h);
            v += i64::from(link.v);
            match link.on {
                ParentOn::Nothing => return KittyRoot::Broken,
                ParentOn::Virtual => {
                    return KittyRoot::Virtual {
                        serial: link.serial,
                        h,
                        v,
                    };
                }
                ParentOn::Screen => {
                    let Some(p) = pid_index(link.slot) else {
                        return KittyRoot::Broken;
                    };
                    match self.placements.get(p) {
                        Some(s) if !s.is_empty() && s.serial == link.serial => {
                            if !s.kitty.parent.is_relative() {
                                return KittyRoot::Screen { slot: p, h, v };
                            }
                            link = s.kitty.parent;
                        }
                        _ => return KittyRoot::Broken,
                    }
                }
            }
        }
        KittyRoot::Broken
    }

    /// Where placement `pid`'s chain of parents ends: what a renderer
    /// places a relative placement under a virtual parent by.
    pub fn kitty_root(&self, pid: PlacementId) -> KittyRoot {
        match pid_index(pid).and_then(|p| self.placements.get(p)) {
            Some(s) if s.kitty.parent.is_relative() => self.kitty_root_of(s.kitty.parent),
            _ => KittyRoot::Broken,
        }
    }

    /// **The cell a placement against `link` is anchored at**: its root's
    /// screen, line and column plus the offsets, the line and column
    /// clamped at zero and what was clamped kept to draw by
    /// ([`KittyPlace::over_cols`]). `None` under a virtual parent, which
    /// only the drawing places, or for a broken chain.
    pub fn kitty_anchor(
        &self,
        link: KittyParent,
    ) -> Option<(ImageScreen, LineIdx, Col, Cols, Rows)> {
        let KittyRoot::Screen { slot, h, v } = self.kitty_root_of(link) else {
            return None;
        };
        let r = &self.placements[slot];
        let col = r.col.index() as i64 - r.kitty.over_cols.index() as i64 + h;
        let line = r.line.value() as i64 - r.kitty.over_rows.index() as i64 + v;
        let ((c, oc), (l, ol)) = (hang(col), hang(line));
        Some((
            r.screen,
            LineIdx::of(l as u64),
            Col(c),
            Cols(oc),
            Rows::of_count(ol),
        ))
    }

    /// **Every relative placement under a placement on screen moved with
    /// it**: re-anchored at its root's cell plus the offsets, after
    /// anything that moves placements -- a margin scroll, a shift, a
    /// reflow. A placement moved by the same rows as its parent is where
    /// it was.
    fn settle_relatives(&mut self) {
        if self.relatives == 0 {
            return;
        }
        for q in 0..self.live {
            let s = self.placements[q];
            if s.is_empty() || !s.kitty.parent.is_relative() {
                continue;
            }
            if let Some((screen, line, col, oc, ol)) = self.kitty_anchor(s.kitty.parent) {
                if s.screen != screen {
                    self.placed_on[s.screen.slot()] -= 1;
                    self.placed_on[screen.slot()] += 1;
                }
                let t = &mut self.placements[q];
                t.screen = screen;
                t.line = line;
                t.col = col;
                t.kitty.over_cols = oc;
                t.kitty.over_rows = ol;
                self.widen(screen, line, line.plus(Rows::of_count(1)));
            }
        }
    }

    /// **The relative placements whose parent is gone go too**, and their
    /// own, down every chain: "If its parent is deleted, it is deleted as
    /// well. If the image that the relative placement is a placement of,
    /// has no more placements, the image is deleted as well"
    /// (`[[source: kitty-graphics]]`, "Relative placements"), whatever its
    /// id, as kitty's `grman_update_layers` removes it
    /// (`[[source: kitty-graphics-c]]`). A pass a level, so a chain of
    /// [`KITTY_PARENT_DEPTH`] goes in as many passes. A virtual parent is
    /// the kitty stream's, which says when one goes
    /// ([`ImageStore::kitty_orphan_virtual`]).
    fn sweep_orphans(&mut self) {
        loop {
            let mut gone = 0;
            for q in 0..self.live {
                let s = self.placements[q];
                if s.is_empty()
                    || s.kitty.parent.on != ParentOn::Screen
                    || self.kitty_root_of(s.kitty.parent) != KittyRoot::Broken
                {
                    continue;
                }
                self.drop_relative(q);
                gone += 1;
            }
            if gone == 0 {
                return;
            }
        }
    }

    /// Placement `q`, a relative one, gone, and its image with its last
    /// placement.
    fn drop_relative(&mut self, q: usize) {
        let image = self.placements[q].image;
        self.vacate(q);
        let Some(i) = image.index() else {
            return;
        };
        let s = &mut self.slots[i];
        if s.is_empty() {
            return;
        }
        s.placements = Count::of(s.placements.index().saturating_sub(1));
        if s.placements.index() == 0 {
            self.forget(i);
            self.images_dropped += 1;
            self.moved(Drew::Freed);
        }
    }

    /// Whether a relative placement may be live: the gate a delete by a
    /// place asks before it looks for where placeholders draw one.
    pub fn kitty_relatives(&self) -> bool {
        self.relatives > 0
    }

    /// **The virtual placement with serial `serial` went**: the relative
    /// placements under it go, and theirs, as under a parent on screen.
    pub fn kitty_orphan_virtual(&mut self, serial: PlaceSerial) {
        if self.relatives == 0 {
            return;
        }
        for q in 0..self.live {
            let k = self.placements[q].kitty.parent;
            if !self.placements[q].is_empty() && k.on == ParentOn::Virtual && k.serial == serial {
                self.drop_relative(q);
            }
        }
        self.trim();
    }

    /// **Free every kitty image `hit` picks that has no placement**: an
    /// `a=d,d=I` or `d=N` naming an image only stored, and `d=R`'s range
    /// (`[[source: kitty-graphics-c]]` `handle_delete_command`, whose
    /// special case frees an unplaced image by id or number), among the
    /// images `screen` names. Returns how many.
    pub fn kitty_free_unplaced(
        &mut self,
        screen: ImageScreen,
        hit: impl Fn(KittyId, KittyNumber) -> bool,
    ) -> usize {
        let mut n = 0;
        for i in 0..self.slots.len() {
            let s = self.slots[i];
            if s.is_empty() || s.placements.index() != 0 {
                continue;
            }
            let ImageOwner::Kitty(on, kid, num) = s.owner else {
                continue;
            };
            if on == screen && hit(kid, num) {
                self.forget(i);
                self.images_dropped += 1;
                n += 1;
            }
        }
        if n > 0 {
            self.moved(Drew::Freed);
        }
        n
    }

    /// Whether an image slot is free, which a Sixel decoded as it arrives
    /// asks at its terminator, to refuse for the slot before the arena as
    /// [`ImageStore::store`] does.
    pub(crate) fn has_free_slot(&self) -> bool {
        self.free_slot().is_some()
    }

    /// The largest gap between live spans, as its start and length in words,
    /// the lowest start of two as large: what a Sixel claims at its `q`,
    /// before its size is known. No gap holds more at that moment; a Sixel
    /// asks again when its claim runs out, since a free during its body can
    /// open a larger one.
    pub(crate) fn largest_gap(&self) -> (usize, usize) {
        let n = self.pixels.len();
        let live = || self.slots.iter().filter(|s| !s.is_empty());
        // A gap starts at the arena's start or where a live span ends, and
        // runs to the next live start or the arena's end.
        core::iter::once(0)
            .chain(live().map(|s| s.end()))
            .filter(|&c| c < n && !live().any(|s| s.start() <= c && c < s.end()))
            .map(|c| {
                let end = live()
                    .map(|s| s.start())
                    .filter(|&s| s >= c)
                    .min()
                    .unwrap_or(n);
                (c, end - c)
            })
            .fold((0, 0), |best, g| {
                match g.1 > best.1 || (g.1 == best.1 && g.0 < best.0) {
                    true => g,
                    false => best,
                }
            })
    }

    /// The arena, for a Sixel painting the gap it claimed. Nothing but the
    /// claim is written through it: the claim is a gap, so no live image is
    /// in it.
    pub(crate) fn arena_mut(&mut self) -> &mut [Pixel] {
        self.pixels
    }

    /// Count a refused image: the total and its cause in one place, so the
    /// two cannot disagree. The store calls it for its own three refusals;
    /// a decoder calls it for the ones it finds before the store is asked --
    /// a Sixel that paints nothing, or one past 65535 either way.
    pub fn refuse(&mut self, why: ImageRefusal) {
        self.images_refused += 1;
        let r = &mut self.refusals;
        match why {
            ImageRefusal::Empty => r.empty += 1,
            ImageRefusal::Slot => r.slot += 1,
            ImageRefusal::Arena(width, height) => {
                r.arena += 1;
                r.arena_width = width;
                r.arena_height = height;
            }
            ImageRefusal::TooLarge => r.too_large += 1,
        }
    }

    /// Whose a live image is: a Sixel's or a caller's, kitty's, or the
    /// ReGIS page; `None` if `id` names none.
    pub fn owner(&self, id: ImageId) -> Option<ImageOwner> {
        let s = *self.slots.get(id.index()?)?;
        (!s.is_empty()).then_some(s.owner)
    }

    /// A read view of a live image, or `None` if `id` names none.
    pub fn image(&self, id: ImageId) -> Option<ImageView<'_>> {
        let i = id.index()?;
        let s = *self.slots.get(i)?;
        if s.is_empty() {
            return None;
        }
        if s.state == ImageState::Decoding {
            return None;
        }
        // The frame shown. An animated image is marked partly transparent
        // whatever its slot's mark says: that mark is taken from the pixels
        // while the image has one frame alone (`image/frames.rs`), and no
        // other frame's pixels are marked, so a frame shown later is
        // blended as one that may be. A picture's frames are its canvas,
        // which holds the frame composed last.
        let (at, frame) = match s.anim.layout() {
            frames::FrameLayout::Whole => (
                s.start() + s.anim.shown_index() * s.area(),
                s.anim.shown_frame(),
            ),
            frames::FrameLayout::Rects => (s.start(), self.canvas_frame(&s)),
        };
        Some(ImageView {
            pixels: &self.pixels[at..at + s.area()],
            width: s.width,
            height: s.height,
            alpha: match s.anim.animated() {
                true => ImageAlpha::Partial,
                false => s.alpha,
            },
            ground: s.ground,
            frame,
        })
    }

    /// **Mark image `id`'s [`Pixel::FILL`] words as its background**: a
    /// Sixel's `P2` of 0 or 2, once its fill is written.
    pub(crate) fn set_ground(&mut self, id: ImageId, ground: ImageGround) {
        if let Some(s) = id.index().and_then(|i| self.slots.get_mut(i)) {
            s.ground = ground;
        }
    }

    /// Place a live image at an absolute line of `screen`, a column and a draw
    /// order, returning the placement id. Refused, counted, and `None` if the
    /// image is not live or no placement slot is free.
    pub fn place(
        &mut self,
        id: ImageId,
        screen: ImageScreen,
        line: LineIdx,
        col: Col,
        z: ZIndex,
    ) -> PlacementId {
        let Some(i) = id.index() else {
            self.placements_refused += 1;
            return PlacementId::NONE;
        };
        match self.slots.get(i) {
            Some(s) if !s.is_empty() => {}
            _ => {
                self.placements_refused += 1;
                return PlacementId::NONE;
            }
        }
        let Some(p) = self.free_placement() else {
            self.placements_refused += 1;
            return PlacementId::NONE;
        };
        self.placements[p] = PlacementSlot {
            image: id,
            screen,
            line,
            col,
            z,
            follows: Col::ZERO,
            staged: Staged::Idle,
            serial: self.take_serial(),
            kitty: KittyPlace::NONE,
        };
        self.slots[i].placements = Count::of(self.slots[i].placements.index() + 1);
        self.placings = self.placings.next();
        self.placed += 1;
        self.placed_on[screen.slot()] += 1;
        self.live = self.live.max(p + 1);
        self.free_from = p + 1;
        if matches!(
            self.slots[i].owner,
            ImageOwner::Local | ImageOwner::Regis | ImageOwner::Iterm
        ) {
            self.local_placed += 1;
        }
        self.widen(screen, line, line.plus(Rows::of_count(1)));
        PlacementId::from_index(p)
    }

    /// **Store a ReGIS page**: a `width` x `height` image, every pixel
    /// [`Pixel::CLEAR`], owned by ReGIS ([`ImageOwner::Regis`]) and drawn on
    /// after it is stored, through [`ImageStore::page_planes`] and
    /// [`ImageStore::repaint_page`]. Refused and counted as
    /// [`ImageStore::store`] refuses.
    pub fn store_page(&mut self, width: ImagePx, height: ImagePx) -> Option<ImageId> {
        let (id, px) = self.store(width, height, ImageAlpha::OpaqueOrClear)?;
        px.fill(Pixel::CLEAR);
        if let Some(s) = id.index().and_then(|i| self.slots.get_mut(i)) {
            s.owner = ImageOwner::Regis;
            s.lit = Some(0);
        }
        Some(id)
    }

    /// **A page's pixels and its plane's, both lent at once**: two ReGIS
    /// images, the one shown and the one holding the indices it is drawn
    /// from. `None` unless both are live ReGIS images.
    pub fn page_planes(
        &mut self,
        page: ImageId,
        plane: ImageId,
    ) -> Option<(&mut [Pixel], &mut [u8])> {
        let a = *self.slots.get(page.index()?)?;
        let b = *self.slots.get(plane.index()?)?;
        let regis = |s: &ImageSlot| !s.is_empty() && s.owner == ImageOwner::Regis;
        if !regis(&a) || !regis(&b) || page == plane {
            return None;
        }
        let (ra, rb) = ((a.start(), a.end()), (b.start(), b.end()));
        let (lo, hi, page_first) = match ra.0 < rb.0 {
            true => (ra, rb, true),
            false => (rb, ra, false),
        };
        let (left, right) = self.pixels.split_at_mut(hi.0);
        let first = &mut left[lo.0..lo.1];
        let second = &mut right[..hi.1 - hi.0];
        let (p, q) = match page_first {
            true => (first, second),
            false => (second, first),
        };
        Some((p, q.as_mut_bytes()))
    }

    /// **Repaint a ReGIS page from its plane**: `paint` is lent the page's
    /// pixels and its plane's ([`ImageStore::page_planes`]) and writes the
    /// page's pixels in `rect`, `(x0, y0, x1, y1)`, and nowhere else. The
    /// page's lit count moves by what changed in `rect`, counted before and
    /// after over the pixels the repaint writes anyway, and the epoch moves,
    /// so a renderer's texture cache keyed on it uploads the pixels now
    /// there. Nothing unless both are live ReGIS images.
    pub fn repaint_page(
        &mut self,
        page: ImageId,
        plane: ImageId,
        rect: (usize, usize, usize, usize),
        paint: impl FnOnce(&mut [Pixel], &mut [u8]),
    ) {
        let Some(s) = page.index().and_then(|i| self.slots.get(i)).copied() else {
            return;
        };
        let before = self.lit_in(s, rect);
        let Some((px, pl)) = self.page_planes(page, plane) else {
            return;
        };
        paint(px, pl);
        let was = self.page_shows;
        if let Some((_, own)) = self.page_plane.filter(|&(p, _)| p == page) {
            self.page_shows = match (plane == own, was) {
                (true, _) => PageShows::Own,
                (false, PageShows::OtherCleared) => PageShows::OtherCleared,
                (false, _) => PageShows::Other,
            };
        }
        let after = self.lit_in(s, rect);
        if let Some(slot) = page.index().and_then(|i| self.slots.get_mut(i)) {
            slot.lit = slot
                .lit
                .map(|n| n.saturating_sub(before).saturating_add(after));
        }
        for i in [page.index(), plane.index()].into_iter().flatten() {
            self.drew(i);
        }
        self.moved(Drew::Stamped);
        // A clear that would have freed the page while it showed another
        // plane frees it now, if its own shows nothing.
        if was == PageShows::OtherCleared && self.page_shows == PageShows::Own {
            self.free_if_unlit(page);
        }
    }

    /// **Carry a page's lines still on the screen onto the page that
    /// takes over the screen**: `old`, the page being drawn, whose top line
    /// has scrolled `dy` pixel rows into the history, and `new`, a page of
    /// the same size placed at the window's top. Rows `[dy, h)` of `old`
    /// move to rows `[0, h - dy)` of `new`, and the plane of indices goes
    /// with them, its rows moved up in place and linked to `new`, so a
    /// complement drawing reads the pixels shown where it draws -- "complement
    /// the contents of the pixels present in the image" (070-8
    /// § 8.7.2.4.1.1) -- and the screen's scrolled contents move away
    /// beneath the screen-relative coordinates (§ 8.8.1, the scrolling
    /// model). `old` keeps only its rows in the history, freed if nothing
    /// is left lit there. Both counts are kept over the rows moved. Nothing
    /// unless `old` is the page being drawn and the two are live pages of
    /// one size, and then it returns `false`.
    pub fn carry_page(&mut self, old: ImageId, new: ImageId, dy: usize) -> bool {
        let Some((page, plane)) = self.page_plane else {
            return false;
        };
        let slot = |id: ImageId| id.index().and_then(|i| self.slots.get(i)).copied();
        let (Some(o), Some(n), Some(pl)) = (slot(old), slot(new), slot(plane)) else {
            return false;
        };
        let page_of = |s: ImageSlot| !s.is_empty() && s.owner == ImageOwner::Regis;
        let same = o.width == n.width && o.height == n.height;
        if page != old || !page_of(o) || !page_of(n) || !page_of(pl) || !same || old == new {
            return false;
        }
        let (w, h) = (o.width.index(), o.height.index());
        if dy == 0 || dy >= h {
            return false;
        }
        let stride = w.div_ceil(4) * 4;
        // Scaled, the plane moves by the plane rows nearest `dy`, and the
        // page by the page rows those are shown over, so it stays its plane
        // shown.
        let scaled = self.zoomed(old).is_some();
        let zy = usize::from(self.page_zoom.y.max(1));
        let dz = match scaled {
            true => (dy + zy / 2) / zy,
            false => dy,
        };
        let sdy = match scaled {
            true => dz * zy,
            false => dy,
        };
        if let Some(bytes) = self.pixels[pl.start()..pl.end()]
            .as_mut_bytes()
            .get_mut(..h * stride)
        {
            bytes.copy_within(dz * stride.., 0);
            bytes[(h - dz) * stride..].fill(0);
            // A wide stroke's marks name where it drew, not where its
            // pixels went.
            for b in bytes.iter_mut() {
                *b &= !crate::regis::MARK;
            }
        }
        let moved = self.lit_in(o, (0, sdy, w, h));
        let left = self.lit_in(o, (0, dy, w, h));
        self.pixels
            .copy_within(o.start() + sdy * w..o.end(), n.start());
        self.pixels[o.start() + dy * w..o.end()].fill(Pixel::CLEAR);
        let below = n.start() + (h - sdy) * w;
        self.pixels[below..n.end()].fill(Pixel::CLEAR);
        if let Some(i) = new.index() {
            self.slots[i].lit = Some(moved);
        }
        self.unlit(old, left);
        // The new page shows what the old one showed.
        let shows = self.page_shows;
        self.link_page(new, plane);
        self.page_shows = shows;
        self.free_if_unlit(old);
        for i in [old.index(), new.index(), plane.index()]
            .into_iter()
            .flatten()
        {
            self.drew(i);
        }
        self.moved(Drew::Stamped);
        true
    }

    /// How many pixels of image `s` in `(x0, y0, x1, y1)` are not clear,
    /// summed over its frames: an animation is clear only when every frame
    /// is.
    fn lit_in(&self, s: ImageSlot, (x0, y0, x1, y1): (usize, usize, usize, usize)) -> u32 {
        let (w, h) = (s.width.index(), s.height.index());
        let (x0, x1, y1) = (x0.min(w), x1.min(w), y1.min(h));
        if s.anim.layout() == frames::FrameLayout::Rects {
            return self.lit_rects(&s, (x0.min(x1), y0.min(y1), x1, y1));
        }
        let mut n = 0usize;
        for k in 0..s.anim.frame_count() as usize {
            for y in y0.min(y1)..y1 {
                let row = s.start() + k * s.area() + y * w;
                n += s.plane.lit(&self.pixels[row + x0.min(x1)..row + x1]);
            }
        }
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// **How many pixels of image `id` are lit**, not clear, as the store
    /// keeps it: a ReGIS page's always, a Sixel's once an erase has reached
    /// it. `None` for no live image or one not counted yet.
    pub fn lit(&self, id: ImageId) -> Option<u32> {
        let s = id.index().and_then(|i| self.slots.get(i))?;
        match s.is_empty() {
            true => None,
            false => s.lit,
        }
    }

    /// **Free a ReGIS page with nothing left lit**, and its plane if it is
    /// the page being drawn: the memory both held goes back to the arena,
    /// and the next drawing makes a new page. Returns whether it was freed.
    fn free_if_unlit(&mut self, id: ImageId) -> bool {
        let Some(s) = id.index().and_then(|i| self.slots.get(i)).copied() else {
            return false;
        };
        if s.is_empty() || s.owner != ImageOwner::Regis || s.lit != Some(0) {
            return false;
        }
        // The page being drawn through a moved window keeps its plane, which
        // holds what the window has moved off (070-8 § 8.8.1.1, "data are
        // generally recoverable by reversing the direction of the movement").
        let drawn = self.page_plane.is_some_and(|(page, _)| page == id);
        if drawn && self.page_zoom.window != crate::regis::RegisPoint::default() {
            return false;
        }
        if self.page_plane.is_some_and(|(page, _)| page == id) && self.page_shows != PageShows::Own
        {
            self.page_shows = PageShows::OtherCleared;
            return false;
        }
        if let Some((page, plane)) = self.page_plane {
            if page == id {
                self.free(plane);
            }
        }
        self.free(id);
        true
    }

    /// Lower image `id`'s lit count by `cleared`, where it is kept.
    fn unlit(&mut self, id: ImageId, cleared: u32) {
        if let Some(s) = id.index().and_then(|i| self.slots.get_mut(i)) {
            s.lit = s.lit.map(|n| n.saturating_sub(cleared));
        }
    }

    /// **A ReGIS image's bytes**, lent: a plane not placed anywhere, such as
    /// the second drawing surface's. `None` unless `id` is a live ReGIS
    /// image.
    pub fn regis_bytes_mut(&mut self, id: ImageId) -> Option<&mut [u8]> {
        let s = *self.slots.get(id.index()?)?;
        if s.is_empty() || s.owner != ImageOwner::Regis {
            return None;
        }
        Some(self.pixels[s.start()..s.end()].as_mut_bytes())
    }

    /// A ReGIS image's bytes, read ([`ImageStore::regis_bytes_mut`]).
    pub fn regis_bytes(&self, id: ImageId) -> Option<&[u8]> {
        let s = *self.slots.get(id.index()?)?;
        if s.is_empty() || s.owner != ImageOwner::Regis {
            return None;
        }
        Some(self.pixels[s.start()..s.end()].as_bytes())
    }

    /// **The indices `page` is drawn from**, read: its plane, a byte a
    /// pixel, while it is the page being drawn ([`ImageStore::link_page`]);
    /// `None` for any other, a page left behind keeping only what it shows.
    pub fn page_indices(&self, page: ImageId) -> Option<&[u8]> {
        let (p, plane) = self.page_plane?;
        if p != page {
            return None;
        }
        let s = *self.slots.get(plane.index()?)?;
        if s.is_empty() || s.owner != ImageOwner::Regis {
            return None;
        }
        Some(self.pixels[s.start()..s.end()].as_bytes())
    }

    /// The page being drawn is `page`, drawn from the indices in `plane`.
    pub fn link_page(&mut self, page: ImageId, plane: ImageId) {
        self.page_plane = Some((page, plane));
        self.page_shows = PageShows::Own;
    }

    /// **How the page being drawn shows its plane**: the scale `S(S)`
    /// sets and the window `S(D0)` moves. Unscaled and unmoved, a page
    /// pixel is its plane pixel and what moves or clears one moves or
    /// clears the other; otherwise a plane pixel is a block of page pixels
    /// at the window's offset, and what moves or clears one moves or clears
    /// its whole block, and a page pixel the window shows no plane pixel at
    /// has none to move or clear.
    pub fn set_page_zoom(&mut self, zoom: crate::regis::RegisZoom) {
        self.page_zoom = zoom;
    }

    /// The page being drawn and its plane, if it is `id` and is scaled or
    /// windowed.
    fn zoomed(&self, id: ImageId) -> Option<(ImageSlot, ImageSlot)> {
        let (page, plane) = self.page_plane?;
        if page != id || self.page_zoom == crate::regis::RegisZoom::ONE {
            return None;
        }
        let slot = |i: ImageId| i.index().and_then(|i| self.slots.get(i)).copied();
        Some((slot(page)?, slot(plane)?))
    }

    /// **Text written over a ReGIS page clears the cells it covers**: row
    /// `row` of the page's cells, columns `[c0, c1)`, back to clear, and the
    /// indices under them if it is the page being drawn. The VT330 and
    /// VT340 draw text and graphics into one bitmap, so a character written
    /// replaces what was drawn in its cell; the rest of the page stays.
    /// Returns how many of the pixels it cleared were not clear before.
    fn clear_page_cells(
        &mut self,
        id: ImageId,
        row: usize,
        c0: usize,
        c1: usize,
        cw: usize,
        ch: usize,
    ) -> u32 {
        let Some(s) = id.index().and_then(|i| self.slots.get(i)).copied() else {
            return 0;
        };
        let (w, h) = (s.width.index(), s.height.index());
        let (x0, x1) = ((c0 * cw).min(w), (c1 * cw).min(w));
        let (y0, y1) = ((row * ch).min(h), ((row + 1) * ch).min(h));
        if x0 >= x1 || y0 >= y1 {
            return 0;
        }
        // **Scaled or windowed, the plane's pixels shown in the cells are
        // cleared**, and every page pixel they are shown over: the page
        // stays its plane shown, a block a plane pixel.
        let scaled = self.zoomed(id);
        let (x0, y0, x1, y1) = match scaled {
            Some((_, pl)) => {
                let (under, shown) = plane_under(self.page_zoom, (x0, y0, x1, y1), (w, h));
                if let Some((px0, py0, px1, py1)) = under {
                    let stride = w.div_ceil(4) * 4;
                    let bytes = self.pixels[pl.start()..pl.end()].as_mut_bytes();
                    for y in py0..py1 {
                        if let Some(r) = bytes.get_mut(y * stride + px0..y * stride + px1) {
                            r.fill(0);
                        }
                    }
                }
                shown
            }
            None => (x0, y0, x1, y1),
        };
        // Every frame of an animation: a cell text clears shows none of
        // the picture whichever frame is shown.
        let mut was_lit = 0u32;
        let frames = match s.anim.layout() {
            frames::FrameLayout::Whole => s.anim.frame_count() as usize,
            frames::FrameLayout::Rects => {
                was_lit = self.clear_rects(&s, (x0, y0, x1, y1));
                0
            }
        };
        for k in 0..frames {
            let at = s.start() + k * s.area();
            for y in y0..y1 {
                let span = &mut self.pixels[at + y * w + x0..at + y * w + x1];
                let n = s.plane.lit(span);
                was_lit = was_lit.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
                span.fill(Pixel::CLEAR);
            }
        }
        if let Some((page, plane)) = self.page_plane.filter(|_| scaled.is_none()) {
            if page == id {
                let stride = w.div_ceil(4) * 4;
                if let Some(p) = plane.index().and_then(|i| self.slots.get(i)).copied() {
                    let bytes = self.pixels[p.start()..p.end()].as_mut_bytes();
                    for y in y0..y1 {
                        if let Some(row) = bytes.get_mut(y * stride + x0..y * stride + x1) {
                            row.fill(0);
                        }
                    }
                }
            }
        }
        self.drew_page(id);
        self.moved(Drew::Stamped);
        was_lit
    }

    /// Place a ReGIS page as kitty geometry `place` scales it, at an
    /// absolute line of `screen` and a column.
    pub fn place_page(
        &mut self,
        id: ImageId,
        screen: ImageScreen,
        line: LineIdx,
        col: Col,
        place: KittyPlace,
    ) -> PlacementId {
        let pid = self.place(id, screen, line, col, ZIndex::ZERO);
        if let Some(p) = pid_index(pid) {
            self.placements[p].kitty = place;
        }
        pid
    }

    /// Whether `id` is a live ReGIS image of `width` by `height`.
    pub fn is_page(&self, id: ImageId, width: ImagePx, height: ImagePx) -> bool {
        id.index().and_then(|i| self.slots.get(i)).is_some_and(|s| {
            !s.is_empty() && s.owner == ImageOwner::Regis && s.width == width && s.height == height
        })
    }

    /// Whether image `id` has a placement.
    pub fn is_placed(&self, id: ImageId) -> bool {
        id.index()
            .and_then(|i| self.slots.get(i))
            .is_some_and(|s| !s.is_empty() && s.placements.index() > 0)
    }

    /// Remove a placement. If it was the image's last, the image is freed and
    /// its span returns to the arena.
    pub fn unplace(&mut self, pid: PlacementId) {
        let Some(p) = pid_index(pid) else { return };
        let Some(slot) = self.placements.get(p) else {
            return;
        };
        if slot.is_empty() {
            return;
        }
        let image = slot.image;
        self.vacate(p);
        self.trim();
        let Some(i) = image.index() else { return };
        let Some(s) = self.slots.get_mut(i) else {
            return;
        };
        let left = s.placements.index().saturating_sub(1);
        s.placements = Count::of(left);
        if left == 0 && s.goes_with_placements() {
            self.forget(i);
            self.images_dropped += 1;
            self.moved(Drew::Freed);
        }
    }

    /// [`ImageStore::free`] an image only while it is still decoding: what a
    /// decoder that reserved it frees on failure. A slot that was cleared
    /// meanwhile -- `ED 2`, a placement expiring -- may hold another
    /// protocol's image by now, which this leaves alone.
    pub fn free_decoding(&mut self, id: ImageId) {
        if id == ImageId::PROBE {
            self.probe_size = None;
            return;
        }
        let decoding = id
            .index()
            .and_then(|i| self.slots.get(i))
            .is_some_and(|s| !s.is_empty() && s.state == ImageState::Decoding);
        if decoding {
            self.free(id);
        }
    }

    /// Delete an image and every placement of it (the Kitty uppercase delete).
    pub fn free(&mut self, id: ImageId) {
        if id == ImageId::PROBE {
            // Released, and nothing else: no slot, no count, no epoch.
            self.probe_size = None;
            return;
        }
        let Some(i) = id.index() else { return };
        match self.slots.get(i) {
            Some(s) if !s.is_empty() => {}
            _ => return,
        }
        // The placements first, while the slot still says whose image it
        // is, then the slot.
        for p in 0..self.live {
            if self.placements[p].image == id {
                self.vacate(p);
            }
        }
        self.forget(i);
        self.trim();
        self.images_dropped += 1;
        self.moved(Drew::Freed);
    }

    /// Every live placement, for the renderer to draw. Order is slot order, not
    /// `z` order; the renderer sorts by `z`.
    pub fn placements(&self) -> impl Iterator<Item = (PlacementId, &PlacementSlot)> + '_ {
        self.placements[..self.live]
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.is_empty())
            .map(|(i, p)| (PlacementId::from_index(i), p))
    }

    /// Forget every image and placement. `RIS`, not a clear -- an image is
    /// content a program may redraw over, and a placement outliving one erase
    /// is the correct behaviour, the link-table call. Leaving the alternate
    /// screen drops only that screen's placements, its kitty placements
    /// apart, through [`ImageStore::expire_screen`].
    pub fn reset(&mut self) {
        for i in 0..self.slots.len() {
            if !self.slots[i].is_empty() {
                self.forget(i);
            }
        }
        for p in 0..self.live {
            self.index_remove(p);
            self.placements[p] = PlacementSlot::EMPTY;
        }
        self.placed = 0;
        self.placed_on = [0; 2];
        self.live = 0;
        self.free_from = 0;
        self.local_placed = 0;
        self.relatives = 0;
        self.framed = 0;
        self.input = frames::InputSeen::No;
        self.page_plane = None;
        self.page_shows = PageShows::Own;
        self.reach = [None; 2];
        self.tallest = ImagePx::ZERO;
        self.probe_size = None;
        self.moved(Drew::Freed);
    }

    /// Whether any placement is live -- the O(1) gate for the write path's
    /// overwrite check, so a stream with no image on screen pays one compare.
    pub fn any_placed(&self) -> bool {
        self.placed > 0
    }

    /// Whether any placement is live on `screen`, one kept below it
    /// included.
    pub fn any_placed_on(&self, screen: ImageScreen) -> bool {
        self.placed > 0 && self.placed_on[screen.slot()] > 0
    }

    /// The whole arena, in pixels: the most any one image can hold, which
    /// a declared size is checked against before anything is reserved.
    pub fn capacity(&self) -> usize {
        self.pixels.len()
    }

    /// The query probe, in pixels: the largest query answered without the
    /// arena ([`ImageStore::with_probe`]).
    pub fn probe_capacity(&self) -> usize {
        self.probe.len()
    }

    /// Whether the store has any pixel arena at all, so a Sixel can be drawn
    /// rather than refused for want of memory. What the Primary DA's Sixel
    /// advertisement is gated on: an unprovisioned store (the caller passed no
    /// image budget) refuses every Sixel, and claiming Sixel then would make an
    /// application send images baud draws as nothing.
    pub fn provisioned(&self) -> bool {
        !self.pixels.is_empty()
    }

    /// Drop every placement on `screen` whose rows are gone: one whose last
    /// shown row is before `lo`, one anchored at or past `hi` -- `[lo, hi)`
    /// the rows the screen retains -- unless `below` keeps it, or one not
    /// kitty's anchored on `blanked`, a row a scroll blanked as it came in.
    /// Each is counted in [`ImageStore::placements_expired`]. Returns how
    /// many.
    ///
    /// **A kitty placement a reverse scroll pushed below the alternate
    /// screen stays** ([`BelowWindow::KittyStays`]), a scroll inside
    /// margins leaves it ([`ImageStore::put_back_band`]), and a full-screen
    /// line feed at the bottom brings it back a row at a time: kitty's
    /// `scroll_filter_func` drops a placement only once its last row is
    /// above the limit, the screen's top on the alternate screen, and never
    /// for being below the screen (`[[source: kitty-graphics-c]]`,
    /// `[[source: kitty-screen-c]]` `INDEX_GRAPHICS`). The text is silent
    /// on rows below a screen with no history. The primary keeps such a
    /// row under its window, the picture with it.
    ///
    /// **A kitty placement on `blanked` stays**, drawn over the blank row
    /// its line now is: images "must be scrolled along with text", and
    /// kitty's `INDEX_DOWN` moves every image down a row and drops none
    /// (`[[source: kitty-screen-c]]`). A reverse scroll takes the newest
    /// history line back as the top row, so a picture anchored there is
    /// drawn on that row, a tall one's lower rows one row down with their
    /// text, where kitty draws it; a line feed bringing back the row a
    /// reverse scroll pushed under the window brings its picture back, as
    /// kitty's `INDEX_UP` does (docs/vt-coverage.md has the figures).
    ///
    /// **A kitty placement goes when its last row leaves**, not its anchor:
    /// images "must be scrolled along with text"
    /// (`[[source: kitty-graphics]]`, "Interaction with other terminal
    /// actions"), and the rows below a gone anchor are over text the
    /// history still holds. It is kitty's
    /// `start_row + effective_num_rows <= limit`
    /// (`[[source: kitty-graphics-c]]` `scroll_filter_func`, the limit the
    /// history's far end or the alternate screen's top,
    /// `[[source: kitty-screen-c]]` `INDEX_GRAPHICS`), the rows a margin
    /// scroll cut not counted, as [`ImageStore::scroll_band`] keeps one
    /// until its last shown row leaves the band. Its anchor stays where it
    /// was, uncut, as kitty's does: no view reaches above `lo`. **A Sixel
    /// or an embedder's image goes with its last row too**, the
    /// `ceil(h / cell_h)` rows it is drawn over
    /// ([`ImageStore::rows_over`]): the Sixel texts describe no history,
    /// but they describe the screen's top -- "The top line of the sixel
    /// image may scroll off the screen" (`[[source: vt3xx-sixel]]`, "Sixel
    /// Scrolling Enabled"), the rest still shown -- and xterm moves a
    /// graphic up with each scroll and drops none
    /// (`[[source: xterm-graphics-c]]` 1787-1808). The history's far end
    /// takes the same rule, as kitty's does; foot drops a Sixel with its
    /// start row (`[[source: foot-1280-sixel-c]]` 417-441), where its ring
    /// overwrites the row, which baud's retains.
    pub fn expire(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        blanked: Option<LineIdx>,
        below: BelowWindow,
    ) -> usize {
        let Some(r) = self.reach[screen.slot()] else {
            return 0;
        };
        let clear = blanked.is_none_or(|b| b < r.first || b > r.last);
        if r.ends > lo && r.last < hi && clear {
            return 0;
        }
        let mut n = 0;
        for p in 0..self.live {
            let s = self.placements[p];
            if s.is_empty() || s.screen != screen {
                continue;
            }
            let blank = Some(s.line) == blanked && !self.is_kitty(s);
            let past = s.line >= hi && !(below == BelowWindow::KittyStays && self.is_kitty(s));
            if s.line.plus(self.rows_over(s)) <= lo || past || blank {
                self.unplace(PlacementId::from_index(p));
                self.placements_expired += 1;
                n += 1;
            }
        }
        self.rescan(screen);
        n
    }

    /// **Drop every placement on `screen` but a kitty picture's**, each
    /// counted as expired: the alternate screen being left. A Sixel's, a
    /// ReGIS page's, an iTerm image's and an embedder's go with the
    /// screen; a kitty placement stays with it, one kept below it
    /// included, drawn again when the screen is up again, as the screen
    /// keeps its text.
    pub fn expire_screen(&mut self, screen: ImageScreen) -> usize {
        let mut n = 0;
        for p in 0..self.live {
            let s = self.placements[p];
            if s.is_empty() || s.screen != screen || self.is_kitty(s) {
                continue;
            }
            self.unplace(PlacementId::from_index(p));
            self.placements_expired += 1;
            n += 1;
        }
        self.rescan(screen);
        n
    }

    /// **Move `screen`'s placements with rows that moved inside a band**:
    /// the lines `[lo, hi)` shifted `n` rows `way`, which is what a
    /// scrolling region, `IL` and `DL` do to the rows between their bounds
    /// without moving the window. A Sixel's or an embedder's placement
    /// whose anchor leaves the band went with its row -- deleted off one
    /// end, the region's text with it -- and is dropped and counted in
    /// [`ImageStore::placements_expired`]. Outside the band nothing moves.
    /// Returns how many were dropped.
    ///
    /// **A kitty placement takes the text's rule**: "When page margins are
    /// defined and the index commands are used, only images that are
    /// entirely within the page area (between the margins) must be
    /// scrolled. When scrolling them would cause them to extend outside the
    /// page area, they must be clipped" (`[[source: kitty-graphics]]`,
    /// "Interaction with other terminal actions"). One whose shown rows
    /// cross a margin stays where it is; one inside moves, and the rows it
    /// would take past the margin are cut from it ([`KittyPlace::cut_top`],
    /// [`KittyPlace::cut_bottom`]), the drawn image clipped at the margin's
    /// row edge; one moved wholly past it goes. The text names the index
    /// commands; `IL` and `DL` move a band the same way here, baud's
    /// choice. A top-anchored region moves the window instead, and
    /// [`ImageStore::put_back_band`] keeps the rule there.
    pub fn scroll_band(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        n: Rows,
        way: BandMove,
    ) -> usize {
        self.scroll_band_within(screen, lo, hi, None, n, way)
    }

    /// **Put back the placements a top-anchored region's window move took
    /// up with it**: the rows `[lo, hi)` under the region went back down
    /// `n`, and their images with them by their anchors, as text rows are
    /// put back whatever an image's height -- an image under a region was
    /// never in its page area, so the text's margin rule does not touch
    /// it. And a kitty placement across the region's bottom margin, from
    /// above `lo` into it, goes back down too: "only images that are
    /// entirely within the page area ... must be scrolled"
    /// (`[[source: kitty-graphics]]`, "Interaction with other terminal
    /// actions"), so it stays on its screen rows. Returns how many were
    /// dropped off the bottom.
    ///
    /// **A kitty placement below the window stays on its screen row** with
    /// [`BelowWindow::KittyStays`], the alternate screen's: one anchored
    /// at or past `hi` after the window's move was below the window
    /// before it, outside the page area, and kitty's
    /// `scroll_filter_margins_func()` leaves it (`[[source:
    /// kitty-graphics-c]]`), so it goes back down `n` however far below it
    /// lies, and none is dropped. With [`BelowWindow::Goes`], the
    /// primary's, one there stays on its line with the row it is on, and
    /// one put back onto `hi` goes with the row the rotation wrote over.
    pub fn put_back_band(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        n: Rows,
        below: BelowWindow,
    ) -> usize {
        self.shift_pages(screen, lo, hi, None, n, BandMove::Down);
        let mut n_gone = 0;
        for p in 0..self.live {
            let s = self.placements[p];
            if s.is_empty()
                || s.screen != screen
                || self.is_regis(s)
                || s.kitty.parent.is_relative()
            {
                continue;
            }
            let kitty = self.is_kitty(s);
            let stays = kitty && below == BelowWindow::KittyStays && s.line.plus(n) >= hi;
            if s.line >= hi && !stays {
                continue;
            }
            let across = kitty && s.line < lo && s.line.plus(s.kitty.shown()) > lo;
            if s.line < lo && !across {
                continue;
            }
            let to = s.line.plus(n);
            match to < hi || across || stays {
                true => self.placements[p].line = to,
                false => {
                    self.unplace(PlacementId::from_index(p));
                    self.placements_expired += 1;
                    n_gone += 1;
                }
            }
        }
        self.settle_relatives();
        self.rescan(screen);
        n_gone
    }

    /// [`ImageStore::scroll_band`] for a band that is a rectangle, the
    /// columns `cols`, inclusive, of `cell_w`-pixel cells: a scroll under
    /// side margins, which moves only the character positions between them
    /// (DECSLRM, `[[source: dec-std-070]]` p. 5-24). **The pictures there
    /// move and the rest stay**, as the one bitmap of the VT330 and VT340
    /// would: the ReGIS page's pixels in the rectangle move
    /// ([`ImageStore::shift_pages`]); a Sixel or an embedder's image wholly
    /// inside moves by its anchor, as in a band; one across a side margin
    /// whose anchor row the band moves is split, the part inside the
    /// margins copied into an image of its own that moves and the rest
    /// staying, its pixels inside cleared. The part moves its whole height
    /// by its anchor, as a whole image in a band does. Where the arena
    /// cannot hold the part, refused and counted as [`ImageStore::store`]
    /// refuses, the image's own pixels inside the margins move within it
    /// instead, and only its rows inside the band: pixels a move takes past
    /// the image's top, moving up, or past the band's bottom or the
    /// image's, whichever comes first, moving down, are lost. The two paths
    /// move different rows. A kitty placement keeps the text's rule
    /// (`ImageStore::scroll_band`).
    #[allow(clippy::too_many_arguments)]
    pub fn scroll_rect(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        cols: (Col, Col),
        cell_w: ImagePx,
        n: Rows,
        way: BandMove,
    ) -> usize {
        self.scroll_band_within(screen, lo, hi, Some((cols, cell_w.index())), n, way)
    }

    fn scroll_band_within(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        rect: Option<((Col, Col), usize)>,
        n: Rows,
        way: BandMove,
    ) -> usize {
        let Some(r) = self.reach[screen.slot()] else {
            return 0;
        };
        let cols = rect.map(|(c, _)| c);
        let cells = rect.map(|((l, r), cw)| ((l.index(), r.index() + 1), cw));
        self.shift_pages(screen, lo, hi, cells, n, way);
        if r.last < lo || r.first >= hi {
            return 0;
        }
        if let Some(((l, r), cw)) = rect {
            self.split_across(screen, lo, hi, (l.index(), r.index() + 1), cw, n, way);
        }
        let mut n_gone = 0;
        for p in 0..self.live {
            let s = self.placements[p];
            if s.is_empty() || s.screen != screen || s.line < lo || s.line >= hi {
                continue;
            }
            // A relative placement moves with its parent, not with the
            // rows it is drawn over ([`ImageStore::settle_relatives`]).
            if s.kitty.parent.is_relative() {
                continue;
            }
            // A ReGIS page's rows moved above (`ImageStore::shift_pages`);
            // under side margins it stays where it is.
            if self.is_regis(s) {
                continue;
            }
            if cols.is_some_and(|(l, r)| s.col < l || s.col > r) {
                continue;
            }
            // Across a side margin: split above (`ImageStore::split_across`),
            // what stays outside staying.
            if let Some(((l, r), cw)) = rect {
                if self.across(s, (l.index(), r.index() + 1), cw) {
                    continue;
                }
            }
            let kitty = s
                .image
                .index()
                .and_then(|i| self.slots.get(i))
                .is_some_and(|i| matches!(i.owner, ImageOwner::Kitty(..)));
            if kitty {
                // "entirely within the page area": under side margins its
                // columns too, the anchor left of the band skipped above.
                let across = cols.is_some_and(|(_, r)| {
                    s.col.index().saturating_add(s.kitty.cols.index().max(1)) > r.index() + 1
                });
                if across {
                    continue;
                }
                match clipped(s, lo, hi, n, way) {
                    Clip::Stays => {}
                    Clip::Moves(line, k) => {
                        self.placements[p].line = line;
                        self.placements[p].kitty = k;
                    }
                    Clip::Goes => {
                        self.unplace(PlacementId::from_index(p));
                        self.placements_expired += 1;
                        n_gone += 1;
                    }
                }
                continue;
            }
            let to = match way {
                BandMove::Up => s.line.minus(n).filter(|l| *l >= lo),
                BandMove::Down => Some(s.line.plus(n)).filter(|l| *l < hi),
            };
            match to {
                Some(line) => self.placements[p].line = line,
                None => {
                    self.unplace(PlacementId::from_index(p));
                    self.placements_expired += 1;
                    n_gone += 1;
                }
            }
        }
        self.settle_relatives();
        self.rescan(screen);
        n_gone
    }

    /// Move every placement on `screen` `n` rows later. For a window moved
    /// back over rows its numbering has no line for -- a reverse scroll at the
    /// top of a screen with no history -- so its text moved down and the
    /// numbering, which cannot go below zero, moves the images instead.
    pub fn shift(&mut self, screen: ImageScreen, n: Rows) {
        for p in self.placements[..self.live].iter_mut() {
            if !p.is_empty() && p.screen == screen {
                p.line = p.line.plus(n);
            }
        }
        self.settle_relatives();
        self.rescan(screen);
    }

    /// **Follow `screen`'s placements through a reflow**, in three steps
    /// around it. This stages each placement at its row counted from
    /// `floor`, the oldest retained line; [`ImageStore::follow_line`] maps
    /// the ones on each line as the reflow visits it; and
    /// [`ImageStore::follow_end`] writes them back and drops the ones whose
    /// line the reflow dropped. Staging is what lets each placement be mapped
    /// exactly once, though the old and new layouts share one numbering: a
    /// row mapped into a later line's old range is not mapped again.
    /// Returns how many are staged, so a caller with none skips the hook.
    pub fn follow_begin(&mut self, screen: ImageScreen, floor: LineIdx) -> usize {
        let mut n = 0;
        for p in self.placements[..self.live].iter_mut() {
            // A relative placement follows its parent after the reflow.
            if p.is_empty() || p.screen != screen || p.kitty.parent.is_relative() {
                continue;
            }
            p.staged = match p.line.since(floor) {
                Some(r) => {
                    n += 1;
                    Staged::From(r)
                }
                None => Staged::Idle,
            };
        }
        n
    }

    /// Map the staged placements on one line of a reflow: the line's first
    /// `rows` rows from `from`, and `land`, where a cell of it -- a row and a
    /// column in it -- lands. Each placement asks by the cell its row began
    /// with when it was placed, and keeps where that cell landed. Called
    /// before the line is copied, while its cells can still be read.
    pub fn follow_line(&mut self, from: Rows, rows: Rows, land: &dyn Fn(Rows, Col) -> (Rows, Col)) {
        let end = from.index() + rows.index();
        for p in self.placements[..self.live].iter_mut() {
            match p.staged {
                Staged::From(r) if (from.index()..end).contains(&r.index()) => {
                    let (row, at) = land(r, p.follows);
                    p.staged = Staged::To(row, at);
                }
                _ => {}
            }
        }
    }

    /// Leave a follow the reflow never ran: every staged placement stays
    /// where it was. For a reflow that returned before re-cutting anything,
    /// which [`ImageStore::follow_end`] would read as every line dropped.
    pub fn follow_cancel(&mut self) {
        for p in self.placements[..self.live].iter_mut() {
            p.staged = Staged::Idle;
        }
    }

    /// Write the mapped placements back as lines from `floor` -- the same
    /// oldest retained line the staging counted from, which a reflow keeps as
    /// its origin -- and drop, counted, the ones no line took. Returns how
    /// many were dropped.
    pub fn follow_end(&mut self, floor: LineIdx) -> usize {
        let mut n = 0;
        for p in 0..self.live {
            match self.placements[p].staged {
                Staged::Idle => continue,
                Staged::To(r, at) => {
                    self.placements[p].line = floor.plus(r);
                    self.placements[p].follows = at;
                    self.placements[p].staged = Staged::Idle;
                }
                Staged::From(_) => {
                    self.placements[p].staged = Staged::Idle;
                    self.unplace(PlacementId::from_index(p));
                    self.placements_expired += 1;
                    n += 1;
                }
            }
        }
        self.settle_relatives();
        self.rescan(ImageScreen::Primary);
        self.rescan(ImageScreen::Alternate);
        n
    }

    /// Free every image a write covers: a glyph or erase at absolute `line`,
    /// columns `[col0, col1)`, over `cell_w` by `cell_h` pixel cells. An image
    /// spans `ceil(h / cell_h)` rows by `ceil(w / cell_w)` cells from its
    /// anchor, and writing new content over any of them removes it -- the
    /// standard "text over a Sixel erases it", and what a previewer relies on
    /// to replace one preview with the next. Without it a previewer's images
    /// pile up at one cell until the store fills and every later preview is
    /// refused, drawn stacked and transparent-blended into garbage in the
    /// meantime. Zero cell dimensions (a headless caller that set none) free
    /// nothing. Returns how many placements were freed.
    pub fn overwrite(
        &mut self,
        screen: ImageScreen,
        line: LineIdx,
        col0: usize,
        col1: usize,
        cell_w: ImagePx,
        cell_h: ImagePx,
    ) -> usize {
        let (cw, ch) = (cell_w.index(), cell_h.index());
        if self.local_placed == 0 || cw == 0 || ch == 0 || col1 <= col0 {
            return 0;
        }
        // The write's row against the rows any image on this screen can
        // cover: from the first anchor down to the tallest image below the
        // last. Text written past them -- the common case, output after an
        // image -- is answered here and never scans.
        let Some(r) = self.reach[screen.slot()] else {
            return 0;
        };
        let below = Rows::of_count(self.tallest.index().div_ceil(ch));
        if line < r.first || line >= r.last.plus(below) {
            return 0;
        }
        let wl = usize::try_from(line.value()).unwrap_or(usize::MAX);
        let mut freed = 0;
        for p in 0..self.live {
            let slot = self.placements[p];
            if slot.is_empty() || slot.screen != screen {
                continue;
            }
            let Some(i) = slot.image.index() else {
                continue;
            };
            let img = self.slots[i];
            // A kitty image is not erased by text: "The other commands to
            // erase text must have no effect on graphics"
            // (`[[source: kitty-graphics]]`), and one under the text, at a
            // negative z, is there to be written over.
            if img.is_empty()
                || !matches!(
                    img.owner,
                    ImageOwner::Local | ImageOwner::Regis | ImageOwner::Iterm
                )
            {
                continue;
            }
            let rows = img.height.index().div_ceil(ch);
            let cols = img.width.index().div_ceil(cw);
            let l0 = usize::try_from(slot.line.value()).unwrap_or(usize::MAX);
            let c0 = slot.col.index();
            // The write's row `wl` lands in the image's rows, and its column
            // span `[col0, col1)` overlaps the image's `[c0, c0 + cols)`.
            if wl >= l0 && wl < l0 + rows && col1 > c0 && col0 < c0 + cols {
                // **An iTerm2 picture loses the cells text lands on**, as
                // iTerm2's image characters are replaced one at a time.
                if img.owner == ImageOwner::Iterm {
                    freed += self.clear_cells_of(p, i, wl - l0, (col0, col1), (cw, ch));
                    continue;
                }
                if img.owner == ImageOwner::Regis {
                    let cleared = self.clear_page_cells(
                        slot.image,
                        wl - l0,
                        col0.saturating_sub(c0),
                        col1 - c0,
                        cw,
                        ch,
                    );
                    self.unlit(slot.image, cleared);
                    if self.free_if_unlit(slot.image) {
                        freed += 1;
                    }
                    continue;
                }
                // **A Sixel's fill is written over as a VT340's bitmap is**:
                // text that lands on the fill alone, not on the cells the
                // data reached, clears the fill in the cells it writes, as
                // it clears a ReGIS page; text on the data frees the image.
                if let ImageGround::Filled { data_w, data_h } = img.ground {
                    let (rows, cols) = (data_h.index().div_ceil(ch), data_w.index().div_ceil(cw));
                    if wl >= l0 + rows || col1 <= c0 || col0 >= c0 + cols {
                        freed += self.clear_cells_of(p, i, wl - l0, (col0, col1), (cw, ch));
                        continue;
                    }
                }
                self.unplace(PlacementId::from_index(p));
                freed += 1;
            }
        }
        freed
    }

    /// **Clear the cells `[a, b)` of row `row` of placement `p`'s image,
    /// slot `i`**, a Sixel's, an embedder's or a ReGIS page's: what an
    /// erase does to the cells it covers and text written over a Sixel's
    /// fill does to it. Lowers the image's lit count, counting it the first
    /// time, and frees a Sixel with nothing left lit and a ReGIS page with
    /// nothing left lit. Returns how many placements or pages it freed.
    fn clear_cells_of(
        &mut self,
        p: usize,
        i: usize,
        row: usize,
        (a, b): (usize, usize),
        (cw, ch): (usize, usize),
    ) -> usize {
        let slot = self.placements[p];
        let img = self.slots[i];
        let c0 = slot.col.index();
        let lit = match (img.owner, img.lit) {
            (ImageOwner::Local | ImageOwner::Iterm, None) => {
                Some(self.lit_in(img, (0, 0, img.width.index(), img.height.index())))
            }
            (_, lit) => lit,
        };
        let cleared = self.clear_page_cells(slot.image, row, a.saturating_sub(c0), b - c0, cw, ch);
        let left = lit.map(|n| n.saturating_sub(cleared));
        self.slots[i].lit = left;
        let mut freed = 0;
        if matches!(img.owner, ImageOwner::Local | ImageOwner::Iterm) && left == Some(0) {
            self.unplace(PlacementId::from_index(p));
            freed += 1;
        }
        if self.free_if_unlit(slot.image) {
            freed += 1;
        }
        freed
    }

    /// **Clear the graphic pixels a text erase covers**: an erase, a shift of
    /// characters or a fill at absolute `line`, columns `[col0, col1)`, over
    /// `cell_w` by `cell_h` pixel cells. The VT330 and VT340 keep text and
    /// graphics in one bitmap, so a character position the terminal erases
    /// shows no graphic pixel afterwards; DEC STD 070's B.8.11 leaves the
    /// interaction to the device. A ReGIS page and a Sixel or an embedder's
    /// image are cleared in those cells, to [`Pixel::CLEAR`]; a Sixel every
    /// pixel of which is then clear is freed, as text written over it frees
    /// it, so a previewer that erases its preview frees the image. A kitty
    /// image is not touched: "The other commands to erase text must have no
    /// effect on graphics" (`[[source: kitty-graphics]]`). Returns how many
    /// placements were freed.
    pub fn erase(
        &mut self,
        screen: ImageScreen,
        line: LineIdx,
        col0: usize,
        col1: usize,
        cell_w: ImagePx,
        cell_h: ImagePx,
    ) -> usize {
        let (cw, ch) = (cell_w.index(), cell_h.index());
        if self.local_placed == 0 || cw == 0 || ch == 0 || col1 <= col0 {
            return 0;
        }
        let Some(r) = self.reach[screen.slot()] else {
            return 0;
        };
        let below = Rows::of_count(self.tallest.index().div_ceil(ch));
        if line < r.first || line >= r.last.plus(below) {
            return 0;
        }
        let wl = usize::try_from(line.value()).unwrap_or(usize::MAX);
        let mut freed = 0;
        for p in 0..self.live {
            let slot = self.placements[p];
            if slot.is_empty() || slot.screen != screen {
                continue;
            }
            let Some(i) = slot.image.index() else {
                continue;
            };
            let img = self.slots[i];
            if img.is_empty()
                || !matches!(
                    img.owner,
                    ImageOwner::Local | ImageOwner::Regis | ImageOwner::Iterm
                )
            {
                continue;
            }
            let rows = img.height.index().div_ceil(ch);
            let cols = img.width.index().div_ceil(cw);
            let l0 = usize::try_from(slot.line.value()).unwrap_or(usize::MAX);
            let c0 = slot.col.index();
            if wl < l0 || wl >= l0 + rows || col1 <= c0 || col0 >= c0 + cols {
                continue;
            }
            freed += self.clear_cells_of(p, i, wl - l0, (col0, col1), (cw, ch));
        }
        freed
    }

    /// **Move a ReGIS page's pixel rows with the lines a band moved**: the
    /// lines `[lo, hi)` of `screen` shifted `n` rows `way` -- IL, DL and a
    /// scroll inside a region -- so the page's rows on those lines go with
    /// them and the rows brought in blank are cleared, as the VT340 moves
    /// its bitmap with the text (vt340test,
    /// `[[source: vt340test-faketextcolor]]`: "Colorized text scrolls down
    /// properly with the screen. Tested with Esc M (reverse index) and
    /// with Esc [ M (delete line)"). The page stays anchored where it is:
    /// its rows outside the band do not move.
    fn shift_pages(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        cells: Option<((usize, usize), usize)>,
        n: Rows,
        way: BandMove,
    ) {
        let ch = self.cell_h.index();
        if ch == 0 || hi <= lo {
            return;
        }
        let mut moved = false;
        for p in 0..self.live {
            let slot = self.placements[p];
            if slot.is_empty() || slot.screen != screen {
                continue;
            }
            let Some(img) = slot.image.index().and_then(|i| self.slots.get(i)).copied() else {
                continue;
            };
            if img.is_empty() || img.owner != ImageOwner::Regis {
                continue;
            }
            let (w, h) = (img.width.index(), img.height.index());
            let since = |l: LineIdx| l.since(slot.line).map_or(0, |r| r.index());
            let (y0, y1) = ((since(lo) * ch).min(h), (since(hi) * ch).min(h));
            // The rectangle's columns of `cw`-pixel cells, from the page's
            // anchor column, or all of it.
            let c = slot.col.index();
            let (x0, x1) = match cells {
                None => (0, w),
                Some(((a, b), cw)) => (
                    (a.saturating_sub(c) * cw).min(w),
                    (b.saturating_sub(c) * cw).min(w),
                ),
            };
            if y0 >= y1 || x0 >= x1 {
                continue;
            }
            let k = n.index() * ch;
            // **Scaled or windowed, the plane's rows shown on the lines
            // move**, by the plane rows nearest the lines' height, and the
            // page's rows they are shown over with them: a plane pixel is a
            // block of page pixels and moves whole.
            if self.zoomed(slot.image).is_some() {
                let zy = usize::from(self.page_zoom.y.max(1));
                let (under, r) = plane_under(self.page_zoom, (x0, y0, x1, y1), (w, h));
                let before = self.lit_in(img, r);
                let kz = (k + zy / 2) / zy;
                if let (Some((px0, py0, px1, py1)), Some((_, plane))) = (under, self.page_plane) {
                    if let Some(pl) = plane.index().and_then(|i| self.slots.get(i)).copied() {
                        let stride = w.div_ceil(4) * 4;
                        let bytes = self.pixels[pl.start()..pl.end()].as_mut_bytes();
                        if let Some(bytes) = bytes.get_mut(px0..) {
                            let pw = px1.min(w) - px0;
                            shift_byte_rows(bytes, stride, pw, (py0, py1), kz, way);
                            for y in py0..py1 {
                                if let Some(row) = bytes.get_mut(y * stride..y * stride + pw) {
                                    for b in row {
                                        *b &= !crate::regis::MARK;
                                    }
                                }
                            }
                        }
                    }
                }
                self.shift_rows(img.start() + r.0, w, r.2 - r.0, (r.1, r.3), kz * zy, way);
                let after = self.lit_in(img, r);
                if let Some(s) = slot.image.index().and_then(|i| self.slots.get_mut(i)) {
                    s.lit = s
                        .lit
                        .map(|n| n.saturating_sub(before).saturating_add(after));
                }
                self.drew_page(slot.image);
                self.free_if_unlit(slot.image);
                moved = true;
                continue;
            }
            let before = self.lit_in(img, (x0, y0, x1, y1));
            self.shift_rows(img.start() + x0, w, x1 - x0, (y0, y1), k, way);
            if let Some((page, plane)) = self.page_plane {
                if page == slot.image {
                    if let Some(pl) = plane.index().and_then(|i| self.slots.get(i)).copied() {
                        let stride = w.div_ceil(4) * 4;
                        let bytes = self.pixels[pl.start()..pl.end()].as_mut_bytes();
                        if let Some(bytes) = bytes.get_mut(x0..) {
                            shift_byte_rows(bytes, stride, x1 - x0, (y0, y1), k, way);
                            // The rows moved keep no wide stroke's marks.
                            for y in y0..y1 {
                                if let Some(row) = bytes.get_mut(y * stride..y * stride + x1 - x0) {
                                    for b in row {
                                        *b &= !crate::regis::MARK;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // The rows the band dropped and brought in, lit before and not
            // after: the page's count, over the pixels the move copied.
            let after = self.lit_in(img, (x0, y0, x1, y1));
            self.unlit(slot.image, before.saturating_sub(after));
            self.drew_page(slot.image);
            self.free_if_unlit(slot.image);
            moved = true;
        }
        if moved {
            self.moved(Drew::Stamped);
        }
    }

    /// Stamps ReGIS page `page` written ([`ImageStore::drew`]), and the
    /// plane it is drawn from with it when it is the page being drawn.
    fn drew_page(&mut self, page: ImageId) {
        let plane = self.page_plane.filter(|&(p, _)| p == page);
        for i in [page.index(), plane.and_then(|(_, pl)| pl.index())]
            .into_iter()
            .flatten()
        {
            self.drew(i);
        }
    }

    /// Rows `[y0, y1)` of the `w`-pixel image at `at` moved `k` rows
    /// `way` within that span, the rows left behind cleared.
    fn shift_rows(
        &mut self,
        at: usize,
        stride: usize,
        w: usize,
        (y0, y1): (usize, usize),
        k: usize,
        way: BandMove,
    ) {
        let row = |y: usize| at + y * stride..at + y * stride + w;
        match way {
            BandMove::Up => {
                for y in y0..y1 {
                    match y + k < y1 {
                        true => self.pixels.copy_within(row(y + k), at + y * stride),
                        false => self.pixels[row(y)].fill(Pixel::CLEAR),
                    }
                }
            }
            BandMove::Down => {
                for y in (y0..y1).rev() {
                    match y >= y0 + k {
                        true => self.pixels.copy_within(row(y - k), at + y * stride),
                        false => self.pixels[row(y)].fill(Pixel::CLEAR),
                    }
                }
            }
        }
    }

    /// **A picture's frames' rows `[y0, y1)` of columns `[x0, x1)` moved
    /// `k` rows `way`**, as [`ImageStore::shift_rows`] moves a whole
    /// frame's, the rows left behind cleared: in the picture's own span,
    /// its canvas moved and its row map with it, so every frame after is
    /// drawn moved and no room beside it is needed (`Shape::shift`). Its
    /// lit count is made again through the map.
    fn shift_rects(
        &mut self,
        i: usize,
        cols: (usize, usize),
        rows: (usize, usize),
        k: usize,
        way: BandMove,
    ) {
        let s = self.slots[i];
        self.move_rects(i, cols, rows, k, way);
        if s.lit.is_some() {
            let (w, h) = (s.width.index(), s.height.index());
            self.slots[i].lit = Some(self.lit_in(s, (0, 0, w, h)));
        }
    }

    /// Whether placement `s` shows a Sixel or an embedder's image across a
    /// side margin of the columns `[l, r1)` of `cw`-pixel cells: some of its
    /// columns inside and some outside.
    fn across(&self, s: PlacementSlot, (l, r1): (usize, usize), cw: usize) -> bool {
        let Some(img) = s.image.index().and_then(|i| self.slots.get(i)) else {
            return false;
        };
        if img.is_empty() || !matches!(img.owner, ImageOwner::Local | ImageOwner::Iterm) || cw == 0
        {
            return false;
        }
        let (c0, c1) = (
            s.col.index(),
            s.col.index() + img.width.index().div_ceil(cw),
        );
        c0 < r1 && c1 > l && (c0 < l || c1 > r1)
    }

    /// **Split each image across a side margin that a rectangle scroll
    /// moves**: one whose anchor row is in the band `[lo, hi)` and whose
    /// columns cross `l` or `r1`. The part inside the margins is copied
    /// into an image of its own, placed where it was drawn, for the band's
    /// move to take; the original keeps the rest, its pixels inside cleared,
    /// and is freed if none is left. A part with nothing lit is not copied.
    /// The part then moves its whole height by its anchor, as a whole
    /// image in a band does. Refused for want of a slot or an arena gap
    /// (counted as [`ImageStore::store`] counts), the original's pixels
    /// inside the margins move `n` rows `way` within it instead, only its
    /// rows inside the band: pixels a move takes past the image's top,
    /// moving up, or past the band's bottom or the image's, whichever
    /// comes first, moving down, are lost.
    #[allow(clippy::too_many_arguments)]
    fn split_across(
        &mut self,
        screen: ImageScreen,
        lo: LineIdx,
        hi: LineIdx,
        (l, r1): (usize, usize),
        cw: usize,
        n: Rows,
        way: BandMove,
    ) {
        let ch = self.cell_h.index();
        if ch == 0 || cw == 0 {
            return;
        }
        for p in 0..self.live {
            let s = self.placements[p];
            if s.is_empty() || s.screen != screen || s.line < lo || s.line >= hi {
                continue;
            }
            if !self.across(s, (l, r1), cw) {
                continue;
            }
            let Some(i) = s.image.index() else {
                continue;
            };
            let img = self.slots[i];
            let (w, h, c0) = (img.width.index(), img.height.index(), s.col.index());
            let (x0, x1) = (((l.max(c0) - c0) * cw).min(w), ((r1 - c0) * cw).min(w));
            if x0 >= x1 {
                continue;
            }
            let moved = self.lit_in(img, (x0, 0, x1, h));
            if moved == 0 {
                continue;
            }
            let pw = x1 - x0;
            // An animation is not split: its pixels inside the margins
            // move within it, every frame, as when no piece is stored. A
            // piece of a picture that keeps its register numbers keeps
            // the piece's, so a later redefinition recolours both parts.
            let piece = match img.anim.animated() {
                true => None,
                false => {
                    let pw16 = ImagePx::of(u16::try_from(pw).unwrap_or(u16::MAX));
                    let span = pw * h + img.plane.words(pw * h);
                    let at = self.lowest_gap(span);
                    self.store_span(at, pw16, img.height, img.alpha, img.plane)
                }
            };
            let placed = piece.map(|id| {
                (
                    id,
                    self.place(id, screen, s.line, Col::at_index(l.max(c0)), s.z),
                )
            });
            // The original's pixels inside the margins move or are cleared
            // either way.
            self.drew(i);
            match placed {
                Some((id, pid)) if !pid.is_none() => {
                    if let Some(j) = id.index() {
                        self.drew(j);
                    }
                    let to = id.index().map_or(0, |j| self.slots[j].start());
                    for y in 0..h {
                        let from = img.start() + y * w;
                        self.pixels.copy_within(from + x0..from + x1, to + y * pw);
                        self.pixels[from + x0..from + x1].fill(Pixel::CLEAR);
                    }
                    if img.plane == Plane::Registers {
                        // Bytes, from the original's plane to the piece's.
                        let (src, dst) = ((img.start() + w * h) * 4, (to + pw * h) * 4);
                        let bytes = self.pixels.as_mut_bytes();
                        for y in 0..h {
                            let row = src + y * w;
                            bytes.copy_within(row + x0..row + x1, dst + y * pw);
                        }
                    }
                    if let Some(j) = id.index() {
                        self.slots[j].lit = Some(moved);
                    }
                    let left = match img.lit {
                        Some(k) => k.saturating_sub(moved),
                        None => self.lit_in(img, (0, 0, w, h)),
                    };
                    self.slots[i].lit = Some(left);
                    if left == 0 {
                        self.unplace(PlacementId::from_index(p));
                    }
                }
                other => {
                    if let Some((id, _)) = other {
                        self.free(id);
                    }
                    let since = |x: LineIdx| x.since(s.line).map_or(0, |r| r.index());
                    let (y0, y1) = ((since(lo) * ch).min(h), (since(hi) * ch).min(h));
                    if img.anim.layout() == frames::FrameLayout::Rects {
                        self.shift_rects(i, (x0, x1), (y0, y1), n.index() * ch, way);
                        continue;
                    }
                    for k in 0..img.anim.frame_count() as usize {
                        let at = img.start() + k * img.area() + x0;
                        self.shift_rows(at, w, pw, (y0, y1), n.index() * ch, way);
                    }
                    // The register numbers move with the pixels they name.
                    if img.plane == Plane::Registers {
                        let at = (img.start() + w * h) * 4;
                        let bytes = &mut self.pixels.as_mut_bytes()[at..at + w * h];
                        if let Some(b) = bytes.get_mut(x0..) {
                            shift_byte_rows(b, w, pw, (y0, y1), n.index() * ch, way);
                        }
                    }
                    if img.lit.is_some() {
                        let after = self.lit_in(img, (x0, 0, x1, h));
                        self.unlit(s.image, moved.saturating_sub(after));
                    }
                }
            }
        }
        self.moved(Drew::Stamped);
    }

    fn is_regis(&self, s: PlacementSlot) -> bool {
        s.image
            .index()
            .and_then(|i| self.slots.get(i))
            .is_some_and(|i| i.owner == ImageOwner::Regis)
    }

    fn free_slot(&self) -> Option<usize> {
        self.slots.iter().position(|s| s.is_empty())
    }

    /// The lowest free slot: among the slots from
    /// [`ImageStore::free_from`] to [`ImageStore::live`] first, else the
    /// one at `live`, else none -- the table is full.
    fn free_placement(&self) -> Option<usize> {
        let from = self.free_from.min(self.live);
        self.placements[from..self.live]
            .iter()
            .position(|p| p.is_empty())
            .map(|i| from + i)
            .or((self.live < self.place_cap).then_some(self.live))
    }

    /// **Free slot `p`**: emptied, counted out of the live placements, and
    /// the free-slot search moved back to it if it is lower. Its image's
    /// count is the caller's.
    fn vacate(&mut self, p: usize) {
        let local = self.placements[p]
            .image
            .index()
            .and_then(|i| self.slots.get(i))
            .is_some_and(|s| {
                matches!(
                    s.owner,
                    ImageOwner::Local | ImageOwner::Regis | ImageOwner::Iterm
                )
            });
        if local {
            self.local_placed = self.local_placed.saturating_sub(1);
        }
        if self.placements[p].kitty.parent.is_relative() {
            self.relatives = self.relatives.saturating_sub(1);
        }
        let on = &mut self.placed_on[self.placements[p].screen.slot()];
        *on = on.saturating_sub(1);
        self.index_remove(p);
        self.placements[p] = PlacementSlot::EMPTY;
        self.placed = self.placed.saturating_sub(1);
        self.free_from = self.free_from.min(p);
    }

    /// **Lower [`ImageStore::live`] past the free slots below it**, after a
    /// slot is freed: each step is a slot the walks no longer visit, so the
    /// trimming over a table's life costs no more than its placements did.
    ///
    /// **The relative placements a removal left with no parent go here
    /// too** ([`ImageStore::sweep_orphans`]), since every removal ends in
    /// a trim.
    fn trim(&mut self) {
        if self.relatives > 0 {
            self.sweep_orphans();
        }
        while self.live > 0 && self.placements[self.live - 1].is_empty() {
            self.live -= 1;
        }
    }

    /// How many placements the table can hold: the slots it was lent, or
    /// half the index's usable entries if fewer.
    pub fn placement_slots(&self) -> usize {
        self.place_cap
    }

    /// Whether the placement table has a free slot: what
    /// [`ImageStore::place`] refuses without, for a stream that decides a
    /// placement's outcome before it reserves the image.
    pub(crate) fn placement_free(&self) -> bool {
        self.free_placement().is_some()
    }

    /// The lowest offset at which `area` pixels fit in a gap between live spans,
    /// or `None` if the arena has no such gap: where [`ImageStore::store`]
    /// puts an image, and where a Sixel decoded in its claim moves to. Free space is the gaps between
    /// live slots, so this reclaims every freed span with no free list to keep:
    /// a candidate offset is bumped past any span it overlaps until a full pass
    /// finds none, which converges because the candidate only rises and is
    /// bounded by the arena length.
    pub(crate) fn lowest_gap(&self, area: usize) -> Option<usize> {
        self.lowest_gap_among(area, |s| !s.is_empty())
    }

    /// [`ImageStore::lowest_gap`] with the spans `live` picks taken and the
    /// rest free: what a gap would be were the others deleted.
    fn lowest_gap_among(&self, area: usize, live: impl Fn(&ImageSlot) -> bool) -> Option<usize> {
        let mut cand: usize = 0;
        loop {
            let end = cand.checked_add(area)?;
            if end > self.pixels.len() {
                return None;
            }
            let mut bumped = false;
            for s in self.slots.iter() {
                if !live(s) {
                    continue;
                }
                // Overlap of [cand, end) with the live span [start, end).
                if cand < s.end() && s.start() < end && s.end() > cand {
                    cand = s.end();
                    bumped = true;
                }
            }
            if !bumped {
                return Some(cand);
            }
        }
    }
}

fn pid_index(pid: PlacementId) -> Option<usize> {
    usize::try_from(pid.0).ok()?.checked_sub(1)
}

/// A cell offset split at the screen's edge: the cell, clamped at zero,
/// and how far past the edge it hangs, what a relative placement "Negative
/// values move left and up" put there is drawn by.
fn hang(n: i64) -> (usize, usize) {
    match usize::try_from(n) {
        Ok(n) => (n, 0),
        Err(_) => (0, usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX)),
    }
}

#[cfg(test)]
mod since_tests {
    use super::*;

    /// **An image written after an epoch reads as written since it, and
    /// only that image** ([`ImageStore::since`]): two images stored, the
    /// epoch taken, the second's pixels marked written (`complete`, which
    /// moves the epoch for it). The first is the same, the second redrawn;
    /// the first freed is gone, and gone still once another image takes
    /// its slot, which its `born` tells apart. The control: the epoch moved.
    #[test]
    fn an_image_written_after_an_epoch_reads_as_written_since_it_alone() {
        let mut pixels = [Pixel::CLEAR; 64];
        let mut slots = [ImageSlot::EMPTY; 4];
        let mut placements = [PlacementSlot::EMPTY; 4];
        let mut index = [PlacementId::NONE; 8];
        let mut s = ImageStore::new(&mut pixels, &mut slots, &mut placements, &mut index);
        let two = ImagePx::of(2);
        let a = s
            .store(two, two, ImageAlpha::OpaqueOrClear)
            .expect("A stored")
            .0;
        let b = s
            .store(two, two, ImageAlpha::OpaqueOrClear)
            .expect("B stored")
            .0;
        let (a_born, b_born) = (s.born(a).expect("A's age"), s.born(b).expect("B's age"));
        let then = s.generation();
        assert_eq!(s.since(a, a_born, then), ImageSince::Same);
        assert_eq!(s.since(b, b_born, then), ImageSince::Same);
        s.complete(b, ImageAlpha::OpaqueOrClear);
        assert_ne!(s.generation(), then, "the control: the epoch moved");
        assert_eq!(s.since(a, a_born, then), ImageSince::Same, "A not written");
        assert_eq!(s.since(b, b_born, then), ImageSince::Redrawn, "B written");
        s.free(a);
        assert_eq!(s.since(a, a_born, then), ImageSince::Gone, "A freed");
        let c = s
            .store(two, two, ImageAlpha::OpaqueOrClear)
            .expect("C stored")
            .0;
        assert_eq!(c, a, "the premise: C takes A's slot");
        assert_eq!(
            s.since(a, a_born, then),
            ImageSince::Gone,
            "A's id holds another image"
        );
    }

    /// **The epoch wrapping between two stamps reads right**: counted back
    /// from the epoch now, a stamp taken after `then` is at or after it on
    /// either side of the wrap, one taken before is not.
    #[test]
    fn a_stamp_reads_after_an_epoch_across_the_wrap() {
        let (then, now) = (ImageGen(u32::MAX - 2), ImageGen(5));
        assert!(then.at_or_after(then, now), "then itself");
        assert!(
            ImageGen(u32::MAX).at_or_after(then, now),
            "after, before the wrap"
        );
        assert!(ImageGen(3).at_or_after(then, now), "after, past the wrap");
        assert!(now.at_or_after(then, now), "now");
        assert!(!ImageGen(u32::MAX - 3).at_or_after(then, now), "before");
    }

    /// **The epoch moves in one place**, [`ImageStore::moved`], which names
    /// the images each move wrote ([`Drew`]): nowhere in the store's code
    /// is it assigned otherwise, so no write to an image's pixels moves it
    /// without stamping that image. A source check over `image.rs` and the
    /// frames' two files, with a control: the one assignment is found.
    #[test]
    fn the_epoch_moves_only_through_moved() {
        let needle = concat!("self.", "epoch = ");
        let files = [
            ("image.rs", include_str!("image.rs")),
            ("image/frames.rs", include_str!("image/frames.rs")),
            (
                "image/frames/records.rs",
                include_str!("image/frames/records.rs"),
            ),
        ];
        let mut found = 0;
        for (name, src) in files {
            for (at, _) in src.match_indices(needle) {
                found += 1;
                let head = src[..at].rfind("fn ").map(|f| &src[f..at]);
                assert!(
                    head.is_some_and(|h| h.starts_with("fn moved(")),
                    "{name}: the epoch assigned outside ImageStore::moved"
                );
            }
        }
        assert_eq!(found, 1, "the control: the one assignment, in moved");
    }
}
