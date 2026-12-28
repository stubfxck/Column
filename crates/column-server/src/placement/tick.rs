//! Запланированный тик блока (`BlockState.tick`) по классам.
//!
//! Падающих сущностей еще нет: сорвавшийся сталактит просто исчезает, как в итоге и в ванили.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;

use super::falling;
use super::fire;
use super::fluid::fluid_tick;
use super::random_tick::{change_eyeblossom, fill_cauldron};
use super::redstone;
use super::state::creaking_state;
use super::state::leaf_distance;
use super::update::{
    CLIENTS, KNOWN_SHAPE, column_below, notify, notify_behind, replace, replace_quietly, schedule,
    set_flags, survives, updated, write,
};
use super::{
    DOWN, EAST, NORTH, Pos, SOUTH, UP, WEST, at, bool_text, destroy, emptied, face_name, facing,
    flagged, get, kind, offset, opposite, set, sturdy,
};

/// `ScaffoldingBlock.getDistance`: сколько шагов вбок до подмостков на опоре.
pub(super) fn scaffolding_distance(data: &BlockData, view: &impl BlockView, pos: Pos) -> u8 {
    let number = |state| {
        (kind(data, state) == "scaffolding")
            .then(|| get(data, state, "distance").and_then(|v| v.parse::<u8>().ok()))
            .flatten()
    };
    let below = offset(pos, DOWN);
    let mut distance = match number(at(view, below)) {
        Some(under) => under,
        None if sturdy(view, below, UP) => return 0,
        None => 7,
    };
    for side in [NORTH, EAST, SOUTH, WEST] {
        if let Some(next) = number(at(view, offset(pos, side))) {
            distance = distance.min(next + 1);
        }
    }
    distance
}

/// Что после тика блока остается сделать серверу.
pub enum Ticked {
    /// Блок разрушен (`destroyBlock`): игрокам идут звук и частицы.
    Broke(StateId),
    /// Блок снялся с места и должен полететь сущностью с этим состоянием.
    Fall(StateId),
}

/// Выполняет тик блока с номером `block` в `pos`, если там все еще он.
pub fn tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    block: u32,
    random: &mut impl Random,
) -> Option<Ticked> {
    let state = at(view, pos);
    if data.reg.block_index_of(state) != block {
        return None;
    }
    if let Some(fallen) = falling::start(data, view, pos, state, random) {
        return Some(Ticked::Fall(fallen));
    }
    match kind(data, state) {
        "scaffolding" => return scaffolding(data, view, pos, state, random),
        "fire" => {
            fire::tick(data, view, pos, state, random);
            return None;
        }
        _ => {}
    }
    run(data, view, pos, state, random).map(Ticked::Broke)
}

/// `ScaffoldingBlock.tick`: пересчет расстояния до опоры. Без нее только что поставленные
/// разрушаются, а стоявшие без опоры раньше падают.
fn scaffolding(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) -> Option<Ticked> {
    let distance = scaffolding_distance(data, view, pos);
    let below = kind(data, at(view, offset(pos, DOWN)));
    let bottom = distance > 0 && below != "scaffolding";
    let new = set(data, state, "distance", &distance.to_string());
    let new = set(data, new, "bottom", bool_text(bottom));
    if distance == 7 {
        if get(data, state, "distance") != Some("7") {
            return destroy(data, view, pos, random).map(Ticked::Broke);
        }
        return Some(Ticked::Fall(falling::detach(data, view, pos, new, random)));
    }
    if new != state {
        replace(data, view, pos, new, random);
    }
    None
}

/// Тик остальных блоков. Возвращает состояние блока, который он разрушил.
/// Сколько соседей тоже лед от ледохода.
pub(super) fn frosted_around(data: &BlockData, view: &impl BlockView, pos: Pos) -> usize {
    DIRECTIONS
        .iter()
        .filter(|&&d| kind(data, at(view, offset(pos, d))) == "frosted_ice")
        .count()
}

/// Лед от ледохода тает в воду.
pub(super) fn thaw(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    if let Some(water) = data.reg.default_state("minecraft:water") {
        replace(data, view, pos, water, random);
    }
}

/// `FrostedIceBlock.slightlyMelt`: на ступень ближе к воде. `true`, если растаял.
fn melt_a_bit(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) -> bool {
    let age = get(data, state, "age").and_then(|a| a.parse::<u8>().ok());
    match age {
        Some(age) if age < 3 => {
            let older = set(data, state, "age", &(age + 1).to_string());
            replace_quietly(data, view, pos, older, random);
            false
        }
        _ => {
            thaw(data, view, pos, random);
            true
        }
    }
}

