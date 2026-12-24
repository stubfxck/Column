//! Повороты рельсов (`RailState` и `BaseRailBlock`): к кому рельс присоединяется и какую форму
//! принимает.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};

use super::signal;
use super::update::{CLIENTS, NEIGHBORS, notify, notify_comparators, notify_one, set_flags};
use super::{DOWN, EAST, NORTH, Pos, Random, SOUTH, UP, WEST, at, get, holds, kind, offset, set};

pub(super) fn is_rail(data: &BlockData, state: StateId) -> bool {
    matches!(kind(data, state), "rail" | "powered_rail" | "detector_rail")
}

/// Две клетки, куда смотрят концы рельса этой формы.
fn ends(pos: Pos, shape: &str) -> [Pos; 2] {
    let to = |d| offset(pos, d);
    let above = |d| offset(offset(pos, d), UP);
    match shape {
        "east_west" => [to(WEST), to(EAST)],
        "ascending_east" => [to(WEST), above(EAST)],
        "ascending_west" => [above(WEST), to(EAST)],
        "ascending_north" => [above(NORTH), to(SOUTH)],
        "ascending_south" => [to(NORTH), above(SOUTH)],
        "south_east" => [to(EAST), to(SOUTH)],
        "south_west" => [to(WEST), to(SOUTH)],
        "north_west" => [to(WEST), to(NORTH)],
        "north_east" => [to(EAST), to(NORTH)],
        _ => [to(NORTH), to(SOUTH)],
    }
}

struct Rail {
    pos: Pos,
    state: StateId,
    /// Питаемые и сенсорные рельсы не поворачивают.
    straight: bool,
    links: Vec<Pos>,
}

impl Rail {
    fn new(data: &BlockData, pos: Pos, state: StateId) -> Self {
        let shape = get(data, state, "shape").unwrap_or("north_south");
        Self {
            pos,
            state,
            straight: kind(data, state) != "rail",
            links: ends(pos, shape).to_vec(),
        }
    }

    /// Рельс в клетке, над ней или под ней.
    fn find(data: &BlockData, view: &impl BlockView, pos: Pos) -> Option<Self> {
        [pos, offset(pos, UP), offset(pos, DOWN)]
            .into_iter()
            .find_map(|p| {
                let state = at(view, p);
                is_rail(data, state).then(|| Self::new(data, p, state))
            })
    }

    fn linked(&self, pos: Pos) -> bool {
        self.links.iter().any(|l| (l.0, l.2) == (pos.0, pos.2))
    }

    /// Оставляет только соседей, которые сами присоединены сюда.
    fn drop_loose(&mut self, data: &BlockData, view: &impl BlockView) {
        let links = std::mem::take(&mut self.links);
        self.links = links
            .into_iter()
            .filter_map(|l| {
                let other = Self::find(data, view, l)?;
                other.linked(self.pos).then_some(other.pos)
            })
            .collect();
    }

    fn accepts(&self, other: Pos) -> bool {
        self.linked(other) || self.links.len() != 2
    }

    fn neighbours(&self, data: &BlockData, view: &impl BlockView) -> usize {
        [NORTH, EAST, SOUTH, WEST]
            .into_iter()
            .filter(|&d| Self::find(data, view, offset(self.pos, d)).is_some())
            .count()
    }

    fn can_reach(&self, data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
        Self::find(data, view, pos).is_some_and(|mut other| {
            other.drop_loose(data, view);
            other.accepts(self.pos)
        })
    }

