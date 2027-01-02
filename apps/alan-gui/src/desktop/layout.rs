//! Geometry in desktop points. The viewport and the map use the same extents.

pub(super) type Id = u64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Environment {
    Boot(String),
    Project(String, Option<crate::workstation::WorkstationPlacement>),
    Home(Option<crate::workstation::WorkstationPlacement>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Blank(Environment),
    RestoringSlot(String),
    Agent(String, String),
    Namespace(String),
    Diff(String),
    Record(String, String),
    Project(String),
    Monitor,
    Welcome,
    Settings,
    Quartermaster,
    Memory,
    ExternalWindow(String),
    Home,
}

impl Target {
    fn limit_width(&self, width: f32) -> f32 {
        if *self == Self::Monitor {
            width.clamp(244., 580.)
        } else {
            width.max(374.)
        }
    }

    pub fn boot(&self) -> Option<&str> {
        match self {
            Self::Agent(k, _) | Self::Record(k, _) | Self::Namespace(k) | Self::Diff(k) => Some(k),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tile {
    pub id: Id,
    pub target: Target,
    pub record: Option<super::records::Inspection>,
    pub diff_file: Option<String>,
    pub model: Option<crate::submissions::Selection>,
    pub hidden: bool,
    pub starting: bool,
    pub recovery_copy: bool,
    pub launch_preview: Option<String>,
    pub(super) width: Option<f32>,
    pub tag_widths: [f32; 2],
    pub restore_left: Option<f32>,
    pub reading: std::rc::Rc<std::cell::Cell<Option<f32>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Board {
    pub tiles: Vec<Tile>,
    pub active: Option<Id>,
    /// Navigation bookmark for an empty filter. Never a command target.
    pub filtered_from: Option<Id>,
    pub overview: bool,
    pub viewport: f32,
    pub look: crate::prefs::Look,
    serial: Id,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            tiles: vec![],
            active: None,
            filtered_from: None,
            overview: false,
            viewport: 1280.,
            look: Default::default(),
            serial: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Resize {
    id: Id,
    pub origin: f32,
    width: f32,
    room: f32,
    original: Option<f32>,
    restore_left: Option<f32>,
}

impl Resize {
    pub fn apply(self, b: &mut Board, dx: Option<f32>) {
        let max = b.viewport - 2. * b.gap();
        if let Some(t) = b.tiles.iter_mut().find(|t| t.id == self.id) {
            if let Some(dx) = dx {
                // A centered group grows on both sides until its margins run out.
                let extra = if self.room >= 0. {
                    dx.min(self.room / 2.)
                } else {
                    (dx - self.room).min(0.)
                };
                t.width = Some(t.target.limit_width(self.width + dx + extra).min(max));
                t.restore_left = None;
            } else {
                t.width = self.original;
                t.restore_left = self.restore_left;
            }
        }
    }
}

impl Board {
    pub fn open(&mut self, target: Target, another: bool) -> Id {
        self.open_from(self.active, target, another)
    }
    pub fn open_from(&mut self, source: Option<Id>, target: Target, another: bool) -> Id {
        let id = self
            .tiles
            .iter()
            .find(|t| {
                (!another || matches!(target, Target::Monitor | Target::Agent(..)))
                    && t.target == target
            })
            .map(|t| t.id)
            .unwrap_or_else(|| {
                self.serial += 1;
                let id = self.serial;
                // Negotiate at open time only. Once paired, neither tile
                // should reflow when a neighbor closes or leaves the scope.
                let from = self
                    .tiles
                    .iter()
                    .position(|t| Some(t.id) == source && !t.hidden);
                let index = if target == Target::Monitor {
                    0
                } else {
                    from.map_or(self.tiles.len(), |p| p + 1)
                };
                let width = from.filter(|_| target != Target::Monitor).map(|p| {
                    // Give back only the automatic first-screen gutters. A dragged
                    // or restored source keeps its width even when the pair overflows.
                    let original = self.preferred(&self.tiles[p].target, None);
                    if !matches!(target, Target::Record(..)) {
                        self.tiles[p].width.get_or_insert(original);
                    }
                    let src = &self.tiles[p];
                    let source_width = if src.width.is_none() && src.restore_left.is_none() {
                        original.max(src.tag_widths.iter().sum())
                    } else {
                        self.width(src)
                    };
                    let mut spare = self.pair_budget() - source_width;
                    // A third column is optional. Never take space away from a
                    // readable pair just to fit a sliver of the monitor.
                    if matches!(target, Target::Namespace(_) | Target::Record(..))
                        && self.visible().count() == 2
                        && let Some(monitor) = self
                            .visible()
                            .find(|t| t.target == Target::Monitor && t.id != self.tiles[p].id)
                    {
                        let rest = spare - self.width(monitor) - self.gap();
                        // The vertical Tape rail also works at the normal Tile
                        // minimum. Keep Monitor in view if the complete trio fits.
                        if matches!(target, Target::Record(..)) && rest >= target.limit_width(0.) {
                            return rest.min(680.);
                        }
                        if rest >= 512. {
                            spare = rest;
                        }
                    }
                    self.preferred(&target, Some(spare))
                });
                self.tiles.insert(
                    index,
                    Tile {
                        id,
                        target,
                        record: None,
                        diff_file: None,
                        model: None,
                        hidden: false,
                        starting: false,
                        recovery_copy: false,
                        launch_preview: None,
                        width,
                        tag_widths: [0.; 2],
                        restore_left: None,
                        reading: Default::default(),
                    },
                );
                id
            });
        self.select(id);
        id
    }
    // A launching draft, project or Root alias can resolve after Monitor
    // already opened this process. Keep the selected editor and its geometry.
    pub(super) fn coalesce_agent(&mut self, target: &Target) {
        if !matches!(target, Target::Agent(..)) {
            return;
        }
        let Some(keep) = self
            .tiles
            .iter()
            .filter(|t| &t.target == target)
            .max_by_key(|t| (Some(t.id) == self.active, !t.hidden))
            .map(|t| t.id)
        else {
            return;
        };
        let mut preview = None;
        let mut model = None;
        self.tiles.retain_mut(|t| {
            if &t.target != target || t.id == keep {
                return true;
            }
            preview = preview.take().or_else(|| t.launch_preview.take());
            model = model.take().or_else(|| t.model.take());
            false
        });
        if let Some(t) = self.tiles.iter_mut().find(|t| t.id == keep) {
            t.launch_preview = t.launch_preview.take().or(preview);
            t.model = t.model.take().or(model);
        }
    }
    pub fn select(&mut self, id: Id) {
        if let Some(tile) = self.tiles.iter_mut().find(|t| t.id == id) {
            tile.hidden = false;
            self.filtered_from = None;
            self.active = Some(id);
            self.overview = false;
        }
    }
    pub fn tile(&self, id: Id) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.id == id)
    }
    pub fn visible_where<'a>(
        &'a self,
        matches: impl Fn(&Tile) -> bool + 'a,
    ) -> impl Iterator<Item = &'a Tile> {
        self.tiles.iter().filter(move |t| !t.hidden && matches(t))
    }
    pub fn visible(&self) -> impl Iterator<Item = &Tile> {
        self.visible_where(|_| true)
    }
    pub fn dismiss_where(&mut self, id: Id, close: bool, matches: impl Fn(&Tile) -> bool) {
        let Some(index) = self.tiles.iter().position(|t| t.id == id) else {
            return;
        };
        if close {
            self.tiles.remove(index);
        } else {
            self.tiles[index].hidden = true;
        }
        if self.active == Some(id) {
            self.active = self.tiles[index..]
                .iter()
                .chain(self.tiles[..index].iter().rev())
                .find(|t| !t.hidden && matches(t))
                .map(|t| t.id);
        }
    }
    pub fn dismiss(&mut self, id: Id, close: bool) {
        self.dismiss_where(id, close, |_| true);
    }
    pub fn gap(&self) -> f32 {
        match self.look.gap {
            Some(n @ (4 | 6 | 8)) => f32::from(n),
            _ if self.look.compact || self.viewport <= 850. => 4.,
            _ => 6.,
        }
    }
    fn pair_budget(&self) -> f32 {
        self.viewport - 3. * self.gap()
    }
    fn preferred(&self, target: &Target, spare: Option<f32>) -> f32 {
        const FILE_MIN: f32 = 512.;
        let (min, ideal) = match target {
            Target::Monitor => return (self.viewport * 0.2).round().clamp(244., 320.),
            Target::Namespace(_) | Target::Record(..) => (FILE_MIN, 680.),
            Target::Diff(_) => (720., 880.),
            Target::Settings | Target::Quartermaster | Target::Memory => (800., 960.),
            Target::ExternalWindow(_) => (640., 960.),
            Target::Welcome => (760., 806.),
            // Leave room for a reference on smaller laptops. A full
            // reading column takes 776 points + two 14 pt insets and borders.
            _ => {
                return spare
                    .unwrap_or(self.pair_budget() - FILE_MIN)
                    .clamp(672., 806.);
            }
        };
        spare.unwrap_or(ideal).clamp(min, ideal)
    }
    fn automatic_width(&self, t: &Tile) -> f32 {
        // No speculative Files column on a fresh desk. Keep the reading
        // measure inside the tile, independent of the space around it.
        if matches!(
            t.target,
            Target::Blank(_) | Target::Agent(..) | Target::Project(_) | Target::ExternalWindow(_)
        ) {
            let usable = self.viewport - 2. * self.gap();
            match self.tiles.as_slice() {
                [_] => return usable,
                [a, b] => {
                    let other = if a.id == t.id { b } else { a };
                    if other.target == Target::Monitor {
                        let remaining = self.pair_budget() - self.width(other);
                        return if other.hidden || remaining < 672. {
                            usable
                        } else {
                            remaining
                        };
                    }
                }
                _ => {}
            }
        }
        self.preferred(&t.target, None)
    }
    pub fn width(&self, t: &Tile) -> f32 {
        let max = (self.viewport - 2. * self.gap()).max(1.);
        if t.restore_left.is_some() {
            return max;
        }
        t.target
            .limit_width(t.width.unwrap_or_else(|| self.automatic_width(t)))
            .max(t.tag_widths.iter().sum::<f32>())
            .min(max)
    }
    pub fn begin_resize(
        &self,
        id: Id,
        origin: f32,
        matches: impl Fn(&Tile) -> bool,
    ) -> Option<Resize> {
        let t = self.tile(id)?;
        Some(Resize {
            id,
            origin,
            width: self.width(t),
            room: self.viewport - self.span(matches),
            original: t.width,
            restore_left: t.restore_left,
        })
    }
    #[cfg(test)]
    pub fn resize(&mut self, id: Id, delta: f32) {
        self.begin_resize(id, 0., |_| true)
            .unwrap()
            .apply(self, Some(delta));
    }
    /// Keep the tile's on-screen leading edge, even if earlier tiles move
    /// while this one fills the viewport.
    pub fn toggle_fill(&mut self, id: Id, x: f32, matches: impl Fn(&Tile) -> bool) -> f32 {
        let Some(p) = self.tiles.iter().position(|t| t.id == id) else {
            return x;
        };
        let offset = match self.tiles[p].restore_left.take() {
            Some(left) => self.start_where(id, &matches) - left,
            None => {
                self.tiles[p].restore_left = Some(self.start_where(id, &matches) - x);
                x
            }
        };
        self.reveal_where(id, offset, matches)
    }
    pub fn retile(&mut self, matches: impl Fn(&Tile) -> bool) {
        let pair = self.visible_where(&matches).nth(1).is_some();
        let half = self.pair_budget() / 2.;
        for t in self.tiles.iter_mut().filter(|t| !t.hidden && matches(t)) {
            t.restore_left = None;
            t.width = (pair && t.target != Target::Monitor).then_some(half);
        }
    }
    fn span(&self, matches: impl Fn(&Tile) -> bool) -> f32 {
        self.gap()
            + self
                .visible_where(matches)
                .map(|t| self.width(t) + self.gap())
                .sum::<f32>()
    }
    pub fn inset(&self, matches: impl Fn(&Tile) -> bool) -> f32 {
        self.gap() + (self.viewport - self.span(matches)).max(0.) * 0.5
    }
    pub fn start_where(&self, id: Id, matches: impl Fn(&Tile) -> bool) -> f32 {
        self.inset(&matches)
            + self
                .visible_where(matches)
                .take_while(|t| t.id != id)
                .map(|t| self.width(t) + self.gap())
                .sum::<f32>()
    }
    #[cfg(test)]
    pub fn start(&self, id: Id) -> f32 {
        self.start_where(id, |_| true)
    }
    pub fn extent_where(&self, matches: impl Fn(&Tile) -> bool) -> f32 {
        self.span(matches).max(self.viewport)
    }
    #[cfg(test)]
    pub fn extent(&self) -> f32 {
        self.extent_where(|_| true)
    }
    /// Position and width on the Dock, including desktops that fit exactly.
    pub fn dock_viewport_where(
        &self,
        offset: f32,
        track: f32,
        scoped: bool,
        matches: impl Fn(&Tile) -> bool,
    ) -> Option<(f32, f32)> {
        if self.overview
            || (!scoped && self.active.is_none())
            || self.visible_where(&matches).next().is_none()
        {
            return None;
        }
        let extent = self.extent_where(&matches);
        let width = track * (self.viewport / extent);
        Some(((track * (offset / extent)).clamp(0., track - width), width))
    }
    #[cfg(test)]
    pub fn dock_viewport(&self, offset: f32, track: f32) -> Option<(f32, f32)> {
        self.dock_viewport_where(offset, track, false, |_| true)
    }
    pub fn reveal_where(&self, id: Id, x: f32, matches: impl Fn(&Tile) -> bool) -> f32 {
        let Some(t) = self.tile(id).filter(|t| !t.hidden && matches(t)) else {
            return 0.;
        };
        let left = self.start_where(id, &matches) - self.gap();
        let right = left + self.width(t) + 2. * self.gap();
        x.max(right - self.viewport)
            .min(left)
            .clamp(0., self.extent_where(&matches) - self.viewport)
    }
    #[cfg(test)]
    pub fn reveal(&self, id: Id, x: f32) -> f32 {
        self.reveal_where(id, x, |_| true)
    }
    pub fn move_by_where(&mut self, id: Id, delta: f32, matches: impl Fn(&Tile) -> bool) {
        let Some(from) = self.tiles.iter().position(|t| t.id == id) else {
            return;
        };
        if self.tiles[from].hidden || !matches(&self.tiles[from]) {
            return;
        }
        let x = self.start_where(id, &matches) + self.width(&self.tiles[from]) * 0.5 + delta;
        let to = self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.hidden && t.id != id && matches(t))
            .filter(|(j, t)| {
                let mid = self.start_where(t.id, &matches) + self.width(t) * 0.5;
                (*j > from && x > mid) || (*j < from && x < mid)
            })
            .map(|(i, _)| i)
            .max_by_key(|i| i.abs_diff(from));
        if let Some(to) = to {
            let tile = self.tiles.remove(from);
            self.tiles.insert(to, tile);
        }
    }
    #[cfg(test)]
    pub fn move_by(&mut self, id: Id, delta: f32) {
        self.move_by_where(id, delta, |_| true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn agent(key: &str) -> Target {
        Target::Agent(key.into(), "/agent/42".into())
    }
    #[test]
    fn first_screen_uses_the_available_width_until_a_reference_opens() {
        let mut b = Board::default();
        let root = b.open(agent("a"), false);
        assert_eq!(b.width(b.tile(root).unwrap()), 1268.);
        let m = b.open(Target::Monitor, false);
        for (viewport, monitor, work) in [
            (808., 244., 800.),
            (933., 244., 921.),
            (934., 244., 672.),
            (960., 244., 698.),
            (1280., 256., 1006.),
            (1440., 288., 1134.),
            (1728., 320., 1390.),
        ] {
            b.viewport = viewport;
            assert_eq!(b.width(b.tile(m).unwrap()), monitor);
            assert_eq!(b.width(b.tile(root).unwrap()), work);
            let x = b.reveal(root, 0.);
            assert_eq!(b.start(root) + work + b.gap(), x + viewport);
            assert_eq!(x > 0., viewport < 934.);
        }
        b.resize(root, -42.);
        let chosen = b.width(b.tile(root).unwrap());
        b.open_from(Some(root), Target::Namespace("a".into()), false);
        assert_eq!(b.width(b.tile(root).unwrap()), chosen);
    }
    #[test]
    fn first_group_uses_the_monitor_only_when_a_readable_file_fits() {
        for (viewport, chat, file) in [
            (808., 672., 512.),
            (1012., 672., 512.),
            (1268., 738., 512.),
            (1428., 806., 604.),
            (1500., 806., 676.),
            (1716., 806., 566.),
        ] {
            let mut b = Board {
                viewport,
                ..Default::default()
            };
            let root = b.open(agent("a"), false);
            let monitor = b.open(Target::Monitor, false);
            assert_eq!(b.open(Target::Monitor, true), monitor);
            let f = b.open_from(Some(root), Target::Namespace("a".into()), false);
            assert_eq!(b.tiles[0].id, monitor);
            let initial = (viewport * 0.2).round().clamp(244., 320.);
            assert_eq!(b.width(b.tile(monitor).unwrap()), initial);
            assert_eq!(b.width(b.tile(root).unwrap()), chat);
            assert_eq!(b.width(b.tile(f).unwrap()), file);
            assert_eq!(b.reveal(root, 0.) > 0., viewport == 808.);
            b.resize(monitor, 532. - initial);
            assert_eq!(b.width(b.tile(monitor).unwrap()), 532.);
            assert_eq!(b.width(b.tile(f).unwrap()), file);
        }
    }
    #[test]
    fn dock_outline_tracks_single_split_scrolled_and_fitted_windows() {
        let mut b = Board::default();
        assert_eq!(b.dock_viewport(0., 600.), None);
        b.open(agent("one"), false);
        assert_eq!(b.dock_viewport(0., 600.), Some((0., 600.)));
        b.open(Target::Namespace("one".into()), false);
        assert_eq!(b.dock_viewport(0., 600.), Some((0., 600.)));
        let last = b.open(agent("two"), false);
        let end = b.reveal(last, 0.);
        let (left, width) = b.dock_viewport(end, 600.).expect("scrolled desktop");
        assert!(left > 0. && width < 600.);
        assert!((left + width - 600.).abs() < 0.001);
        b.dismiss(last, true);
        assert_eq!(b.dock_viewport(end, 600.), Some((0., 600.)));
        b.overview = true;
        assert_eq!(b.dock_viewport(0., 600.), None);
    }
    #[test]
    fn content_widths_preserve_the_source_and_scroll_just_enough() {
        for (window, chat, file, diff) in [
            (820., 672., 512., 720.),
            (1024., 672., 512., 720.),
            (1280., 738., 512., 738.),
            (1440., 806., 604., 806.),
            (1512., 806., 676., 806.),
            (1728., 806., 680., 880.),
            (1920., 806., 680., 880.),
        ] {
            let mut b = Board {
                viewport: window - 12.,
                ..Default::default()
            };
            let a = b.open(agent("one"), false);
            assert_eq!(b.start(a), b.gap());
            let f = b.open(Target::Namespace("one".into()), false);
            let offset = b.reveal(f, 0.);
            assert_eq!(offset, (chat + file - b.pair_budget()).max(0.));
            let d = b.open(Target::Diff("one".into()), false);
            let end = b.reveal(d, offset);
            assert_eq!(end, b.extent() - b.viewport);
            assert_eq!(b.reveal(d, end), end);
            if window == 1512. {
                assert_eq!(end, 812.);
                assert_eq!(b.reveal(f, end), end);
                let zoomed = b.toggle_fill(f, 0., |_| true);
                assert_eq!(zoomed, end);
                assert_eq!(b.toggle_fill(f, zoomed, |_| true), 0.);
            }
            for (id, w) in [(a, chat), (f, file), (d, diff)] {
                assert_eq!(b.width(b.tile(id).unwrap()), w);
            }
            assert_eq!(b.reveal(a, end), 0.);
        }
    }

    #[test]
    fn tag_growth_only_widens_its_own_tile_and_releases_space_afterwards() {
        let mut b = Board::default();
        let a = b.open(agent("one"), false);
        let f = b.open(Target::Namespace("one".into()), false);
        let chat = b.width(b.tile(a).unwrap());
        b.tiles[1].tag_widths = [600., 128.];
        assert_eq!(b.width(b.tile(a).unwrap()), chat);
        assert_eq!(b.width(b.tile(f).unwrap()), 728.);
        assert_eq!(b.reveal(f, 0.), 216.);
        b.resize(f, -216.);
        assert_eq!(b.width(b.tile(f).unwrap()), 728.);
        b.tiles[1].tag_widths = [220., 128.];
        assert_eq!(b.width(b.tile(f).unwrap()), 512.);
        assert_eq!(b.reveal(f, 216.), 0.);
    }

    #[test]
    fn identical_pids_on_distinct_boots_survive_hide_and_close() {
        let mut b = Board::default();
        let first = b.open(agent("one"), false);
        let second = b.open(agent("two"), false);
        assert_ne!(first, second);
        b.dismiss(second, false);
        assert_eq!(b.active, Some(first));
        assert_eq!(b.open(agent("two"), false), second);
        let choice = crate::submissions::Selection {
            target: "pools/review".into(),
            effort: None,
        };
        b.tiles[1].model = Some(choice.clone());
        let copy = b.open(agent("two"), true);
        assert_eq!(copy, second);
        assert_eq!(b.tile(copy).unwrap().model, Some(choice));
        assert!(b.tile(first).unwrap().model.is_none());
        b.dismiss(copy, true);
        assert_eq!(b.active, Some(first));
        assert_eq!(b.tiles.len(), 1);
    }
    #[test]
    fn resolving_a_launch_or_root_alias_keeps_the_active_tile_and_model() {
        let mut board = Board::default();
        let pid = agent("a");
        let first = board.open(pid.clone(), false);
        let other = board.open(agent("b"), false);
        let alias = board.open(Target::Project("work".into()), false);
        board.select(first);
        let tile = board.tiles.iter_mut().find(|t| t.id == alias).unwrap();
        tile.target = pid.clone();
        tile.launch_preview = Some("starting".into());
        tile.model = Some(crate::submissions::Selection {
            target: "pools/dev".into(),
            effort: None,
        });
        board.coalesce_agent(&pid);
        assert_eq!(board.active, Some(first));
        assert!(board.tile(alias).is_none());
        assert!(board.tile(other).is_some());
        let kept = board.tile(first).unwrap();
        assert!(kept.model.is_some());
        assert_eq!(kept.launch_preview.as_deref(), Some("starting"));
    }

    #[test]
    fn map_tracks_resizing_reorder_and_viewport_clamping() {
        let mut b = Board::default();
        let a = b.open(agent("a"), false);
        let c = b.open(agent("c"), false);
        let d = b.open(agent("d"), false);
        let end = b.extent() - b.viewport;
        assert!(end > 0.);
        assert_eq!(b.reveal(d, 0.), end);
        b.resize(c, 100.);
        assert_eq!(b.reveal(d, 0.), end + 100.);
        b.move_by(d, -1500.);
        assert_eq!(b.start(d), b.gap());
        assert_eq!(b.reveal(d, end), 0.);
        b.toggle_fill(a, 0., |_| true);
        assert_eq!(b.reveal(a, 0.), b.start(a) - b.gap());
        b.retile(|_| true);
        assert_eq!(b.width(b.tile(a).unwrap()), b.pair_budget() / 2.);
        assert_eq!(b.reveal(a, 0.), 0.);
    }

    #[test]
    fn centered_tile_keeps_manual_size_through_fill_scope_open_and_resize() {
        let mut b = Board {
            viewport: 1500.,
            ..Default::default()
        };
        let a = b.open(agent("one"), false);
        b.resize(a, -389.);
        assert_eq!(b.start(a), 395.);
        b.toggle_fill(a, 0., |_| true);
        assert_eq!(b.width(b.tile(a).unwrap()), 1488.);
        b.toggle_fill(a, 0., |_| true);
        let other = b.open(agent("two"), false);
        let f = b.open_from(Some(a), Target::Namespace("one".into()), false);
        assert_eq!(b.visible().map(|t| t.id).collect::<Vec<_>>(), [a, f, other]);
        assert_eq!(b.start_where(a, |t| t.id == a), 395.);
        b.dismiss(other, true);
        b.dismiss(f, true);
        b.viewport = 650.;
        assert_eq!(b.width(b.tile(a).unwrap()), 642.);
        b.viewport = 1500.;
        assert_eq!(b.start(a), 395.);
    }
}
