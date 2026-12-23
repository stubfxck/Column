//! Редстоуновый провод (`RedStoneWireBlock` и `DefaultRedstoneWireEvaluator`): к кому он тянется,
//! какой у него уровень и кого он оповещает.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::survival::{DIRECTIONS, face_name};
use column_worldgen::random::Random;

use super::signal::{self, Wires};
use super::update::{CLIENTS, NEIGHBORS, notify, notify_around, notify_except, set_flags};
use super::{
    DOWN, EAST, NORTH, Pos, SOUTH, UP, WEST, at, facing, get, kind, offset, opposite, set, sturdy,
};

/// `Direction.Plane.HORIZONTAL`.
pub(super) const HORIZONTAL: [Pos; 4] = [NORTH, EAST, SOUTH, WEST];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Gap,
    Flat,
    Up,
}

fn is_wire(data: &BlockData, state: StateId) -> bool {
    kind(data, state) == "redstone_wire"
}

fn side_of(data: &BlockData, state: StateId, d: Pos) -> Side {
    match get(data, state, face_name(d)) {
        Some("up") => Side::Up,
        Some("side") => Side::Flat,
        _ => Side::Gap,
    }
}

fn with_side(data: &BlockData, state: StateId, d: Pos, side: Side) -> StateId {
    let value = match side {
        Side::Up => "up",
        Side::Flat => "side",
        Side::Gap => "none",
    };
    set(data, state, face_name(d), value)
}

fn links(data: &BlockData, state: StateId, d: Pos) -> bool {
    side_of(data, state, d) != Side::Gap
}

fn is_dot(data: &BlockData, state: StateId) -> bool {
    HORIZONTAL.iter().all(|&d| !links(data, state, d))
}

fn is_cross(data: &BlockData, state: StateId) -> bool {
    HORIZONTAL.iter().all(|&d| links(data, state, d))
}

/// `shouldConnectTo`; `dir` пуст для провода этажом выше или ниже.
fn connects_to(data: &BlockData, state: StateId, dir: Option<Pos>) -> bool {
    match kind(data, state) {
        "redstone_wire" => true,
        "repeater" => {
            let ahead = facing(data, state);
            dir == Some(ahead) || dir == Some(opposite(ahead))
        }
        "observer" => dir == Some(facing(data, state)),
        _ => dir.is_some() && signal::is_source(data, state),
    }
}

/// Держится ли провод на клетке снизу.
pub(super) fn carries(data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
    sturdy(data, view, pos, UP) || kind(data, at(view, pos)) == "hopper"
}

fn connecting_side(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    d: Pos,
    open_above: bool,
) -> Side {
    let next = offset(pos, d);
    let neighbour = at(view, next);
    if open_above {
        let climbable = matches!(
            kind(data, neighbour),
            "trapdoor" | "weathering_copper_trapdoor"
        ) || carries(data, view, next);
        if climbable && connects_to(data, at(view, offset(next, UP)), None) {
            return if sturdy(data, view, next, opposite(d)) {
                Side::Up
            } else {
                Side::Flat
            };
        }
    }
    let below = at(view, offset(next, DOWN));
    let blind = !connects_to(data, neighbour, Some(d))
        && (data.has(neighbour, flag::CONDUCTOR) || !connects_to(data, below, None));
    if blind { Side::Gap } else { Side::Flat }
}

fn open_above(data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
    !data.has(at(view, offset(pos, UP)), flag::CONDUCTOR)
}

/// `getConnectionState`: соединения провода по соседям; `state` задает уровень и то, была ли это
/// точка.
pub(super) fn connection_state(
    data: &BlockData,
    view: &impl BlockView,
    state: StateId,
    pos: Pos,
) -> StateId {
    let was_dot = is_dot(data, state);
    let bare = data.reg.block_of(state).default_state;
    let power = get(data, state, "power").unwrap_or("0");
    let mut new = set(data, bare, "power", power);
    let up = open_above(data, view, pos);
    for d in HORIZONTAL {
        new = with_side(data, new, d, connecting_side(data, view, pos, d, up));
    }
    if was_dot && is_dot(data, new) {
        return new;
    }
    let north_south = links(data, new, NORTH) || links(data, new, SOUTH);
    let east_west = links(data, new, EAST) || links(data, new, WEST);
    // одинокий конец продолжается прямой линией
    for (d, crossed) in [
        (WEST, north_south),
        (EAST, north_south),
        (NORTH, east_west),
        (SOUTH, east_west),
    ] {
        if !crossed && !links(data, new, d) {
            new = with_side(data, new, d, Side::Flat);
        }
    }
    new
}

/// Соединен ли провод с соседом по стороне `d` (считается по соседям, не по записанному состоянию).
pub(super) fn connected(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
    d: Pos,
) -> bool {
    links(data, connection_state(data, view, state, pos), d)
}

/// Крест с данным уровнем: с него начинают постановка и `updateShape`.
fn cross(data: &BlockData, state: StateId) -> StateId {
    HORIZONTAL
        .iter()
        .fold(state, |s, &d| with_side(data, s, d, Side::Flat))
}

