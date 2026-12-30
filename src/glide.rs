//! The wheel's steps as a slide. A terminal moves by whole lines, and so does Claude's full-screen view, which moves its
//! own text and says nothing of it. So the rows drawn are compared with the ones before: the part that moved (not the
//! input box and the status lines below it) is drawn from where it was, and slides to its place in about 0.1 s, as
//! egui's own lists do. Rows are known by their keys (0: an empty one), as in the terminal's row cache.

use std::collections::VecDeque;

/// Never this many lines behind: turned faster than that, the rest is a jump.
const BEHIND: f32 = 12.0;

#[derive(Default)]
pub struct Glide {
    /// the rows as last given
    last: Vec<u64>,
    /// how far below its place the part that moves is drawn, in lines (above it: less than 0)
    off: f32,
    /// the screen rows of that part
    top: usize,
    bottom: usize,
    /// rows that left it, still seen sliding out over its top or its bottom, the nearest first
    above: VecDeque<u64>,
    below: VecDeque<u64>,
}

impl Glide {
    /// The rows now on screen, `dt` s after the last ones. `wheel`: turned a moment ago, so rows that moved slide.
    pub fn step(&mut self, rows: &[u64], wheel: bool, dt: f32) {
        if self.last != rows {
            let moved = if wheel && self.last.len() == rows.len() { shift(&self.last, rows) } else { None };
            match moved {
                Some((top, bottom, by)) => self.moved(top, bottom, by),
                // something else is there now
                None if self.off != 0.0 && changed(&self.last, rows, self.top, self.bottom) * 2 > self.bottom - self.top => self.stop(),
                None => {}
            }
            self.last.clear();
            self.last.extend_from_slice(rows);
        }
        if self.off != 0.0 {
            self.off *= 1.0 - eframe::egui::emath::exponential_smooth_factor(0.9, 0.1, dt);
            if self.off.abs() < 0.03 {
                self.stop();
            }
        }
    }

    pub fn stop(&mut self) {
        self.off = 0.0;
        self.above.clear();
        self.below.clear();
    }

    /// Nothing drawn before is on screen now: the next rows are the first.
    pub fn forget(&mut self) {
        self.stop();
        self.last.clear();
    }

    pub fn sliding(&self) -> bool {
        self.off != 0.0
    }

    /// The rows of the part that slides, while one does.
    pub fn part(&self) -> std::ops::Range<usize> {
        if self.sliding() { self.top..self.bottom } else { 0..0 }
    }

    /// How far below its place (in lines) screen row `row` is drawn.
    pub fn offset(&self, row: usize) -> f32 {
        if self.part().contains(&row) { self.off } else { 0.0 }
    }

    /// The rows sliding out: each one's key and the screen row (some of it past the part's edge) it is drawn at.
    pub fn leaving(&self) -> impl Iterator<Item = (u64, f32)> + '_ {
        let above = self.above.iter().enumerate().map(|(k, r)| (*r, self.top as f32 - 1.0 - k as f32 + self.off));
        above.chain(self.below.iter().enumerate().map(|(k, r)| (*r, self.bottom as f32 + k as f32 + self.off)))
    }

    /// Rows top..bottom moved up by `by` lines (down: less than 0).
    fn moved(&mut self, top: usize, bottom: usize, by: i32) {
        if self.sliding() {
            // the same part, an empty row at its edge more or less
            (self.top, self.bottom) = (self.top.min(top), self.bottom.max(bottom));
        } else {
            (self.top, self.bottom) = (top, bottom);
        }
        let n = (by.unsigned_abs() as usize).min(self.bottom - self.top);
        let (out, into, rows) = if by > 0 {
            (&mut self.above, &mut self.below, self.top..self.top + n)
        } else {
            (&mut self.below, &mut self.above, self.bottom - n..self.bottom)
        };
        into.drain(..n.min(into.len()));
        for k in 0..n {
            out.push_front(self.last[if by > 0 { rows.start + k } else { rows.end - 1 - k }]);
        }
        self.off = (self.off + by as f32).clamp(-BEHIND, BEHIND).clamp(-(self.below.len() as f32), self.above.len() as f32);
        self.above.truncate(self.off.max(0.0).ceil() as usize);
        self.below.truncate((-self.off).max(0.0).ceil() as usize);
    }
}

fn changed(old: &[u64], new: &[u64], top: usize, bottom: usize) -> usize {
    (top..bottom).filter(|&i| old.get(i) != new.get(i)).count()
}

