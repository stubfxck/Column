//! Рамка портала Нижнего мира (`PortalShape`): поиск, зажигание огнем и то, что ломает портал.

use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, BlockView};

use super::fire::is_fire;
use super::{DOWN, NORTH, Pos, SOUTH, UP, WEST, at, kind, offset, set};

const MIN_WIDTH: i32 = 2;
const MIN_HEIGHT: i32 = 3;
const MAX_SIDE: i32 = 21;

/// Есть ли в измерении порталы Нижнего мира.
fn allowed(dimension: &Dimension) -> bool {
    dimension.id != Dimension::END.id
}

fn obsidian(data: &BlockData, state: StateId) -> bool {
    data.reg.name(state) == "minecraft:obsidian"
}

pub fn is_portal(data: &BlockData, state: StateId) -> bool {
    kind(data, state) == "nether_portal"
}

/// Внутри рамки может быть только воздух, огонь и сам портал.
fn empty(data: &BlockData, state: StateId) -> bool {
    data.is_air_state(state) || is_fire(data, state) || is_portal(data, state)
}

/// Найденная рамка: ширина вдоль `right` и высота от нижнего левого угла.
pub(super) struct Shape {
    x_axis: bool,
    bottom_left: Pos,
    width: i32,
    height: i32,
    portal_blocks: i32,
}

impl Shape {
    fn right(x_axis: bool) -> Pos {
        if x_axis { WEST } else { SOUTH }
    }

    fn step(from: Pos, direction: Pos, times: i32) -> Pos {
        (
            from.0 + direction.0 * times,
            from.1 + direction.1 * times,
            from.2 + direction.2 * times,
        )
    }

    /// `findAnyShape`: рамка вокруг клетки в плоскости оси, какая бы она ни вышла.
    pub(super) fn any(data: &BlockData, view: &impl BlockView, pos: Pos, x_axis: bool) -> Self {
        let right = Self::right(x_axis);
        let mut shape = Self {
            x_axis,
            bottom_left: pos,
            width: 0,
            height: 0,
            portal_blocks: 0,
        };
        // `calculateBottomLeft`: вниз до дна, затем влево до рамки.
        let min_y = view.dimension().vert.min_y.max(pos.1 - MAX_SIDE);
        let mut low = pos;
        while low.1 > min_y && empty(data, at(view, offset(low, DOWN))) {
            low = offset(low, DOWN);
        }
        let left = (-right.0, -right.1, -right.2);
        let edge = Self::frame_distance(data, view, low, left) - 1;
        if edge < 0 {
            return shape;
        }
        shape.bottom_left = Self::step(low, left, edge);
        let width = Self::frame_distance(data, view, shape.bottom_left, right);
        if !(MIN_WIDTH..=MAX_SIDE).contains(&width) {
            return shape;
        }
        shape.width = width;
        let height = shape.measure_height(data, view);
        let top_framed = (0..width).all(|i| {
            let cell = Self::step(Self::step(shape.bottom_left, UP, height), right, i);
            obsidian(data, at(view, cell))
        });
        if (MIN_HEIGHT..=MAX_SIDE).contains(&height) && top_framed {
            shape.height = height;
        }
        shape
    }

    /// Сколько клеток до обсидиановой стенки над обсидиановым низом; ноль, если ее нет.
    fn frame_distance(data: &BlockData, view: &impl BlockView, pos: Pos, direction: Pos) -> i32 {
        for width in 0..=MAX_SIDE {
            let cell = Self::step(pos, direction, width);
            let state = at(view, cell);
            if !empty(data, state) {
                return if obsidian(data, state) { width } else { 0 };
            }
            if !obsidian(data, at(view, offset(cell, DOWN))) {
                break;
            }
        }
        0
    }

    /// `getDistanceUntilTop`: сколько рядов подряд пусты и зажаты стенками.
    fn measure_height(&mut self, data: &BlockData, view: &impl BlockView) -> i32 {
        let right = Self::right(self.x_axis);
        for height in 0..MAX_SIDE {
            let row = Self::step(self.bottom_left, UP, height);
            let walls = [-1, self.width];
            if walls
                .iter()
                .any(|&i| !obsidian(data, at(view, Self::step(row, right, i))))
            {
                return height;
            }
            for i in 0..self.width {
                let state = at(view, Self::step(row, right, i));
                if !empty(data, state) {
                    return height;
                }
                self.portal_blocks += i32::from(is_portal(data, state));
            }
        }
        MAX_SIDE
    }

    fn valid(&self) -> bool {
        self.width >= MIN_WIDTH && self.height >= MIN_HEIGHT
    }

    /// Рамка вся заполнена порталом.
    fn complete(&self) -> bool {
        self.valid() && self.portal_blocks == self.width * self.height
    }

    /// `findEmptyPortalShape`: пустая рамка сначала в предпочтенной плоскости, потом в другой.
    pub(super) fn empty(
        data: &BlockData,
        view: &impl BlockView,
        pos: Pos,
        x_first: bool,
    ) -> Option<Self> {
        [x_first, !x_first].into_iter().find_map(|x_axis| {
            let shape = Self::any(data, view, pos, x_axis);
            (shape.valid() && shape.portal_blocks == 0).then_some(shape)
        })
    }

    /// `createPortalBlocks`: без обновлений соседей (флаги 18).
    fn fill(&self, data: &BlockData, view: &mut impl BlockView) {
        let Some(portal) = data.reg.default_state("minecraft:nether_portal") else {
            return;
        };
        let portal = set(data, portal, "axis", if self.x_axis { "x" } else { "z" });
        let right = Self::right(self.x_axis);
        for height in 0..self.height {
            for i in 0..self.width {
                let cell = Self::step(Self::step(self.bottom_left, UP, height), right, i);
                view.set(cell.0, cell.1, cell.2, portal);
            }
        }
    }
}

/// `BaseFireBlock.onPlace`: огонь в пустой обсидиановой рамке открывает портал.
pub(super) fn light(data: &BlockData, view: &mut impl BlockView, pos: Pos) -> bool {
    if !allowed(view.dimension()) {
        return false;
    }
    let Some(shape) = Shape::empty(data, view, pos, true) else {
        return false;
    };
    shape.fill(data, view);
    true
}

/// `BaseFireBlock.isPortal`: можно ли чиркнуть огнивом внутри рамки, даже если огню не на чем
/// держаться. `facing`: куда смотрит игрок по горизонтали.
pub(super) fn fits(data: &BlockData, view: &impl BlockView, pos: Pos, facing: Pos) -> bool {
    let sides = [DOWN, UP, NORTH, SOUTH, WEST, super::EAST];
    allowed(view.dimension())
        && sides
            .into_iter()
            .any(|d| obsidian(data, at(view, offset(pos, d))))
        && Shape::empty(data, view, pos, facing == NORTH || facing == SOUTH).is_some()
}

/// `NetherPortalBlock.updateShape`: держится ли блок портала после изменения соседа со стороны
/// `dir`.
pub(super) fn holds(
    data: &BlockData,
    view: &impl BlockView,
    state: StateId,
    pos: Pos,
    dir: Pos,
    neighbour: StateId,
) -> bool {
    let x_axis = super::get(data, state, "axis") != Some("z");
    let across = dir.1 == 0 && (dir.0 != 0) != x_axis;
    across || is_portal(data, neighbour) || Shape::any(data, view, pos, x_axis).complete()
}
