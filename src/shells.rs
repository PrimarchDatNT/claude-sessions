//! The layout of a session's shells in the tool window (src/toolwin.rs): tabs, each one pane or panes split right and
//! down to any depth. Only the layout, whatever a pane is (`P`: app::Pane, a terminal): what starts, draws and ends the
//! shells is the app's.
use eframe::egui::{Rect, pos2};
use serde::{Deserialize, Serialize};

/// the line between two panes, px
pub const BAR: f32 = 1.0;

pub trait HasId {
    fn id(&self) -> u64;
}

/// A session's shells: `groups` are the tabs of the tool window, `sel` the one shown.
pub struct Shells<P> {
    pub groups: Vec<Group<P>>,
    pub sel: usize,
}

/// One tab: its panes, and the one that has (or last had) the keyboard.
pub struct Group<P> {
    pub root: Node<P>,
    pub focus: u64,
}

pub enum Node<P> {
    Pane(P),
    Split(Box<Split<P>>),
}

/// Two parts beside each other, or one over the other (`down`); `at`: the first one's share.
pub struct Split<P> {
    pub down: bool,
    pub at: f32,
    pub a: Node<P>,
    pub b: Node<P>,
}

/// The line between two parts of a split, to drag: the way to the split from the root (false: its first part, true: its
/// second), where the line is, and the split's whole area.
pub struct Bar {
    pub path: Vec<bool>,
    pub rect: Rect,
    pub down: bool,
    pub area: Rect,
}

impl<P> Default for Shells<P> {
    fn default() -> Self {
        Shells { groups: vec![], sel: 0 }
    }
}

impl<P: HasId> Node<P> {
    fn collect<'a>(&'a self, out: &mut Vec<&'a P>) {
        match self {
            Node::Pane(p) => out.push(p),
            Node::Split(s) => {
                s.a.collect(out);
                s.b.collect(out);
            }
        }
    }

    fn collect_mut<'a>(&'a mut self, out: &mut Vec<&'a mut P>) {
        match self {
            Node::Pane(p) => out.push(p),
            Node::Split(s) => {
                s.a.collect_mut(out);
                s.b.collect_mut(out);
            }
        }
    }

    /// The panes, left to right and top to bottom.
    pub fn panes(&self) -> Vec<&P> {
        let mut out = vec![];
        self.collect(&mut out);
        out
    }

    /// Pane `id` split in two, `new` its second part.
    fn split(self, id: u64, down: bool, new: &mut Option<P>) -> Node<P> {
        match self {
            Node::Pane(p) if p.id() == id => match new.take() {
                Some(n) => Node::Split(Box::new(Split { down, at: 0.5, a: Node::Pane(p), b: Node::Pane(n) })),
                None => Node::Pane(p),
            },
            Node::Pane(p) => Node::Pane(p),
            Node::Split(s) => {
                let Split { down: d, at, a, b } = *s;
                Node::Split(Box::new(Split { down: d, at, a: a.split(id, down, new), b: b.split(id, down, new) }))
            }
        }
    }

    /// The tree without pane `id` (put into `out`): its sibling takes the space. None: it was the only pane.
    fn without(self, id: u64, out: &mut Option<P>) -> Option<Node<P>> {
        match self {
            Node::Pane(p) if p.id() == id => {
                *out = Some(p);
                None
            }
            Node::Pane(p) => Some(Node::Pane(p)),
            Node::Split(s) => {
                let Split { down, at, a, b } = *s;
                match (a.without(id, out), b.without(id, out)) {
                    (Some(a), Some(b)) => Some(Node::Split(Box::new(Split { down, at, a, b }))),
                    (one, other) => one.or(other),
                }
            }
        }
    }

    /// The split at `path` divided at `at`.
    pub fn set_at(&mut self, path: &[bool], at: f32) {
        let Node::Split(s) = self else { return };
        match path.split_first() {
            None => s.at = share(at),
            Some((false, rest)) => s.a.set_at(rest, at),
            Some((true, rest)) => s.b.set_at(rest, at),
        }
    }
}

/// no part of a split gets smaller than a tenth of it (NaN, from an area of no size: the middle)
fn share(at: f32) -> f32 {
    if at.is_nan() { 0.5 } else { at.clamp(0.1, 0.9) }
}

