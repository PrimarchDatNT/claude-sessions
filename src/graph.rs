//! The commit graph beside the log (src/gitui.rs): a lane per line of history, its colour kept along the first parent.
//! No drawing here.
use crate::git::Commit;
use std::collections::HashMap;

/// how many colours the lanes take turns with
pub const COLOURS: usize = 8;

/// A commit's row: the lanes that come in at its top, the one it is on, and those that leave at its bottom.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Row {
    pub at: usize,
    pub colour: usize,
    /// by lane: (it ends in this commit, its colour); None: the lane is free here
    pub before: Vec<Option<(bool, usize)>>,
    /// to each parent: (its lane, the line's colour)
    pub to: Vec<(usize, usize)>,
    pub width: usize,
}

/// The index of each commit by its hash.
pub fn index(commits: &[Commit]) -> HashMap<&str, usize> {
    commits.iter().enumerate().map(|(i, c)| (c.hash.as_str(), i)).collect()
}

/// The rows of `list` (newest first, each before its parents, no parent left out but the oldest ones').
pub fn lanes<'a>(list: impl Iterator<Item = &'a Commit>) -> Vec<Row> {
    let mut lanes: Vec<Option<(&str, usize)>> = vec![];
    let mut next = 0;
    let mut colour = || {
        next += 1;
        (next - 1) % COLOURS
    };
    let mut out = vec![];
    for c in list {
        let before: Vec<_> = lanes.iter().map(|l| l.map(|(h, col)| (h == c.hash, col))).collect();
        let (at, col) = match lanes.iter().position(|l| l.is_some_and(|(h, _)| h == c.hash)) {
            Some(at) => (at, lanes[at].map_or(0, |l| l.1)),
            None => (lanes.iter().position(Option::is_none).unwrap_or(lanes.len()), colour()),
        };
        for l in lanes.iter_mut().filter(|l| l.is_some_and(|(h, _)| h == c.hash)) {
            *l = None;
        }
        let mut to = vec![];
        for (k, p) in c.parents.iter().enumerate() {
            // a first parent another lane (further right) waits for too: this line goes on straight down, and both end there
            let there = lanes.iter().position(|l| l.is_some_and(|(h, _)| h == p)).filter(|&j| k > 0 || j < at);
            let j = there.unwrap_or_else(|| {
                let free = || lanes.iter().enumerate().position(|(x, l)| l.is_none() && x != at);
                let j = if k == 0 { at } else { free().unwrap_or(lanes.len().max(at + 1)) };
                if lanes.len() <= j {
                    lanes.resize(j + 1, None);
                }
                lanes[j] = Some((p, if k == 0 { col } else { colour() }));
                j
            });
            to.push((j, if k == 0 { col } else { lanes[j].map_or(col, |l| l.1) }));
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        out.push(Row { at, colour: col, width: (at + 1).max(before.len()).max(lanes.len()), before, to });
    }
    out
}

/// Which commits `from` holds: itself and all before it.
pub fn reach(commits: &[Commit], by: &HashMap<&str, usize>, from: &str) -> Vec<bool> {
    let mut has = vec![false; commits.len()];
    let mut todo: Vec<usize> = by.get(from).copied().into_iter().collect();
    while let Some(i) = todo.pop() {
        if !std::mem::replace(&mut has[i], true) {
            todo.extend(commits[i].parents.iter().filter_map(|p| by.get(p.as_str())));
        }
    }
    has
}

/// Which commits hold commit `i`: itself and those made on top of it (they come before it in the list).
pub fn holders(commits: &[Commit], by: &HashMap<&str, usize>, i: usize) -> Vec<bool> {
    let mut has = vec![false; commits.len()];
    has[i] = true;
    for k in (0..i).rev() {
        has[k] = commits[k].parents.iter().any(|p| by.get(p.as_str()).is_some_and(|&p| has[p]));
    }
    has
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "m ab": commit m with the parents a and b
    fn history(l: &[&str]) -> Vec<Commit> {
        l.iter()
            .map(|l| {
                let (h, p) = l.split_once(' ').unwrap_or((l, ""));
                Commit { hash: h.into(), parents: p.chars().map(String::from).collect(), ..Commit::default() }
            })
            .collect()
    }

    #[test]
    fn lanes_of_a_merge() {
        // m merges s into a's line; both start from r
        let c = history(&["m as", "s r", "a r", "r"]);
        let r = lanes(c.iter());
        assert_eq!(r.iter().map(|r| r.at).collect::<Vec<_>>(), [0, 1, 0, 0]);
        assert_eq!(r[0], Row { at: 0, colour: 0, before: vec![], to: vec![(0, 0), (1, 1)], width: 2 });
        assert_eq!(r[1], Row { at: 1, colour: 1, before: vec![Some((false, 0)), Some((true, 1))], to: vec![(1, 1)], width: 2 });
        // a's parent is the one s's lane waits for already: a's line stays straight, and both end in it
        assert_eq!(r[2].to, [(0, 0)]);
        assert_eq!(r[3], Row { at: 0, colour: 0, before: vec![Some((true, 0)), Some((true, 1))], to: vec![], width: 2 });
    }

    #[test]
    fn a_lane_is_reused() {
        // two branches one after the other: the second takes the lane the first left
        let c = history(&["m as", "s a", "a n", "n bt", "t b", "b"]);
        let r = lanes(c.iter());
        assert_eq!(r.iter().map(|r| r.width).max(), Some(2));
        assert_ne!(r[1].colour, r[4].colour, "each branch its colour");
        // two heads, an octopus merge, a parent older than what was read: nothing breaks
        let c = history(&["x r", "o abc", "c r", "b r", "a z", "r q"]);
        let r = lanes(c.iter());
        assert_eq!(r[1].to.len(), 3);
        assert!(r.iter().all(|r| r.at < r.width && r.to.iter().all(|t| t.0 < r.width)));
    }

    #[test]
    fn what_a_branch_holds_and_which_hold_a_commit() {
        let c = history(&["m as", "x a", "s r", "a r", "r"]);
        let by = index(&c);
        assert_eq!(reach(&c, &by, "x"), [false, true, false, true, true]);
        assert_eq!(reach(&c, &by, "nowhere"), [false; 5]);
        assert_eq!(holders(&c, &by, 2), [true, false, true, false, false]);
        assert_eq!(holders(&c, &by, 4), [true; 5]);
    }
}