pub(super) fn placement_state(
    data: &BlockData,
    view: &impl BlockView,
    state: StateId,
    pos: Pos,
) -> StateId {
    connection_state(data, view, cross(data, state), pos)
}

/// `updateShape` провода; опора снизу проверяется отдельно.
pub(super) fn shaped(
    data: &BlockData,
    view: &impl BlockView,
    state: StateId,
    pos: Pos,
    toward: Pos,
) -> StateId {
    if toward == UP {
        return connection_state(data, view, state, pos);
    }
    let side = connecting_side(data, view, pos, toward, open_above(data, view, pos));
    if (side != Side::Gap) == links(data, state, toward) && !is_cross(data, state) {
        return with_side(data, state, toward, side);
    }
    let bare = data.reg.block_of(state).default_state;
    let power = get(data, state, "power").unwrap_or("0");
    let new = cross(data, set(data, bare, "power", power));
    connection_state(data, view, with_side(data, new, toward, side), pos)
}

/// Клетка, чью форму провод обновляет помимо соседей (`updateIndirectNeighbourShapes`): провод
/// этажом выше или ниже (`step`) по стороне `d`.
pub(super) fn indirect(
    data: &BlockData,
    view: &impl BlockView,
    state: StateId,
    pos: Pos,
    d: Pos,
    step: Pos,
) -> Option<Pos> {
    if !is_wire(data, state) || !links(data, state, d) {
        return None;
    }
    let next = offset(pos, d);
    let cell = offset(next, step);
    (!is_wire(data, at(view, next)) && is_wire(data, at(view, cell))).then_some(cell)
}

/// `updateNeighborsOfNeighboringWires`: провода рядом, выше и ниже будят свое окружение.
pub(super) fn notify_neighbors(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    for d in HORIZONTAL {
        corner(data, view, offset(pos, d), source, random);
    }
    for d in HORIZONTAL {
        let side = offset(pos, d);
        let step = if data.has(at(view, side), flag::CONDUCTOR) {
            UP
        } else {
            DOWN
        };
        corner(data, view, offset(side, step), source, random);
    }
}

/// `checkCornerChangeAt`.
fn corner(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    if is_wire(data, at(view, pos)) {
        notify(data, view, pos, source, random);
        notify_around(data, view, pos, source, random);
    }
}

fn power(data: &BlockData, state: StateId) -> u8 {
    get(data, state, "power")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Уровень, какой должен быть у провода в `pos`.
fn target(data: &BlockData, view: &impl BlockView, pos: Pos) -> u8 {
    let blocks = signal::best_neighbor_signal(data, view, pos, Wires::Silent);
    if blocks >= 15 {
        return 15;
    }
    let wire = |cell: Pos| {
        let state = at(view, cell);
        if is_wire(data, state) {
            power(data, state)
        } else {
            0
        }
    };
    let mut best = 0;
    for d in HORIZONTAL {
        let next = offset(pos, d);
        best = best.max(wire(next));
        let solid = data.has(at(view, next), flag::CONDUCTOR);
        if solid && open_above(data, view, pos) {
            best = best.max(wire(offset(next, UP)));
        } else if !solid {
            best = best.max(wire(offset(next, DOWN)));
        }
    }
    blocks.max(best.saturating_sub(1))
}

/// Порядок обхода `HashSet<BlockPos>` из семи клеток: по корзинам хеша, внутри корзины по порядку
/// добавления.
fn hash_order(cells: &mut [Pos]) {
    cells.sort_by_key(|p| {
        let hash =
            p.1.wrapping_add(p.2.wrapping_mul(31))
                .wrapping_mul(31)
                .wrapping_add(p.0) as u32;
        (hash ^ (hash >> 16)) & 15
    });
}

/// `updatePowerStrength`: новый уровень провода и оповещение клеток вокруг.
pub(super) fn update_power(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let new = target(data, view, pos);
    if power(data, state) == new {
        return;
    }
    if at(view, pos) == state {
        let changed = set(data, state, "power", &new.to_string());
        set_flags(data, view, pos, changed, CLIENTS, random);
    }
    let mut cells = [pos; 7];
    for (cell, d) in cells[1..].iter_mut().zip(DIRECTIONS) {
        *cell = offset(pos, d);
    }
    hash_order(&mut cells);
    for cell in cells {
        notify(data, view, cell, state, random);
    }
}

/// Щелчок по кресту делает точку и обратно. Ложь, если менять нечего.
pub(super) fn toggle(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    if !is_cross(data, state) && !is_dot(data, state) {
        return false;
    }
    let bare = data.reg.block_of(state).default_state;
    let level = get(data, state, "power").unwrap_or("0");
    let base = set(data, bare, "power", level);
    let start = if is_cross(data, state) {
        base
    } else {
        cross(data, base)
    };
    let new = connection_state(data, view, start, pos);
    if new == state {
        return false;
    }
    set_flags(data, view, pos, new, NEIGHBORS | CLIENTS, random);
    for d in HORIZONTAL {
        let next = offset(pos, d);
        if links(data, state, d) != links(data, new, d) && data.has(at(view, next), flag::CONDUCTOR)
        {
            notify_except(data, view, next, new, opposite(d), random);
        }
    }
    true
}