/// `FrostedIceBlock.tick`: на свету лед подтаивает, а растаяв, торопит соседей.
fn frosted_ice(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let age = get(data, state, "age").and_then(|a| a.parse::<i32>().ok());
    let dark = 11 - age.unwrap_or(0) - i32::from(data.light().dampening(state));
    let block = data.reg.block_index_of(state);
    let tries = random.next_int_bounded(3) == 0 || frosted_around(data, view, pos) < 4;
    if tries
        && i32::from(view.brightness(pos.0, pos.1, pos.2)) > dark
        && melt_a_bit(data, view, pos, state, random)
    {
        for d in DIRECTIONS {
            let side = offset(pos, d);
            let there = at(view, side);
            if kind(data, there) == "frosted_ice"
                && !melt_a_bit(data, view, side, there, random)
            {
                stay_frozen(view, side, block, random);
            }
        }
        return;
    }
    stay_frozen(view, pos, block, random);
}

/// Следующий раз лед проверится через секунду или две.
fn stay_frozen(view: &mut impl BlockView, pos: Pos, block: u32, random: &mut impl Random) {
    let wait = 20 + random.next_int_bounded(21);
    view.schedule_block_tick(pos.0, pos.1, pos.2, block, wait);
}

fn run(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) -> Option<StateId> {
    if kind(data, state) == "frosted_ice" {
        frosted_ice(data, view, pos, state, random);
        return None;
    }
    match kind(data, state) {
        "bamboo_stalk"
        | "big_dripleaf_stem"
        | "cactus"
        | "sugar_cane"
        | "chorus_flower"
        | "chorus_plant"
        | "kelp"
        | "kelp_plant"
        | "weeping_vines"
        | "weeping_vines_plant"
        | "twisting_vines"
        | "twisting_vines_plant"
        | "cave_vines"
        | "cave_vines_plant"
        | "hanging_moss" => {
            if !survives(data, view, state, pos) {
                return destroy(data, view, pos, random);
            }
        }
        "pointed_dripstone" | "sulfur_spike" => {
            if get(data, state, "vertical_direction") == Some("down") {
                drop_stalactite(data, view, pos, random);
            } else if !survives(data, view, state, pos) {
                return destroy(data, view, pos, random);
            }
        }
        "liquid" if is_water_source(data, state) => bubble(data, view, pos, random),
        "bubble_column" => bubble(data, view, pos, random),
        "creaking_heart" => {
            let new = creaking_state(data, view, pos, state);
            replace(data, view, pos, new, random);
        }
        "sniffer_egg" => {
            random.next_float(); // звук треска или вылупления
            let hatch: u8 = get(data, state, "hatch")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if hatch < 2 {
                let new = set(data, state, "hatch", &(hatch + 1).to_string());
                replace_quietly(data, view, pos, new, random);
            } else {
                // сам нюхач появится, когда будут сущности
                return destroy(data, view, pos, random);
            }
        }
        "eyeblossom" => change_eyeblossom(data, view, pos, state, random),
        "lightning_rod" | "weathering_lightning_rod" => {
            let off = set(data, state, "powered", "false");
            replace(data, view, pos, off, random);
            let behind = offset(pos, opposite(facing(data, state)));
            notify(data, view, behind, state, random);
        }
        "dried_ghast" => {
            let hydration: u8 = get(data, state, "hydration")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if get(data, state, "waterlogged") != Some("true") {
                if hydration > 0 {
                    let new = set(data, state, "hydration", &(hydration - 1).to_string());
                    replace_quietly(data, view, pos, new, random);
                }
            } else if hydration < 3 {
                let new = set(data, state, "hydration", &(hydration + 1).to_string());
                replace_quietly(data, view, pos, new, random);
            } else {
                // сам гастенок появится, когда будут сущности
                replace(data, view, pos, emptied(data, state), random);
            }
        }
        "cauldron" | "layered_cauldron" => fill_cauldron(data, view, pos, state, random),
        "coral" | "coral_plant" | "coral_fan" | "coral_wall_fan" => {
            if !wet(data, view, state, pos) {
                replace_quietly(data, view, pos, dead_coral(data, state), random);
            }
        }
        "dirt_path" => replace(data, view, pos, dirt(data), random),
        "target" => {
            if get(data, state, "power") != Some("0") {
                replace(data, view, pos, set(data, state, "power", "0"), random);
            }
        }
        // `ObserverBlock.tick`: импульс длиной в два тика.
        "observer" => {
            let powered = get(data, state, "powered") == Some("true");
            let new = set(
                data,
                state,
                "powered",
                if powered { "false" } else { "true" },
            );
            replace_quietly(data, view, pos, new, random);
            if !powered {
                schedule(data, view, new, pos, 2);
            }
            notify_behind(data, view, pos, facing(data, state), new, random);
        }
        "farmland" => {
            if !survives(data, view, state, pos) {
                replace(data, view, pos, dirt(data), random);
            }
        }
        "lectern" => {
            if get(data, state, "powered") == Some("true") {
                replace(data, view, pos, set(data, state, "powered", "false"), random);
            }
        }
        "composter" => {
            if get(data, state, "level") == Some("7") {
                replace(data, view, pos, set(data, state, "level", "8"), random);
                let name = "minecraft:block.composter.ready".to_string();
                redstone::knock(view, pos, name, 1.0, 1.0, false);
            }
        }
        _ if redstone::tick(data, view, pos, state, random) => {}
        _ if data.is_leaves(state) => {
            let mut distance = 7;
            for d in DIRECTIONS {
                distance = distance.min(leaf_distance(data, at(view, offset(pos, d))) + 1);
                if distance == 1 {
                    break;
                }
            }
            let new = set(data, state, "distance", &distance.to_string());
            replace(data, view, pos, new, random);
        }
        _ => {}
    }
    None
}