    /// Ровный участок поднимается, если дальше рельс стоит на блок выше.
    fn climb(&self, data: &BlockData, view: &impl BlockView, shape: &'static str) -> &'static str {
        let higher = |d| is_rail(data, at(view, offset(offset(self.pos, d), UP)));
        let mut out = shape;
        match shape {
            "north_south" => {
                if higher(NORTH) {
                    out = "ascending_north";
                }
                if higher(SOUTH) {
                    out = "ascending_south";
                }
            }
            "east_west" => {
                if higher(EAST) {
                    out = "ascending_east";
                }
                if higher(WEST) {
                    out = "ascending_west";
                }
            }
            _ => {}
        }
        out
    }

    fn put(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        shape: &str,
        random: &mut impl Random,
    ) {
        self.state = set(data, self.state, "shape", shape);
        set_flags(
            data,
            view,
            self.pos,
            self.state,
            NEIGHBORS | CLIENTS,
            random,
        );
    }

    /// `connectTo`: сосед добавил себя, форма берется по получившимся концам.
    fn connect(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        other: Pos,
        random: &mut impl Random,
    ) {
        self.links.push(other);
        let [n, s, w, e] = [NORTH, SOUTH, WEST, EAST].map(|d| self.linked(offset(self.pos, d)));
        let mut shape = None;
        if n || s {
            shape = Some("north_south");
        }
        if w || e {
            shape = Some("east_west");
        }
        if !self.straight {
            if s && e && !n && !w {
                shape = Some("south_east");
            }
            if s && w && !n && !e {
                shape = Some("south_west");
            }
            if n && w && !s && !e {
                shape = Some("north_west");
            }
            if n && e && !s && !w {
                shape = Some("north_east");
            }
        }
        let shape = shape.map_or("north_south", |s| self.climb(data, view, s));
        self.put(data, view, shape, random);
    }

    /// `place`: рельс сам выбирает форму по соседям и присоединяет их к себе. `first` пишет блок,
    /// даже если форма не изменилась.
    fn place(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        first: bool,
        random: &mut impl Random,
    ) {
        let powered = signal::has_neighbor_signal(data, view, self.pos);
        let old = match get(data, self.state, "shape") {
            Some("east_west") => "east_west",
            Some("ascending_east") => "ascending_east",
            Some("ascending_west") => "ascending_west",
            Some("ascending_north") => "ascending_north",
            Some("ascending_south") => "ascending_south",
            Some("south_east") => "south_east",
            Some("south_west") => "south_west",
            Some("north_west") => "north_west",
            Some("north_east") => "north_east",
            _ => "north_south",
        };
        let [n, s, w, e] =
            [NORTH, SOUTH, WEST, EAST].map(|d| self.can_reach(data, view, offset(self.pos, d)));
        let (along, across) = (n || s, w || e);
        let mut shape = None;
        if along && !across {
            shape = Some("north_south");
        }
        if across && !along {
            shape = Some("east_west");
        }
        let turns = [
            (s && e, "south_east"),
            (s && w, "south_west"),
            (n && w, "north_west"),
            (n && e, "north_east"),
        ];
        if !self.straight {
            if s && e && !n && !w {
                shape = Some("south_east");
            }
            if s && w && !n && !e {
                shape = Some("south_west");
            }
            if n && w && !s && !e {
                shape = Some("north_west");
            }
            if n && e && !s && !w {
                shape = Some("north_east");
            }
        }
        if shape.is_none() {
            if along && across {
                shape = Some(old);
            } else if along {
                shape = Some("north_south");
            } else if across {
                shape = Some("east_west");
            }
            if !self.straight {
                // сигнал меняет, какой из возможных поворотов победит
                let order = if powered { [0, 1, 3, 2] } else { [2, 3, 1, 0] };
                for i in order {
                    if turns[i].0 {
                        shape = Some(turns[i].1);
                    }
                }
            }
        }
        let shape = shape.map_or(old, |s| self.climb(data, view, s));
        self.links = ends(self.pos, shape).to_vec();
        self.state = set(data, self.state, "shape", shape);
        if !first && at(view, self.pos) == self.state {
            return;
        }
        set_flags(
            data,
            view,
            self.pos,
            self.state,
            NEIGHBORS | CLIENTS,
            random,
        );
        for link in self.links.clone() {
            let Some(mut other) = Self::find(data, view, link) else {
                continue;
            };
            other.drop_loose(data, view);
            if other.accepts(self.pos) {
                other.connect(data, view, self.pos, random);
            }
        }
    }
}

/// `updateDir`: возвращает состояние, которое рельс выбрал.
fn reshape(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    first: bool,
    random: &mut impl Random,
) -> StateId {
    let mut rail = Rail::new(data, pos, state);
    rail.place(data, view, first, random);
    rail.state
}

/// `onPlace` нового рельса.
pub(super) fn on_place(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let state = reshape(data, view, pos, state, true, random);
    if kind(data, state) != "rail" {
        notify_one(data, view, pos, state, random);
    }
    let held = holds(view, offset(pos, DOWN), flag::STURDY_UP_RIGID);
    if kind(data, state) != "detector_rail" || !held {
        return;
    }
    // вагонетка под новым рельсом нажмет его сама на своем тике
    press(data, view, pos, state, false, random);
}

/// `checkPressed` сенсорного рельса: вагонетка наехала или уехала.
pub fn detect(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    pressed: bool,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    if kind(data, state) == "detector_rail" {
        press(data, view, pos, state, pressed, random);
    }
}

fn press(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    pressed: bool,
    random: &mut impl Random,
) {
    if (get(data, state, "powered") == Some("true")) != pressed {
        let value = if pressed { "true" } else { "false" };
        let next = set(data, state, "powered", value);
        set_flags(data, view, pos, next, NEIGHBORS | CLIENTS, random);
        for link in Rail::new(data, pos, next).links {
            let there = at(view, link);
            notify_one(data, view, link, there, random);
        }
        notify(data, view, pos, next, random);
        notify(data, view, offset(pos, DOWN), next, random);
    }
    notify_comparators(data, view, pos, state, random);
}

/// Обычный рельс на развилке из трех путей переключается от сигнала.
pub(super) fn switch(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    source: StateId,
    random: &mut impl Random,
) {
    let kind = data.reg.block_of(source).default_state;
    if signal::is_source(data, kind) && Rail::new(data, pos, state).neighbours(data, view) == 3 {
        reshape(data, view, pos, state, false, random);
    }
}