/// Where each pane of `root` goes in `area` (by id), and the lines between them.
pub fn rects<P: HasId>(root: &Node<P>, area: Rect) -> (Vec<(u64, Rect)>, Vec<Bar>) {
    fn place<P: HasId>(n: &Node<P>, area: Rect, path: &mut Vec<bool>, panes: &mut Vec<(u64, Rect)>, bars: &mut Vec<Bar>) {
        let s = match n {
            Node::Pane(p) => return panes.push((p.id(), area)),
            Node::Split(s) => s,
        };
        let (a, bar, b);
        if s.down {
            let y = area.top() + ((area.height() - BAR).max(0.0) * share(s.at)).round();
            a = Rect::from_min_max(area.min, pos2(area.right(), y));
            bar = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + BAR));
            b = Rect::from_min_max(pos2(area.left(), y + BAR), area.max);
        } else {
            let x = area.left() + ((area.width() - BAR).max(0.0) * share(s.at)).round();
            a = Rect::from_min_max(area.min, pos2(x, area.bottom()));
            bar = Rect::from_min_max(pos2(x, area.top()), pos2(x + BAR, area.bottom()));
            b = Rect::from_min_max(pos2(x + BAR, area.top()), area.max);
        }
        bars.push(Bar { path: path.clone(), rect: bar, down: s.down, area });
        for (second, part, rect) in [(false, &s.a, a), (true, &s.b, b)] {
            path.push(second);
            place(part, rect, path, panes, bars);
            path.pop();
        }
    }
    let (mut panes, mut bars) = (vec![], vec![]);
    place(root, area, &mut vec![], &mut panes, &mut bars);
    (panes, bars)
}

impl<P: HasId> Shells<P> {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Every pane of every tab.
    pub fn panes(&self) -> Vec<&P> {
        self.groups.iter().flat_map(|g| g.root.panes()).collect()
    }

    pub fn panes_mut(&mut self) -> Vec<&mut P> {
        let mut out = vec![];
        for g in &mut self.groups {
            g.root.collect_mut(&mut out);
        }
        out
    }