/// The rows (top..bottom) that moved between two screens, and by how many lines up (down: less than 0). None: most of
/// what changed didn't just move.
fn shift(old: &[u64], new: &[u64]) -> Option<(usize, usize, i32)> {
    let lo = (0..new.len()).find(|&i| old[i] != new[i])?;
    let hi = (lo..new.len()).rev().find(|&i| old[i] != new[i])? + 1;
    let from = |i: usize, by: i32| usize::try_from(i as i32 + by).ok().filter(|j| (lo..hi).contains(j) && old[*j] == new[i]);
    // text that came from another row; not what is in its place still (an input box's two edges look the same)
    let came = |i: usize, by: i32| new[i] != 0 && new[i] != old[i] && from(i, by).is_some();
    let most = (hi - lo) as i32 - 1;
    let (mut best, mut rows) = (0, 0);
    for by in (1..=most).flat_map(|d| [d, -d]) {
        let n = (lo..hi).filter(|&i| came(i, by)).count();
        if n > rows {
            (best, rows) = (by, n);
        }
    }
    let mut first = (lo..hi).find(|&i| came(i, best))?;
    let mut last = (lo..hi).rev().find(|&i| came(i, best))?;
    let text = (first..=last).filter(|&i| new[i] != 0).count();
    if rows < 3 || rows * 2 < text {
        return None;
    }
    // with the empty rows at its ends, and the rows that came in where it moved from
    while first > lo && new[first - 1] == 0 && from(first - 1, best).is_some() {
        first -= 1;
    }
    while last + 1 < hi && new[last + 1] == 0 && from(last + 1, best).is_some() {
        last += 1;
    }
    let d = best.unsigned_abs() as usize;
    let (top, bottom) = if best > 0 { (first, (last + 1 + d).min(hi)) } else { (first.saturating_sub(d).max(lo), last + 1) };
    Some((top, bottom, best))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude's view: a title, 20 rows of the conversation from its line `at` (every fifth empty), an input box and a
    /// status line of its own.
    fn view(at: u64, status: u64) -> Vec<u64> {
        let talk = (at..at + 20).map(|l| if l % 5 == 0 { 0 } else { 1000 + l });
        [7].into_iter().chain(talk).chain([1, 2, 1, status]).collect()
    }

    /// What is drawn, by the line it is drawn at (to a tenth): the part that slides, and the rows leaving it.
    fn drawn(g: &Glide, rows: &[u64]) -> Vec<(u64, f32)> {
        let part = g.part();
        let mut v: Vec<(u64, f32)> = part.clone().map(|i| (rows[i], i as f32 + g.offset(i))).chain(g.leaving()).collect();
        v.retain(|(k, y)| *k != 0 && *y > part.start as f32 - 1.0 && *y < part.end as f32);
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v
    }

    #[test]
    fn finds_the_part_that_moved() {
        assert_eq!(shift(&view(50, 3), &view(53, 3)), Some((1, 21, 3)));
        assert_eq!(shift(&view(50, 3), &view(47, 3)), Some((1, 21, -3)));
        // the status line ticks meanwhile
        assert_eq!(shift(&view(50, 3), &view(51, 4)), Some((1, 21, 1)));
        // a rule in the conversation that looks like the input box's edge (row 21), and leaves the row 3 above it
        let (mut was, mut is) = (view(50, 3), view(47, 4));
        (was[18], is[21]) = (1, 1);
        assert_eq!(shift(&was, &is), Some((1, 21, -3)), "the box's edge stays");
        // another conversation, one line that changed, nothing
        assert_eq!(shift(&view(50, 3), &view(500, 3)), None);
        assert_eq!(shift(&view(50, 3), &view(50, 4)), None);
        assert_eq!(shift(&view(50, 3), &view(50, 3)), None);
        // the "Jump to bottom" that comes over a row in it
        let mut pill = view(47, 3);
        pill[19] = 99;
        assert_eq!(shift(&view(50, 3), &pill), Some((1, 21, -3)));
    }

    /// Every line stays where it was as the rows change, then goes to its place without a jump or a gap, whichever way
    /// the wheel goes meanwhile.
    #[test]
    fn slides_from_where_it_was() {
        let mut g = Glide::default();
        let mut rows = view(50, 3);
        g.step(&rows, false, 0.0);
        assert!(!g.sliding());
        let mut at: std::collections::HashMap<u64, f32> = (0..rows.len()).filter(|&i| rows[i] > 1000).map(|i| (rows[i], i as f32)).collect();
        for to in [53, 56, 54, 48, 51, 52] {
            for f in 0..4 {
                if f == 0 {
                    rows = view(to, 3 + to);
                }
                // no time passes as the rows change: all is where it was
                g.step(&rows, true, if f == 0 { 0.0 } else { 1.0 / 120.0 });
                let now = drawn(&g, &rows);
                for (key, y) in &now {
                    if let Some(was) = at.get(key) {
                        assert!((y - was).abs() < if f == 0 { 0.01 } else { 1.6 }, "to {to}, frame {f}: row {key} from {was} to {y}");
                    }
                }
                if g.sliding() {
                    // filled from edge to edge: a line is a line below the one before it, an empty one between at most
                    assert!(now.windows(2).all(|w| w[1].1 - w[0].1 < 2.01), "to {to}, frame {f}: a gap in {now:?}");
                    assert!(now[0].1 < 2.01 && now[now.len() - 1].1 > 18.99, "to {to}, frame {f}: {now:?}");
                    at = now.into_iter().collect();
                }
            }
        }
        for _ in 0..40 {
            g.step(&rows, true, 1.0 / 120.0);
        }
        assert!(!g.sliding() && g.leaving().next().is_none() && g.offset(5) == 0.0, "it comes to rest");
    }

    #[test]
    fn only_the_wheel_slides_and_never_far_behind() {
        let mut g = Glide::default();
        g.step(&view(50, 3), false, 0.0);
        g.step(&view(52, 3), false, 0.0);
        assert!(!g.sliding(), "Claude's own output stays as it was");
        for k in 1..10 {
            g.step(&view(52 + 6 * k, 3), true, 0.0);
            assert!(g.offset(5) <= BEHIND);
            assert!(g.leaving().count() <= BEHIND as usize);
        }
        // another tab's or a new screen's rows: at once
        g.step(&view(900, 3), true, 0.0);
        assert!(!g.sliding());
        g.step(&view(903, 3), true, 0.0);
        assert!(g.sliding());
        g.step(&view(906, 3)[..20], true, 0.0);
        assert!(!g.sliding(), "resized");
    }
}
