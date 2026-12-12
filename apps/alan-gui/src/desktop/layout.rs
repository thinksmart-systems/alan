pub(super) type Id = u64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Agent(String, String),
    Project(String),
    Home,
}

impl Target {
    pub fn boot(&self) -> Option<&str> {
        match self {
            Self::Agent(k, _) => Some(k),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tile {
    pub id: Id,
    pub target: Target,
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct Board {
    pub tiles: Vec<Tile>,
    pub active: Option<Id>,
    serial: Id,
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
        }
    }
    pub fn tile(&self, id: Id) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.id == id)
    }
    pub fn visible(&self) -> impl Iterator<Item = &Tile> {
        self.tiles.iter().filter(|t| !t.hidden)
    }
}
