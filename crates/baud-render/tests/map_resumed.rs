//! **A glyph map split from its entries between frames and resumed over
//! them answers as the map kept whole does** ([`GlyphMap::into_parts`],
//! [`GlyphMap::resume`]): over a recorded session, after every read, both
//! hold the same entries -- so every probe answers the same -- under the
//! same generation, with the same counts, reach and cells drawn whole, and
//! their walks list the same candidates.

mod support;

use baud_domain::Rows;
use baud_font::Face;
use baud_render::{Candidate, GlyphMap, MapKept, Renderer, Resolved, StyleStamp};
use support::{font, recording, renderer, replay};

/// One map's frame state: the renditions synced and the walk's candidates.
struct Side {
    styles: Vec<Resolved>,
    stamp: StyleStamp,
    candidates: Vec<Candidate>,
}

impl Side {
    fn new() -> Side {
        Side {
            styles: Vec::new(),
            stamp: StyleStamp::default(),
            candidates: Vec::new(),
        }
    }

    /// `map` walked over `t`'s screen, as a whole frame walks it.
    fn walk(&mut self, map: &mut GlyphMap<'_>, r: &mut Renderer<'_, '_>, t: &baud_core::Term<'_>) {
        if self.styles.len() != t.styles().one().len() {
            self.styles = vec![Resolved::default(); t.styles().one().len()];
            self.stamp = StyleStamp::default();
        }
        r.sync_styles(t, &mut self.styles, &mut self.stamp);
        map.ensure(t, t.view(Rows::ZERO), &self.styles, r, &mut self.candidates);
    }
}

/// `name` replayed through a map kept whole and one split and resumed at
/// every read, compared after each.
fn resumed_answers_as_whole(name: &str) {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).expect("the face")];
    let (mut r_whole, mut r_split) = (renderer(&faces), renderer(&faces));
    let mut backing_whole = GlyphMap::backing();
    let mut backing_split = GlyphMap::backing();
    let mut whole = GlyphMap::over(&mut backing_whole);
    let mut kept: Option<MapKept> = Some(GlyphMap::over(&mut backing_split).into_parts().1);
    let (mut side_whole, mut side_split) = (Side::new(), Side::new());
    let mut reads = 0usize;
    replay(&recording(name), |t, i| {
        side_whole.walk(&mut whole, &mut r_whole, t);
        let mut split = GlyphMap::resume(&mut backing_split, kept.take().expect("kept"));
        side_split.walk(&mut split, &mut r_split, t);
        assert!(
            split.entries() == whole.entries(),
            "{name} read {i}: the entries"
        );
        assert_eq!(split.generation(), whole.generation(), "{name} read {i}");
        assert_eq!(
            format!("{:?}", split.stats()),
            format!("{:?}", whole.stats()),
            "{name} read {i}: the counts"
        );
        assert_eq!(split.reach(), whole.reach(), "{name} read {i}: the reach");
        assert_eq!(split.several(), whole.several(), "{name} read {i}");
        assert_eq!(
            side_split.candidates, side_whole.candidates,
            "{name} read {i}: the candidates"
        );
        kept = Some(split.into_parts().1);
        reads += 1;
    });
    assert!(reads > 1, "{name}: more than one read");
    assert!(
        whole.entries().iter().any(|e| *e != GlyphMap::backing()[0]),
        "{name}: the map holds entries"
    );
}

#[test]
fn a_resumed_map_answers_every_lookup_the_unsplit_map_did() {
    resumed_answers_as_whole("utf8/cat-cjk.raw");
    resumed_answers_as_whole("utf8/vim-unicode.raw");
}
