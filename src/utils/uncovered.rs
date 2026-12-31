use super::{Physical, Rectangle};

/// What is left of an area once the opaque regions in front have been taken out of it.
///
/// Going through the elements from front to back, every opaque region is subtracted once, and only from
/// what it touches. Subtracting all the regions in front from each element instead costs the square of the
/// number of elements.
///
/// The pieces never overlap, and two of them that make a rectangle are joined: otherwise a pile of windows,
/// each cutting what the ones in front left, ends in thousands of slivers.
///
/// It is exact up to [`MAX_PIECES`] pieces. Past that nothing else is taken out: something covered counts as
/// uncovered, which only costs painting it, and a client cannot slow everything down with thousands of tiny
/// opaque regions. It never has anything outside of what was put in it.
#[derive(Debug, Default)]
pub struct Uncovered {
    rects: Vec<Rectangle<i32, Physical>>,
    /// The pieces being cut, only while cutting them.
    cut: Vec<Rectangle<i32, Physical>>,
}

/// How many pieces [`Uncovered`] keeps before it settles for the box around them.
const MAX_PIECES: usize = 1024;

/// How much wider than the largest one an opaque region can be without counting, see
/// [`Uncovered::worth_covering`].
const THIN_RIM: i32 = 32;

impl Uncovered {
    /// Start again with `area`, nothing of it covered.
    pub fn reset(&mut self, area: impl IntoIterator<Item = Rectangle<i32, Physical>>) {
        self.rects.clear();
        self.rects.extend(area.into_iter().filter(|rect| !rect.is_empty()));
    }

    /// Whether everything is covered.
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// The rectangles that are not covered.
    pub fn rects(&self) -> &[Rectangle<i32, Physical>] {
        &self.rects
    }

    /// The parts of `rect` that are not covered.
    pub fn within(
        &self,
        rect: Rectangle<i32, Physical>,
    ) -> impl Iterator<Item = Rectangle<i32, Physical>> + '_ {
        let (left, top) = (rect.loc.x, rect.loc.y);
        let (right, bottom) = edges(rect);
        self.rects.iter().filter_map(move |piece| {
            let (piece_right, piece_bottom) = edges(*piece);
            let (x0, y0) = (piece.loc.x.max(left), piece.loc.y.max(top));
            let (x1, y1) = (piece_right.min(right), piece_bottom.min(bottom));
            (x1 > x0 && y1 > y0).then(|| Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()))
        })
    }

    /// Put `rect` back, whatever part of it was covered. The rectangles still do not overlap.
    pub fn uncover(&mut self, rect: Rectangle<i32, Physical>) {
        if !rect.is_empty() {
            self.cut_out(rect);
            self.push(rect);
        }
    }

    /// Take out the opaque regions of one element, but for the ones that are not
    /// [worth it](Self::worth_covering).
    ///
    /// For drawing from back to front: what is left uncovered by mistake is drawn and then covered by the
    /// element itself, a few pixels that are not worth cutting everything behind in small pieces.
    pub fn cover_with_element(&mut self, regions: impl Iterator<Item = Rectangle<i32, Physical>> + Clone) {
        Self::worth_covering(regions).for_each(|rect| self.cover(rect));
    }

    /// The largest of `regions` and the ones that add to it more than a thin rim: rounded corners are declared
    /// as many almost equal rectangles.
    pub fn worth_covering(
        regions: impl Iterator<Item = Rectangle<i32, Physical>> + Clone,
    ) -> impl Iterator<Item = Rectangle<i32, Physical>> {
        let largest = regions
            .clone()
            .max_by_key(|rect| rect.size.w as i64 * rect.size.h as i64);
        let (x0, y0) = largest.map_or((0, 0), |rect| (rect.loc.x, rect.loc.y));
        let (x1, y1) = largest.map_or((0, 0), edges);
        let others = regions.filter(move |rect| {
            let (right, bottom) = edges(*rect);
            let rim = (x0 - rect.loc.x).max(y0 - rect.loc.y).max(right - x1).max(bottom - y1);
            rim > THIN_RIM
        });
        largest.into_iter().chain(others)
    }

    /// Add `rect`, that does not overlap any piece, joining it with the ones it makes a rectangle with.
    fn push(&mut self, mut rect: Rectangle<i32, Physical>) {
        let mut index = 0;
        while index < self.rects.len() {
            let piece = self.rects[index];
            let (right, bottom) = edges(rect);
            let (piece_right, piece_bottom) = edges(piece);
            let same_columns = piece.loc.x == rect.loc.x && piece_right == right;
            let same_rows = piece.loc.y == rect.loc.y && piece_bottom == bottom;
            if (same_columns && (piece_bottom == rect.loc.y || bottom == piece.loc.y))
                || (same_rows && (piece_right == rect.loc.x || right == piece.loc.x))
            {
                rect = rect.merge(piece);
                self.rects.swap_remove(index);
                // It is larger now, it may fit one already seen
                index = 0;
            } else {
                index += 1;
            }
        }
        self.rects.push(rect);
    }

    /// Take `rect` out.
    pub fn cover(&mut self, rect: Rectangle<i32, Physical>) {
        if self.rects.len() <= MAX_PIECES {
            self.cut_out(rect);
        }
    }

    /// Take `rect` out, whatever the pieces there are.
    fn cut_out(&mut self, rect: Rectangle<i32, Physical>) {
        if rect.is_empty() {
            return;
        }
        let (left, top) = (rect.loc.x, rect.loc.y);
        let (right, bottom) = edges(rect);

        let mut cut = std::mem::take(&mut self.cut);
        self.rects.retain(|piece| {
            let (x0, y0) = (piece.loc.x, piece.loc.y);
            let (x1, y1) = edges(*piece);
            let touches = x0 < right && x1 > left && y0 < bottom && y1 > top;
            if touches {
                cut.push(*piece);
            }
            !touches
        });
        for piece in cut.drain(..) {
            let (x0, y0) = (piece.loc.x, piece.loc.y);
            let (x1, y1) = edges(piece);
            let (inner_top, inner_bottom) = (y0.max(top), y1.min(bottom));
            let mut keep = |x0: i32, y0: i32, x1: i32, y1: i32| {
                if x1 > x0 && y1 > y0 {
                    self.push(Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()));
                }
            };
            keep(x0, y0, x1, inner_top);
            keep(x0, inner_top, left, inner_bottom);
            keep(right, inner_top, x1, inner_bottom);
            keep(x0, inner_bottom, x1, y1);
        }
        self.cut = cut;
    }
}

