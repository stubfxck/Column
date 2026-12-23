//! Сигнал редстоуна: что блок отдает соседу (`getSignal`, `getDirectSignal`) и как его читают
//! (`SignalGetter`). Направление всегда от спрашивающего к тому, кого спрашивают.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::survival::{DIRECTIONS, face_name};

use super::wire;
use super::{DOWN, Pos, UP, at, attached_side, facing, get, kind, offset, opposite};

/// Откуда берется сигнал.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wires {
    /// Как обычно.
    Live,
    /// Провод считает сигнал блоков: все провода молчат (`shouldSignal`).
    Silent,
}

fn powered(data: &BlockData, state: StateId) -> bool {
    get(data, state, "powered") == Some("true")
}

fn number(data: &BlockData, state: StateId, property: &str) -> u8 {
    get(data, state, property)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn full(on: bool) -> u8 {
    if on { 15 } else { 0 }
}

/// `isSignalSource`: по нему провод решает, тянуться ли к соседу.
pub(super) fn is_source(data: &BlockData, state: StateId) -> bool {
    matches!(
        kind(data, state),
        "powered"
            | "redstone_wire"
            | "redstone_torch"
            | "redstone_wall_torch"
            | "repeater"
            | "comparator"
            | "observer"
            | "lever"
            | "button"
            | "pressure_plate"
            | "weighted_pressure_plate"
            | "detector_rail"
            | "daylight_detector"
            | "jukebox"
            | "lectern"
            | "lightning_rod"
            | "weathering_lightning_rod"
            | "target"
            | "trapped_chest"
            | "trip_wire_hook"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
            | "test"
    )
}

/// `ownSignal`: уровень самого блока.
fn own_signal(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    match kind(data, state) {
        // пока играет песня
        "jukebox" => full(
            view.entity_data(pos.0, pos.1, pos.2)
                .is_some_and(|tag| tag.get("ticks_since_song_started").is_some()),
        ),
        "powered" => 15,
        "redstone_wire"
        | "daylight_detector"
        | "target"
        | "sculk_sensor"
        | "calibrated_sculk_sensor" => number(data, state, "power"),
        "redstone_torch" | "redstone_wall_torch" => full(get(data, state, "lit") == Some("true")),
        "weighted_pressure_plate" => number(data, state, "power"),
        "comparator" if powered(data, state) => view.comparator_output(pos.0, pos.1, pos.2),
        "repeater"
        | "observer"
        | "lever"
        | "button"
        | "pressure_plate"
        | "detector_rail"
        | "lectern"
        | "lightning_rod"
        | "weathering_lightning_rod"
        | "trip_wire_hook" => full(powered(data, state)),
        _ => 0,
    }
}

/// `getSignal` самого блока, без проводимости.
fn block_signal(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
    dir: Pos,
    wires: Wires,
) -> u8 {
    let own = |on: bool| {
        if on {
            own_signal(data, view, pos, state)
        } else {
            0
        }
    };
    match kind(data, state) {
        "redstone_wire" => {
            if wires == Wires::Silent || dir == DOWN {
                return 0;
            }
            let power = number(data, state, "power");
            let reaches =
                power > 0 && (dir == UP || wire::connected(data, view, pos, state, opposite(dir)));
            if reaches { power } else { 0 }
        }
        "redstone_torch" => own(dir != UP),
        "redstone_wall_torch" => own(dir != facing(data, state)),
        "repeater" | "comparator" | "observer" => own(dir == facing(data, state)),
        "calibrated_sculk_sensor" => own(dir != facing(data, state)),
        _ => own_signal(data, view, pos, state),
    }
}

/// `getDirectSignal`: сильный сигнал, он проходит сквозь сплошной блок.
fn block_direct(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
    dir: Pos,
    wires: Wires,
) -> u8 {
    let through = |on: bool| {
        if on {
            block_signal(data, view, pos, state, dir, wires)
        } else {
            0
        }
    };
    match kind(data, state) {
        "redstone_wire" => through(wires == Wires::Live),
        "redstone_torch" | "redstone_wall_torch" => through(dir == DOWN),
        "repeater" | "comparator" | "observer" => through(true),
        "lever" | "button" => full(powered(data, state) && attached_side(data, state) == dir),
        "pressure_plate"
        | "weighted_pressure_plate"
        | "lectern"
        | "trapped_chest"
        | "sculk_sensor"
        | "calibrated_sculk_sensor" => through(dir == UP),
        "detector_rail" => full(powered(data, state) && dir == UP),
        "lightning_rod" | "weathering_lightning_rod" | "trip_wire_hook" => {
            full(powered(data, state) && get(data, state, "facing") == Some(face_name(dir)))
        }
        _ => 0,
    }
}

/// `getDirectSignalTo`: сильный сигнал, что приходит в блок.
fn direct_to(data: &BlockData, view: &impl BlockView, pos: Pos, wires: Wires) -> u8 {
    let mut best = 0;
    for d in DIRECTIONS {
        let next = offset(pos, d);
        best = best.max(block_direct(data, view, next, at(view, next), d, wires));
        if best >= 15 {
            break;
        }
    }
    best
}

/// `getSignal`: сигнал клетки в сторону спрашивающего.
pub(super) fn signal(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    dir: Pos,
    wires: Wires,
) -> u8 {
    let state = at(view, pos);
    let own = block_signal(data, view, pos, state, dir, wires);
    if data.has(state, flag::CONDUCTOR) {
        own.max(direct_to(data, view, pos, wires))
    } else {
        own
    }
}

/// `hasNeighborSignal`.
pub(super) fn has_neighbor_signal(data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
    DIRECTIONS
        .iter()
        .any(|&d| signal(data, view, offset(pos, d), d, Wires::Live) > 0)
}

/// `getBestNeighborSignal`.
pub(super) fn best_neighbor_signal(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    wires: Wires,
) -> u8 {
    let mut best = 0;
    for d in DIRECTIONS {
        best = best.max(signal(data, view, offset(pos, d), d, wires));
        if best >= 15 {
            break;
        }
    }
    best
}

/// `getControlInputSignal`: боковой вход повторителя и компаратора.
pub(super) fn control_input(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    dir: Pos,
    only_diodes: bool,
) -> u8 {
    let state = at(view, pos);
    let direct = || block_direct(data, view, pos, state, dir, Wires::Live);
    match kind(data, state) {
        "repeater" | "comparator" => direct(),
        _ if only_diodes => 0,
        "powered" => 15,
        "redstone_wire" => number(data, state, "power"),
        _ if is_source(data, state) => direct(),
        _ => 0,
    }
}