/// Неподвижный источник воды: только он может стать пузырьковым столбом.
pub(super) fn is_water_source(data: &BlockData, state: StateId) -> bool {
    data.reg.default_state("minecraft:water") == Some(state)
}

/// `BubbleColumnBlock.updateColumn`: вода от `pos` вверх становится столбом над песком душ или
/// магмой, а лишившийся опоры столб снова водой.
fn bubble(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let Some(column) = data.reg.default_state("minecraft:bubble_column") else {
        return;
    };
    let here = at(view, pos);
    let occupiable = |s: StateId| {
        data.reg.block_index_of(s) == data.reg.block_index_of(column) || is_water_source(data, s)
    };
    if !occupiable(here) {
        return;
    }
    let below = at(view, offset(pos, DOWN));
    let new = if data.reg.block_index_of(below) == data.reg.block_index_of(column) {
        below
    } else if let Some(drag) = column_below(data, below) {
        set(data, column, "drag", if drag { "true" } else { "false" })
    } else if data.reg.block_index_of(here) == data.reg.block_index_of(column) {
        data.reg.default_state("minecraft:water").unwrap_or(here)
    } else {
        here
    };
    replace_quietly(data, view, pos, new, random);
    let mut above = offset(pos, UP);
    while occupiable(at(view, above)) {
        if !set_flags(data, view, above, new, CLIENTS, random) {
            return;
        }
        above = offset(above, UP);
    }
}

/// Живому кораллу хватает воды в своей клетке или рядом.
pub(super) fn wet(data: &BlockData, view: &impl BlockView, state: StateId, pos: Pos) -> bool {
    data.has(state, flag::WATER)
        || DIRECTIONS
            .iter()
            .any(|&d| flagged(data, view, offset(pos, d), flag::WATER))
}

fn dirt(data: &BlockData) -> StateId {
    data.reg.default_state("minecraft:dirt").unwrap_or(data.air)
}

/// Мертвый двойник коралла (`dead_` перед именем), без воды и с той же стороной.
fn dead_coral(data: &BlockData, state: StateId) -> StateId {
    let name = data.reg.name(state).trim_start_matches("minecraft:");
    let Some(dead) = data.reg.default_state(&format!("minecraft:dead_{name}")) else {
        return state;
    };
    let dead = set(data, dead, "waterlogged", "false");
    if data.reg.has_property(dead, "facing") {
        set(data, dead, "facing", face_name(facing(data, state)))
    } else {
        dead
    }
}

/// `SpeleothemBlock.spawnFallingStalactite`: весь сталактит от этой клетки до острия срывается.
fn drop_stalactite(
    data: &BlockData,
    view: &mut impl BlockView,
    mut pos: Pos,
    random: &mut impl Random,
) {
    loop {
        let state = at(view, pos);
        let stalactite = data
            .tag("minecraft:speleothems")
            .is_ok_and(|t| t[state as usize])
            && get(data, state, "vertical_direction") == Some("down");
        if !stalactite {
            return;
        }
        replace(data, view, pos, emptied(data, state), random);
        if matches!(get(data, state, "thickness"), Some("tip" | "tip_merge")) {
            return;
        }
        pos = offset(pos, DOWN);
    }
}

/// `LevelChunk.postProcessGeneration` для клетки, отмеченной генерацией: тик жидкости, затем у
/// самой жидкости пузырьковый столб, а у блока обновление формы по соседям.
pub fn post_process(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    if let Some(fluid) = Fluid::of(data, state) {
        fluid_tick(data, view, pos, fluid.kind(), random);
    }
    if kind(data, state) == "liquid" {
        if is_water_source(data, state) {
            bubble(data, view, pos, random);
        }
        return;
    }
    // порядок `UPDATE_SHAPE_ORDER`: запад, восток, север, юг, вниз, вверх
    let mut new = state;
    for d in [
        (-1, 0, 0),
        (1, 0, 0),
        (0, 0, -1),
        (0, 0, 1),
        (0, -1, 0),
        (0, 1, 0),
    ] {
        let neighbour = at(view, offset(pos, d));
        let next = updated(data, view, new, pos, d, neighbour, random);
        // `updateShape` отвечает воздухом и залитому блоку, здесь вода за ним не остается
        new = if next != new && next == emptied(data, new) {
            data.air
        } else {
            next
        };
    }
    // флаг 276: соседи не узнают о смене, ни формой, ни `neighborChanged`
    if new != state {
        write(data, view, pos, new, KNOWN_SHAPE, random);
    }
}