fn edges(rect: Rectangle<i32, Physical>) -> (i32, i32) {
    (
        rect.loc.x.saturating_add(rect.size.w),
        rect.loc.y.saturating_add(rect.size.h),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: i32 = 32;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn times(rects: impl IntoIterator<Item = Rectangle<i32, Physical>>) -> Vec<u8> {
        let mut pixels = vec![0; (SIDE * SIDE) as usize];
        for rect in rects {
            assert!(!rect.is_empty());
            for y in rect.loc.y..rect.loc.y + rect.size.h {
                for x in rect.loc.x..rect.loc.x + rect.size.w {
                    pixels[(y * SIDE + x) as usize] += 1;
                }
            }
        }
        pixels
    }

    #[test]
    fn too_many_pieces_are_not_cut_more() {
        let areas = [rect(0, 0, 4000, 9), rect(0, 20, 4000, 9)];
        let mut uncovered = Uncovered::default();
        uncovered.reset(areas);
        for i in 0..2000 {
            uncovered.cover(rect(2 * i + 1, 4, 1, 1));
            assert!(uncovered.rects().len() <= MAX_PIECES + 4);
        }
        // Nothing that is uncovered is lost
        for i in 0..2000 {
            assert_eq!(uncovered.within(rect(2 * i, 4, 1, 1)).count(), 1);
        }
        // Nor is there anything that was not in the areas: it would be painted without being damaged
        assert_eq!(uncovered.within(rect(0, 9, 4000, 11)).count(), 0);
        // What is put back does not overlap what there is
        uncovered.uncover(rect(0, 0, 4000, 29));
        assert_eq!(uncovered.rects(), [rect(0, 0, 4000, 29)]);
    }

    #[test]
    fn what_is_put_back_is_there_once() {
        let mut uncovered = Uncovered::default();
        uncovered.uncover(rect(2, 2, 10, 10));
        uncovered.cover(rect(4, 4, 4, 4));
        uncovered.uncover(rect(0, 5, 20, 2));
        uncovered.uncover(rect(0, 0, 0, 4));
        let expected = times([rect(2, 2, 10, 2), rect(2, 4, 2, 1), rect(8, 4, 4, 1), rect(0, 5, 20, 2)]
            .into_iter()
            .chain([rect(2, 7, 2, 1), rect(8, 7, 4, 1), rect(2, 8, 10, 4)]));
        assert_eq!(times(uncovered.rects().iter().copied()), expected);
    }

    #[test]
    fn the_same_as_subtracting_one_by_one() {
        let mut seed = 1u64;
        let mut next = move |max: i32| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % max as u64) as i32
        };
        for _ in 0..300 {
            let area = [rect(0, 0, SIDE / 2, SIDE), rect(SIDE / 2, 4, SIDE / 2, SIDE - 4)];
            let mut uncovered = Uncovered::default();
            uncovered.reset(area);
            let mut opaque = Vec::new();
            for _ in 0..12 {
                let (x, y) = (next(SIDE), next(SIDE));
                let new = rect(x, y, next(SIDE - x + 1), next(SIDE - y + 1));
                uncovered.cover(new);
                opaque.push(new);
                let slow = Rectangle::subtract_rects_many(area, opaque.iter().copied());
                assert_eq!(times(uncovered.rects().iter().copied()), times(slow.iter().copied()));
                assert_eq!(uncovered.is_empty(), slow.is_empty());

                let seen = rect(next(SIDE - 1), next(SIDE - 1), 7, 9);
                let slow = slow.into_iter().filter_map(|piece| piece.intersection(seen));
                assert_eq!(
                    times(uncovered.within(seen)),
                    times(slow.filter(|piece| !piece.is_empty()))
                );
            }
        }
    }
}