    pub fn get(&self, id: u64) -> Option<&P> {
        self.panes().into_iter().find(|p| p.id() == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut P> {
        self.panes_mut().into_iter().find(|p| p.id() == id)
    }

    /// The tab shown.
    pub fn shown(&self) -> Option<&Group<P>> {
        self.groups.get(self.sel)
    }

    /// The pane the keyboard goes to.
    pub fn focused(&self) -> Option<&P> {
        let g = self.shown()?;
        g.root.panes().into_iter().find(|p| p.id() == g.focus)
    }

    /// The tab pane `id` is in.
    fn group_of(&self, id: u64) -> Option<usize> {
        self.groups.iter().position(|g| g.root.panes().iter().any(|p| p.id() == id))
    }

    /// Pane `id` gets the keyboard; its tab is shown.
    pub fn focus(&mut self, id: u64) {
        if let Some(i) = self.group_of(id) {
            self.sel = i;
            self.groups[i].focus = id;
        }
    }

    /// A tab of its own for `p`, after the others, shown.
    pub fn add(&mut self, p: P) {
        self.groups.push(Group { focus: p.id(), root: Node::Pane(p) });
        self.sel = self.groups.len() - 1;
    }

    /// Pane `at` split, `p` right of it or below; `p` gets the keyboard. Err: no such pane, `p` back.
    pub fn split(&mut self, at: u64, down: bool, p: P) -> Result<(), P> {
        let Some(i) = self.group_of(at) else { return Err(p) };
        let focus = p.id();
        let g = self.groups.remove(i);
        let root = g.root.split(at, down, &mut Some(p));
        self.groups.insert(i, Group { root, focus });
        self.sel = i;
        Ok(())
    }

    /// Takes pane `id` out: its sibling gets the space, the pane before it the keyboard; an empty tab goes.
    pub fn remove(&mut self, id: u64) -> Option<P> {
        let i = self.group_of(id)?;
        let g = self.groups.remove(i);
        let k = g.root.panes().iter().position(|p| p.id() == id).unwrap_or(0);
        let mut out = None;
        if let Some(root) = g.root.without(id, &mut out) {
            let focus = if g.focus == id { root.panes().get(k.saturating_sub(1)).map_or(0, |p| p.id()) } else { g.focus };
            self.groups.insert(i, Group { root, focus });
        } else if i < self.sel || self.sel == self.groups.len() {
            self.sel = self.sel.saturating_sub(1);
        }
        out
    }
}

// ---------------------------------------------------------------- kept across a restart (tabs.json)

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
enum SavedNode {
    /// a shell the keeper holds: its session there, its folder
    Pane { sid: u64, cwd: String },
    Split { down: bool, at: f32, a: Box<SavedNode>, b: Box<SavedNode> },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct SavedGroup {
    root: SavedNode,
    /// which of its panes has the keyboard
    focus: usize,
}

/// A session's shells in tabs.json: the restarted app takes them back into the same places.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SavedShells {
    groups: Vec<SavedGroup>,
    sel: usize,
}

impl SavedShells {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// The keeper's sessions in it.
    pub fn sids(&self) -> Vec<u64> {
        fn walk(n: &SavedNode, out: &mut Vec<u64>) {
            match n {
                SavedNode::Pane { sid, .. } => out.push(*sid),
                SavedNode::Split { a, b, .. } => {
                    walk(a, out);
                    walk(b, out);
                }
            }
        }
        let mut out = vec![];
        for g in &self.groups {
            walk(&g.root, &mut out);
        }
        out
    }
}

impl<P: HasId> Shells<P> {
    /// The layout, each pane as `f` names it (its keeper session and folder); None leaves it out: a shell that lives
    /// inside the app ends with it.
    pub fn saved(&self, f: impl Fn(&P) -> Option<(u64, String)>) -> SavedShells {
        fn node<P: HasId>(n: &Node<P>, f: &impl Fn(&P) -> Option<(u64, String)>) -> Option<SavedNode> {
            match n {
                Node::Pane(p) => f(p).map(|(sid, cwd)| SavedNode::Pane { sid, cwd }),
                Node::Split(s) => match (node(&s.a, f), node(&s.b, f)) {
                    (Some(a), Some(b)) => Some(SavedNode::Split { down: s.down, at: s.at, a: Box::new(a), b: Box::new(b) }),
                    (a, b) => a.or(b),
                },
            }
        }
        let groups = self.groups.iter().filter_map(|g| {
            let focus = g.root.panes().into_iter().filter(|p| f(p).is_some()).position(|p| p.id() == g.focus).unwrap_or(0);
            Some(SavedGroup { root: node(&g.root, &f)?, focus })
        });
        SavedShells { groups: groups.collect(), sel: self.sel }
    }

    /// The layout again, each pane as `f` brings it back; one it can't (its shell has ended) is left out.
    pub fn restore(saved: SavedShells, mut f: impl FnMut(u64, String) -> Option<P>) -> Shells<P> {
        fn node<P: HasId>(n: SavedNode, f: &mut impl FnMut(u64, String) -> Option<P>) -> Option<Node<P>> {
            match n {
                SavedNode::Pane { sid, cwd } => f(sid, cwd).map(Node::Pane),
                SavedNode::Split { down, at, a, b } => match (node(*a, f), node(*b, f)) {
                    (Some(a), Some(b)) => Some(Node::Split(Box::new(Split { down, at: share(at), a, b }))),
                    (a, b) => a.or(b),
                },
            }
        }
        let mut groups = vec![];
        for g in saved.groups {
            let Some(root) = node(g.root, &mut f) else { continue };
            let panes = root.panes();
            let focus = panes.get(g.focus.min(panes.len() - 1)).map_or(0, |p| p.id());
            groups.push(Group { root, focus });
        }
        let sel = saved.sel.min(groups.len().saturating_sub(1));
        Shells { groups, sel }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    #[derive(Debug, PartialEq)]
    struct P(u64);
    impl HasId for P {
        fn id(&self) -> u64 {
            self.0
        }
    }

    fn ids(s: &Shells<P>) -> Vec<Vec<u64>> {
        s.groups.iter().map(|g| g.root.panes().iter().map(|p| p.0).collect()).collect()
    }

    /// 1 | 2 over 3
    fn three() -> Shells<P> {
        let mut s = Shells::default();
        s.add(P(1));
        s.split(1, false, P(2)).unwrap();
        s.split(2, true, P(3)).unwrap();
        s
    }

    #[test]
    fn splits_nest_and_closing_gives_the_space_back() {
        let mut s = three();
        assert_eq!(ids(&s), [[1, 2, 3]]);
        assert_eq!(s.split(9, false, P(4)), Err(P(4)), "split a pane that isn't there");
        assert_eq!(s.remove(2), Some(P(2)));
        assert_eq!(ids(&s), [[1, 3]]);
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(201.0, 100.0));
        let (r, _) = rects(&s.groups[0].root, area);
        assert_eq!(r, [(1, Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0))), (3, Rect::from_min_size(pos2(101.0, 0.0), vec2(100.0, 100.0)))]);
        assert_eq!(s.remove(2), None);
    }

