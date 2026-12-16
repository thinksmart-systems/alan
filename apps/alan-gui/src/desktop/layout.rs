//! Geometry in desktop points. The viewport and the map use the same extents.

pub(super) type Id = u64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Environment {
    Boot(String),
    Project(String),
    Home,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Blank(Environment),
    Agent(String, String),
    Namespace(String),
    Project(String),
    Settings,
    Home,
}

impl Target {
    pub fn boot(&self) -> Option<&str> {
        match self {
            Self::Agent(k, _) | Self::Namespace(k) => Some(k),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tile {
    pub id: Id,
    pub target: Target,
    pub hidden: bool,
    pub starting: bool,
    width: Option<f32>,
    zoom: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Board {
    pub tiles: Vec<Tile>,
    pub active: Option<Id>,
    pub overview: bool,
    pub columns: usize,
    pub viewport: f32,
    serial: Id,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            tiles: vec![],
            active: None,
            overview: false,
            columns: 2,
            viewport: 1280.,
            serial: 0,
        }
    }
}

impl Board {
    pub fn open(&mut self, target: Target, another: bool) -> Id {
        let id = self
            .tiles
            .iter()
            .find(|t| !another && t.target == target)
            .map(|t| t.id)
            .unwrap_or_else(|| {
                self.serial += 1;
                let id = self.serial;
                let index = self
                    .tiles
                    .iter()
                    .position(|t| Some(t.id) == self.active)
                    .map_or(self.tiles.len(), |p| p + 1);
                self.tiles.insert(
                    index,
                    Tile {
                        id,
                        target,
                        hidden: false,
                        starting: false,
                        width: None,
                        zoom: false,
                    },
                );
                id
            });
        self.select(id);
        id
    }
    pub fn select(&mut self, id: Id) {
        if let Some(tile) = self.tiles.iter_mut().find(|t| t.id == id) {
            tile.hidden = false;
            self.active = Some(id);
            self.overview = false;
        }
    }
    pub fn tile(&self, id: Id) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.id == id)
    }
    pub fn visible(&self) -> impl Iterator<Item = &Tile> {
        self.tiles.iter().filter(|t| !t.hidden)
    }
    pub fn dismiss(&mut self, id: Id, close: bool) {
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
                .find(|t| !t.hidden)
                .map(|t| t.id);
        }
    }
    pub fn gap(&self) -> f32 {
        if self.viewport <= 850. { 4. } else { 6. }
    }
    pub fn width(&self, t: &Tile) -> f32 {
        let max = (self.viewport - 2. * self.gap()).max(1.);
        let count = self.visible().count();
        if self.viewport < 960. || t.zoom || (count <= 1 && t.width.is_none()) {
            return max;
        }
        if count == 2 && t.width.is_none() && self.columns == 2 {
            return ((max - self.gap()) / 2.).max(374.).min(max);
        }
        let ratio = match self.columns {
            1 => 1.,
            2 => 0.475,
            _ => 0.316,
        };
        t.width.unwrap_or(max * ratio).max(374.).min(max)
    }
    pub fn resize(&mut self, id: Id, delta: f32) {
        if let Some(t) = self.tile(id) {
            let w = (self.width(t) + delta)
                .max(374.)
                .min(self.viewport - 2. * self.gap());
            if let Some(t) = self.tiles.iter_mut().find(|t| t.id == id) {
                t.width = Some(w);
                t.zoom = false;
            }
        }
    }
    pub fn zoom(&mut self, id: Id) {
        if let Some(t) = self.tiles.iter_mut().find(|t| t.id == id) {
            t.zoom = !t.zoom;
        }
    }
    pub fn retile(&mut self, n: usize) {
        self.columns = n;
        for t in &mut self.tiles {
            t.zoom = false;
            t.width = None;
        }
    }
    pub fn start(&self, id: Id) -> f32 {
        self.gap()
            + self
                .visible()
                .take_while(|t| t.id != id)
                .map(|t| self.width(t) + self.gap())
                .sum::<f32>()
    }
    pub fn extent(&self) -> f32 {
        self.start(0).max(self.viewport)
    }
    pub fn reveal(&self, id: Id, x: f32) -> f32 {
        let Some(t) = self.tile(id) else { return 0. };
        let left = self.start(id) - self.gap();
        let right = left + self.width(t) + 2. * self.gap();
        x.max(right - self.viewport)
            .min(left)
            .clamp(0., self.extent() - self.viewport)
    }
    pub fn move_by(&mut self, id: Id, delta: f32) {
        let Some(from) = self.tiles.iter().position(|t| t.id == id) else {
            return;
        };
        let x = self.start(id) + self.width(&self.tiles[from]) * 0.5 + delta;
        let to = self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.hidden && t.id != id)
            .filter(|(j, t)| {
                let mid = self.start(t.id) + self.width(t) * 0.5;
                (*j > from && x > mid) || (*j < from && x < mid)
            })
            .map(|(i, _)| i)
            .max_by_key(|i| i.abs_diff(from));
        if let Some(to) = to {
            let tile = self.tiles.remove(from);
            self.tiles.insert(to, tile);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn agent(key: &str) -> Target {
        Target::Agent(key.into(), "/agent/42".into())
    }
    #[test]
    fn compact_viewport_tracks_one_window_and_recovers_the_split() {
        let mut board = Board {
            viewport: 931.,
            ..Default::default()
        };
        let left = board.open(agent("one"), false);
        let right = board.open(agent("two"), false);
        assert_eq!(board.reveal(right, 0.), board.extent() - board.viewport);
        assert_eq!(board.width(board.tile(left).expect("first window")), 919.);
        board.viewport = 820.;
        assert_eq!(board.width(board.tile(left).expect("first window")), 812.);
        assert_eq!(board.reveal(right, 0.), board.extent() - board.viewport);
        board.viewport = 1440.;
        assert_eq!(board.extent(), board.viewport);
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
        let copy = b.open(agent("two"), true);
        b.dismiss(copy, true);
        assert_eq!(b.active, Some(second));
        assert_eq!(b.tiles.len(), 2);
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
        b.zoom(a);
        assert_eq!(b.reveal(a, 0.), b.start(a) - b.gap());
        b.retile(3);
        assert_eq!(b.extent(), b.viewport);
    }

    #[test]
    fn adaptive_layout_fills_one_or_two_tiles_and_scrolls_on_three() {
        let mut b = Board::default();
        let a = b.open(agent("a"), false);
        assert_eq!(b.width(b.tile(a).expect("a")), b.viewport - 2. * b.gap());
        assert_eq!(b.extent(), b.viewport);

        let c = b.open(agent("c"), false);
        let two_w = (b.viewport - 3. * b.gap()) / 2.;
        assert!((b.width(b.tile(a).expect("a")) - two_w).abs() < 0.01);
        assert!((b.width(b.tile(c).expect("c")) - two_w).abs() < 0.01);
        assert!((b.extent() - b.viewport).abs() < 0.01);

        let _d = b.open(agent("d"), false);
        assert!(b.extent() > b.viewport);
    }
}