    #[test]
    fn the_focus_moves_to_the_neighbour() {
        let mut s = three();
        assert_eq!(s.focused(), Some(&P(3)), "a new pane has the keyboard");
        s.remove(3);
        assert_eq!(s.focused(), Some(&P(2)));
        s.focus(1);
        s.remove(2);
        assert_eq!(s.focused(), Some(&P(1)), "a pane closed beside the focused one leaves it be");
        // another tab, and a pane of the first one picked: its tab is shown
        s.add(P(4));
        assert_eq!((s.sel, s.focused()), (1, Some(&P(4))));
        s.focus(1);
        assert_eq!((s.sel, s.focused()), (0, Some(&P(1))));
        s.focus(77);
        assert_eq!((s.sel, s.focused()), (0, Some(&P(1))));
    }

    #[test]
    fn the_last_pane_gone_leaves_nothing() {
        let mut s = three();
        s.add(P(4));
        s.add(P(5));
        s.focus(4);
        // the tab before the one shown goes: the same one stays shown
        for id in [1, 2, 3] {
            s.remove(id);
        }
        assert_eq!((ids(&s), s.sel, s.focused()), (vec![vec![4], vec![5]], 0, Some(&P(4))));
        s.focus(5);
        s.remove(5);
        assert_eq!((s.sel, s.focused()), (0, Some(&P(4))));
        s.remove(4);
        assert!(s.is_empty() && s.focused().is_none() && s.shown().is_none());
        s.add(P(6));
        assert_eq!(s.focused(), Some(&P(6)));
    }

    #[test]
    fn rects_fill_the_area() {
        let mut s = three();
        s.groups[0].root.set_at(&[], 0.25);
        s.groups[0].root.set_at(&[true], 7.0); // past the edge: held to 0.9
        s.groups[0].root.set_at(&[false, true], 0.3); // no split there
        s.groups[0].root.set_at(&[true], f32::NAN);
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(801.0, 301.0));
        let (panes, bars) = rects(&s.groups[0].root, area);
        let size = |r: &Rect| r.width() * r.height();
        let sum: f32 = panes.iter().map(|(_, r)| size(r)).chain(bars.iter().map(|b| size(&b.rect))).sum();
        assert_eq!(sum, size(&area));
        assert_eq!(panes[0].1.width(), 200.0);
        assert_eq!(panes[1].1.height(), 150.0);
        assert_eq!(bars.iter().map(|b| (b.path.clone(), b.down)).collect::<Vec<_>>(), [(vec![], false), (vec![true], true)]);
        assert!(panes.iter().all(|(_, r)| area.contains_rect(*r)));
        // no room at all: nothing negative
        let (panes, _) = rects(&s.groups[0].root, Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 0.0)));
        assert!(panes.iter().all(|(_, r)| r.width() >= -BAR && r.height() >= -BAR), "{panes:?}");
    }

    #[test]
    fn a_layout_comes_back_without_the_shells_that_ended() {
        let mut s = three();
        s.add(P(4));
        s.add(P(5));
        s.focus(3);
        s.groups[0].root.set_at(&[], 0.3);
        // the keeper's id of pane n is 100 + n; 5 runs inside the app
        let saved = s.saved(|p| (p.0 != 5).then(|| (100 + p.0, format!("/dir{}", p.0))));
        let saved: SavedShells = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let mut dirs = vec![];
        let back = Shells::restore(saved.clone(), |sid, cwd| {
            dirs.push(cwd);
            Some(P(sid))
        });
        assert_eq!((ids(&back), back.sel, back.focused()), (vec![vec![101, 102, 103], vec![104]], 0, Some(&P(103))));
        assert_eq!(dirs, ["/dir1", "/dir2", "/dir3", "/dir4"]);
        assert!(matches!(&back.groups[0].root, Node::Split(s) if s.at == 0.3 && !s.down));
        // 103 has ended meanwhile, and 101
        let back = Shells::restore(saved.clone(), |sid, _| (sid != 103 && sid != 101).then_some(P(sid)));
        assert_eq!((ids(&back), back.focused()), (vec![vec![102], vec![104]], Some(&P(102))));
        assert!(Shells::restore(saved, |_, _| None::<P>).is_empty());
        // a file from before shells
        assert!(serde_json::from_str::<SavedShells>("{}").unwrap().is_empty());
    }
}
