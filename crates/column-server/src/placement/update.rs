//! Опора блоков (`canSurvive`) и обновление соседей после изменения (`updateShape`): по классам
//! блоков, с теми же сторонами, что у ванили.

use column_worldgen::blocks::StateId;
use column_worldgen::features::block_shape;
use column_worldgen::features::level::{BlockData, BlockView, Update, flag};
use column_worldgen::features::survival::{self, DIRECTIONS, face_name};
use column_worldgen::features::tree::shape as tree_shape;
use column_worldgen::random::Random;

use super::explosion;
use super::fire;
use super::fluid;
use super::piston;
use super::portal;
use super::rail;
use super::redstone;
use super::state::leaf_distance;
use super::tick::{frosted_around, is_water_source, scaffolding_distance, thaw, wet};
use super::{
    DOWN, EAST, NORTH, Pos, SOUTH, UP, WEST, at, attached_side, bool_text, emptied, facing,
    fall_delay, flagged, get, holds, kind, multiface_holds, offset, opposite, same_block, set,
    sturdy, tagged, wire, wire_connects,
};

/// `BlockBehaviour.UPDATE_SHAPE_ORDER`: запад, восток, север, юг, вниз, вверх.
pub(super) const UPDATE_ORDER: [Pos; 6] = [
    DIRECTIONS[4],
    DIRECTIONS[5],
    DIRECTIONS[2],
    DIRECTIONS[3],
    DIRECTIONS[0],
    DIRECTIONS[1],
];
/// Порядок `NeighborUpdater.UPDATE_ORDER`.
const NOTIFY_ORDER: [Pos; 6] = [WEST, EAST, DOWN, UP, NORTH, SOUTH];
/// Не глубже стольких обновлений формы подряд (`Block.UPDATE_LIMIT`).
const UPDATE_LIMIT: u16 = 512;
/// Больше стольких обновлений одна цепочка не тянет (`max-chained-neighbor-updates` по умолчанию).
const MAX_CHAINED: u32 = 1_000_000;

/// Флаги `Level.setBlock`.
pub(super) const NEIGHBORS: u16 = 1;
pub(super) const CLIENTS: u16 = 2;
pub(super) const IMMEDIATE: u16 = 8;
pub(super) const KNOWN_SHAPE: u16 = 16;
pub(super) const SUPPRESS_DROPS: u16 = 32;
pub(super) const MOVING: u16 = 64;
/// `UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS`: содержимое контейнера не высыпается.
pub(super) const SKIP_SIDE_EFFECTS: u16 = 256;
/// `UPDATE_SKIP_ON_PLACE`.
pub(super) const SKIP_ON_PLACE: u16 = 512;

/// `Level.setBlock` с флагом 3: пишет блок, соседи узнают о нем (`neighborChanged`) и
/// перестраиваются (`updateShape`).
pub(crate) fn replace(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    set_flags(data, view, pos, state, NEIGHBORS | CLIENTS, random);
}

/// `Level.setBlock` с флагом 2: соседи перестраиваются, но `neighborChanged` не получают.
pub(crate) fn replace_quietly(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    set_flags(data, view, pos, state, CLIENTS, random);
}

/// `Level.setBlock` целиком. Ложь, если блок не записан: он уже такой, позиция вне области или
/// обработчики убранного блока тут же его заменили.
pub(crate) fn set_flags(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    flags: u16,
    random: &mut impl Random,
) -> bool {
    set_limited(data, view, pos, state, flags, UPDATE_LIMIT, random)
}

fn set_limited(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    flags: u16,
    limit: u16,
    random: &mut impl Random,
) -> bool {
    let old = at(view, pos);
    if old == state || !write(data, view, pos, state, flags, random) {
        return false;
    }
    announce_limited(data, view, pos, old, state, flags, limit, random);
    true
}

/// `LevelChunk.setBlockState`: запись, `affectNeighborsAfterRemoval` (с флагом 1) и `onPlace`.
/// Соседей сообщает [`announce`].
pub(super) fn write(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    flags: u16,
    random: &mut impl Random,
) -> bool {
    let old = at(view, pos);
    if !view.set(pos.0, pos.1, pos.2, state) {
        return false;
    }
    if old != state {
        if flags & (NEIGHBORS | MOVING) != 0 {
            after_removal(data, view, pos, old, state, random);
            if !same_block(data, at(view, pos), state) {
                return false;
            }
        }
        if flags & SKIP_ON_PLACE == 0 {
            on_place(data, view, pos, old, state, random);
        }
    }
    true
}

/// То, что `Level.setBlock` делает после записи, если блок в клетке все еще `state`.
pub(super) fn announce(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    state: StateId,
    flags: u16,
    random: &mut impl Random,
) {
    announce_limited(data, view, pos, old, state, flags, UPDATE_LIMIT, random);
}

#[allow(clippy::too_many_arguments)]
fn announce_limited(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    state: StateId,
    flags: u16,
    limit: u16,
    random: &mut impl Random,
) {
    if at(view, pos) != state {
        return;
    }
    if flags & NEIGHBORS != 0 {
        notify(data, view, pos, old, random);
        if analog(data, state) {
            notify_comparators(data, view, pos, state, random);
        }
    }
    if flags & KNOWN_SHAPE == 0 && limit > 0 {
        // `-34` ванили: изменения формы соседей `neighborChanged` не зовут
        let flags = flags & !(NEIGHBORS | SUPPRESS_DROPS);
        let limit = limit - 1;
        wire_shapes(data, view, pos, old, flags, limit, random);
        shapes_limited(data, view, pos, state, flags, limit, random);
        wire_shapes(data, view, pos, state, flags, limit, random);
    }
}

fn shapes_limited(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    neighbour: StateId,
    flags: u16,
    limit: u16,
    random: &mut impl Random,
) {
    for d in UPDATE_ORDER {
        let update = Update::Shape {
            pos: offset(pos, d),
            toward: opposite(d),
            neighbour,
            flags,
            limit,
        };
        enqueue(data, view, update, random);
    }
}

/// `updateNeighbourShapes`: соседи `pos` перестраиваются, будто там стоит `neighbour`.
pub(super) fn shape_around(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    neighbour: StateId,
    flags: u16,
    random: &mut impl Random,
) {
    shapes_limited(data, view, pos, neighbour, flags, UPDATE_LIMIT, random);
}

/// `updateIndirectNeighbourShapes`: такое есть только у провода.
pub(super) fn indirect_shapes(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    flags: u16,
    random: &mut impl Random,
) {
    wire_shapes(data, view, pos, state, flags, UPDATE_LIMIT, random);
}

/// `updateIndirectNeighbourShapes` провода: провода этажом выше и ниже по его сторонам.
fn wire_shapes(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    flags: u16,
    limit: u16,
    random: &mut impl Random,
) {
    for d in wire::HORIZONTAL {
        for step in [DOWN, UP] {
            let Some(cell) = wire::indirect(data, view, state, pos, d, step) else {
                continue;
            };
            let toward = opposite(d);
            let update = Update::Shape {
                pos: cell,
                toward,
                neighbour: at(view, offset(cell, toward)),
                flags,
                limit,
            };
            enqueue(data, view, update, random);
        }
    }
}

/// `hasAnalogOutputSignal`: заполненность таких блоков читает компаратор.
fn analog(data: &BlockData, state: StateId) -> bool {
    matches!(
        kind(data, state),
        "composter"
            | "cake"
            | "candle_cake"
            | "cauldron"
            | "layered_cauldron"
            | "lava_cauldron"
            | "powder_snow_cauldron"
            | "end_portal_frame"
            | "beehive"
            | "respawn_anchor"
            | "copper_bulb_block"
            | "weathering_copper_bulb"
            | "copper_golem_statue"
            | "weathering_copper_golem_statue"
            | "chiseled_book_shelf"
            | "creaking_heart"
            | "decorated_pot"
            | "shelf"
            | "crafter"
            | "chest"
            | "trapped_chest"
            | "copper_chest"
            | "weathering_copper_chest"
            | "barrel"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "hopper"
            | "dispenser"
            | "dropper"
            | "shulker_box"
            | "brewing_stand"
            | "jukebox"
            | "lectern"
            | "detector_rail"
    )
}

/// `Level.updateNeighbourForOutputSignal`: компараторы рядом и за сплошным блоком.
pub(super) fn notify_comparators(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    for d in wire::HORIZONTAL {
        let mut cell = offset(pos, d);
        if kind(data, at(view, cell)) != "comparator" {
            if !data.has(at(view, cell), flag::CONDUCTOR) {
                continue;
            }
            cell = offset(cell, d);
            if kind(data, at(view, cell)) != "comparator" {
                continue;
            }
        }
        enqueue(data, view, Update::Neighbor { pos: cell, source }, random);
    }
}

/// Звук и частицы разрушенного блока; огонь гаснет без них.
pub(super) fn crumble(data: &BlockData, view: &mut impl BlockView, pos: Pos, state: StateId) {
    if !fire::is_fire(data, state) {
        view.level_event(pos, 2001, i32::from(state));
    }
}

/// `Level.updateNeighborsAt`: `neighborChanged` всех соседей; `source` блок, от которого весть.
pub(crate) fn notify(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    let update = Update::Around {
        pos,
        source,
        except: None,
        next: 0,
    };
    enqueue(data, view, update, random);
}

/// `neighborChanged` одной клетки.
pub(super) fn notify_one(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    enqueue(data, view, Update::Neighbor { pos, source }, random);
}

/// `updateNeighborsAtExceptFromFacing`.
pub(super) fn notify_except(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    except: Pos,
    random: &mut impl Random,
) {
    let update = Update::Around {
        pos,
        source,
        except: Some(except),
        next: 0,
    };
    enqueue(data, view, update, random);
}

/// `CollectingNeighborUpdater.addAndRun`: вне цепочки обновление выполняется сразу со всем, что за
/// собой потянет, внутри нее ждет конца текущего.
fn enqueue(data: &BlockData, view: &mut impl BlockView, update: Update, random: &mut impl Random) {
    let queue = view.updates();
    let nested = queue.count > 0;
    if queue.count < MAX_CHAINED {
        if nested {
            queue.added.push(update);
        } else {
            queue.stack.push(update);
        }
    }
    queue.count = queue.count.saturating_add(1);
    if !nested {
        drain(data, view, random);
    }
}

fn drain(data: &BlockData, view: &mut impl BlockView, random: &mut impl Random) {
    loop {
        let queue = view.updates();
        // поставленные текущим обновлением идут раньше оставшихся, в порядке постановки
        while let Some(update) = queue.added.pop() {
            queue.stack.push(update);
        }
        let Some(mut update) = queue.stack.pop() else {
            break;
        };
        while step(data, view, &mut update, random) {
            let queue = view.updates();
            if !queue.added.is_empty() {
                queue.stack.push(update);
                break;
            }
        }
    }
    view.updates().count = 0;
}

/// Выполняет обновление или очередную его часть; истина, если от него еще что-то осталось.
fn step(
    data: &BlockData,
    view: &mut impl BlockView,
    update: &mut Update,
    random: &mut impl Random,
) -> bool {
    match update {
        &mut Update::Neighbor { pos, source } => neighbor_changed(data, view, pos, source, random),
        Update::Around {
            pos,
            source,
            except,
            next,
        } => {
            let side = NOTIFY_ORDER[usize::from(*next)];
            *next += 1;
            if *except != Some(side) {
                neighbor_changed(data, view, offset(*pos, side), *source, random);
            }
            return usize::from(*next) < NOTIFY_ORDER.len();
        }
        &mut Update::Shape {
            pos,
            toward,
            neighbour,
            flags,
            limit,
        } => {
            let state = at(view, pos);
            let new = updated(data, view, state, pos, toward, neighbour, random);
            if new == state {
                return false;
            }
            // `Block.updateOrDestroy`: убранный блок разрушается
            if data.is_air_state(new) || new == emptied(data, state) {
                crumble(data, view, pos, state);
                if flags & SUPPRESS_DROPS == 0 {
                    view.drop_resources(pos, state);
                }
                set_limited(data, view, pos, new, NEIGHBORS | CLIENTS, limit, random);
            } else {
                set_limited(data, view, pos, new, flags & !SUPPRESS_DROPS, limit, random);
            }
        }
    }
    false
}

/// `BlockState.handleNeighborChanged`.
fn neighbor_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    match kind(data, state) {
        "frosted_ice" => {
            // ледяной корке без соседей держаться не за что
            if kind(data, source) == "frosted_ice" && frosted_around(data, view, pos) < 2 {
                thaw(data, view, pos, random);
            }
        }
        "liquid" => fluid::liquid_changed(data, view, pos, state, random),
        "sponge" => fluid::absorb(data, view, pos, random),
        "rail" | "powered_rail" | "detector_rail" => {
            rail_changed(data, view, pos, state, source, random);
        }
        "piston_base" => piston::check(data, view, pos, state),
        "tnt" => explosion::powered_tnt(data, view, pos, random),
        "piston_head" => {
            if piston::head_survives(data, view, state, pos) {
                let base = offset(pos, opposite(facing(data, state)));
                notify_one(data, view, base, source, random);
            }
        }
        _ => redstone::neighbor_changed(data, view, pos, state, source, random),
    }
}

/// `BaseRailBlock.neighborChanged`: рельсы без опоры снимаются, питаемые пересчитывают питание,
/// обычный переключает развилку.
fn rail_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    source: StateId,
    random: &mut impl Random,
) {
    let held = |cell: Pos| holds(view, cell, flag::STURDY_UP_RIGID);
    let slope = match get(data, state, "shape") {
        Some("ascending_east") => Some(EAST),
        Some("ascending_west") => Some(WEST),
        Some("ascending_north") => Some(NORTH),
        Some("ascending_south") => Some(SOUTH),
        _ => None,
    };
    if !held(offset(pos, DOWN)) || slope.is_some_and(|d| !held(offset(pos, d))) {
        view.drop_resources(pos, state);
        let left = emptied(data, state);
        replace(data, view, pos, left, random);
    } else if kind(data, state) == "powered_rail" {
        redstone::power_rail(data, view, pos, state, random);
    } else if kind(data, state) == "rail" {
        rail::switch(data, view, pos, state, source, random);
    }
}

/// `ObserverBlock.updateNeighborsInFront`: соседей будят клетка за спиной наблюдателя и ее соседи,
/// кроме него самого.
pub(super) fn notify_behind(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    facing: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    let behind = offset(pos, opposite(facing));
    let single = Update::Neighbor {
        pos: behind,
        source,
    };
    enqueue(data, view, single, random);
    notify_except(data, view, behind, source, facing, random);
}

/// `affectNeighborsAfterRemoval`: убранные механизмы будят соседей дальше своих.
pub(super) fn after_removal(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    new: StateId,
    random: &mut impl Random,
) {
    // рельсы отвечают и на смену своего состояния
    let rail = matches!(kind(data, new), "rail" | "powered_rail" | "detector_rail");
    if same_block(data, old, new) && !rail {
        return;
    }
    let powered = get(data, old, "powered") == Some("true");
    let below = offset(pos, DOWN);
    match kind(data, old) {
        "redstone_torch" | "redstone_wall_torch" => notify_around(data, view, pos, old, random),
        "piston_head" => piston::head_removed(data, view, pos, old, random),
        "shelf" => {
            notify_comparators(data, view, pos, old, random);
            redstone::unchain(data, view, pos, old, random);
        }
        // убранный контейнер тоже сообщает компараторам (`Containers.updateNeighboursAfterDestroy`)
        "chest"
        | "trapped_chest"
        | "copper_chest"
        | "weathering_copper_chest"
        | "barrel"
        | "shulker_box"
        | "furnace"
        | "blast_furnace"
        | "smoker"
        | "hopper"
        | "dispenser"
        | "dropper"
        | "brewing_stand"
        | "beehive"
        | "chiseled_book_shelf"
        | "crafter"
        | "creaking_heart"
        | "decorated_pot"
        | "jukebox"
        | "copper_golem_statue"
        | "weathering_copper_golem_statue"
            if !same_block(data, old, new) =>
        {
            notify_comparators(data, view, pos, old, random);
        }
        "repeater" | "comparator" => {
            notify_behind(data, view, pos, facing(data, old), old, random);
        }
        "observer" if powered => {
            notify_behind(data, view, pos, facing(data, old), old, random);
        }
        "redstone_wire" => {
            notify_around(data, view, pos, old, random);
            wire::update_power(data, view, pos, old, random);
            wire::notify_neighbors(data, view, pos, old, random);
        }
        "lever" | "button" if powered => notify_attached(data, view, pos, old, random),
        "pressure_plate" | "weighted_pressure_plate"
            if powered || get(data, old, "power").is_some_and(|p| p != "0") =>
        {
            notify(data, view, pos, old, random);
            notify(data, view, below, old, random);
        }
        "rail" | "powered_rail" | "detector_rail" => {
            if get(data, old, "shape").is_some_and(|s| s.starts_with("ascending")) {
                notify(data, view, offset(pos, UP), old, random);
            }
            if kind(data, old) != "rail" {
                notify(data, view, pos, old, random);
                notify(data, view, below, old, random);
            }
        }
        "lightning_rod" | "weathering_lightning_rod" if powered => {
            let held = offset(pos, opposite(facing(data, old)));
            notify(data, view, held, old, random);
        }
        "lectern" if powered => notify(data, view, below, old, random),
        "sculk_sensor" | "calibrated_sculk_sensor"
            if get(data, old, "sculk_sensor_phase") == Some("active") =>
        {
            notify(data, view, pos, old, random);
            notify(data, view, below, old, random);
        }
        _ => {}
    }
}

/// `updateNeighborsAt` всех шести клеток вокруг: так будит соседей красный факел.
pub(super) fn notify_around(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    source: StateId,
    random: &mut impl Random,
) {
    for d in DIRECTIONS {
        notify(data, view, offset(pos, d), source, random);
    }
}

/// Рычаг и кнопка будят соседей своих и блока, на котором висят.
pub(super) fn notify_attached(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    notify(data, view, pos, state, random);
    let support = offset(pos, opposite(attached_side(data, state)));
    notify(data, view, support, state, random);
}

/// `onPlace` блоков, которым он ставит тик: падающий проверит опору, коралл без воды погибнет,
/// яйцо вылупится, жидкость потечет, губка впитает воду.
fn on_place(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    state: StateId,
    random: &mut impl Random,
) {
    if let Some(delay) = fall_delay(data, state) {
        schedule(data, view, state, pos, delay);
    }
    let below = offset(pos, DOWN);
    let new_block = !same_block(data, old, state);
    let powered = || get(data, state, "powered") == Some("true");
    match kind(data, state) {
        // громоотвод, поставленный заряженным, гаснет тиком
        "lightning_rod" | "weathering_lightning_rod" if new_block && powered() => {
            schedule(data, view, state, pos, 8);
        }
        "scaffolding" => schedule(data, view, state, pos, 1),
        "frosted_ice" if new_block => {
            let wait = 60 + random.next_int_bounded(61);
            schedule(data, view, state, pos, wait);
        }
        "fire" | "soul_fire" => fire::placed(data, view, pos, new_block, state, random),
        "coral" | "coral_plant" | "coral_fan" | "coral_wall_fan"
            if !wet(data, view, state, pos) =>
        {
            let delay = 60 + random.next_int_bounded(40);
            schedule(data, view, state, pos, delay);
        }
        "sniffer_egg" => {
            // на мхе яйцо созревает вдвое быстрее
            let boosted = tagged(data, "minecraft:sniffer_egg_hatch_boost", at(view, below));
            let delay = if boosted { 4000 } else { 8000 } + random.next_int_bounded(300);
            schedule(data, view, state, pos, delay);
        }
        "liquid" => fluid::liquid_changed(data, view, pos, state, random),
        "sponge" if new_block => fluid::absorb(data, view, pos, random),
        "rail" | "powered_rail" | "detector_rail" if new_block => {
            rail::on_place(data, view, pos, state, random);
        }
        "piston_base" if new_block && view.moving(pos.0, pos.1, pos.2).is_none() => {
            piston::check(data, view, pos, state);
        }
        // полный компостер дозревает за секунду
        "composter" if get(data, state, "level") == Some("7") => {
            schedule(data, view, state, pos, 20);
        }
        "tnt" if !same_block(data, old, state) => explosion::powered_tnt(data, view, pos, random),
        _ => redstone::on_place(data, view, pos, old, state, random),
    }
}

/// Делает ли блок из воды над собой пузырьковый столб, и тянет ли тот вниз.
pub(super) fn column_below(data: &BlockData, below: StateId) -> Option<bool> {
    if tagged(data, "minecraft:enables_bubble_column_push_up", below) {
        Some(false)
    } else {
        tagged(data, "minecraft:enables_bubble_column_drag_down", below).then_some(true)
    }
}

/// Держится ли блок на своем месте (`canSurvive`).
pub(crate) fn survives(data: &BlockData, view: &impl BlockView, state: StateId, pos: Pos) -> bool {
    let below = offset(pos, DOWN);
    let above = offset(pos, UP);
    let under = at(view, below);
    let on = |tag: &str| tagged(data, tag, under);
    let lit = || view.brightness(pos.0, pos.1, pos.2) >= 8;
    let upper = || get(data, state, "half") == Some("upper");
    match kind(data, state) {
        "torch" | "redstone_torch" | "candle" => holds(view, below, flag::STURDY_UP_CENTER),
        "wall_torch"
        | "redstone_wall_torch"
        | "ladder"
        | "trip_wire_hook"
        | "amethyst_cluster"
        | "base_coral_wall_fan"
        | "coral_wall_fan" => {
            let f = facing(data, state);
            sturdy(view, offset(pos, opposite(f)), f)
        }
        "base_coral_plant" | "base_coral_fan" | "coral_plant" | "coral_fan" => {
            holds(view, below, flag::STURDY_UP)
        }
        "wall_sign" | "wall_banner" => flagged(
            data,
            view,
            offset(pos, opposite(facing(data, state))),
            flag::SOLID,
        ),
        "standing_sign" | "banner" | "cake" | "candle_cake" => data.has(under, flag::SOLID),
        "lever" | "button" => {
            let side = attached_side(data, state);
            sturdy(view, offset(pos, opposite(side)), side)
        }
        "bell" => match get(data, state, "attachment") {
            Some("floor") => holds(view, below, flag::STURDY_UP),
            Some("ceiling") => holds(view, above, flag::STURDY_DOWN_CENTER),
            _ => {
                let f = facing(data, state);
                sturdy(view, offset(pos, f), opposite(f))
            }
        },
        "lantern" | "weathering_lantern" => {
            if get(data, state, "hanging") == Some("true") {
                holds(view, above, flag::STURDY_DOWN_CENTER)
            } else {
                holds(view, below, flag::STURDY_UP_CENTER)
            }
        }
        "ceiling_hanging_sign" => holds(view, above, flag::STURDY_DOWN_CENTER),
        "rail" | "powered_rail" | "detector_rail" | "repeater" | "comparator" => {
            holds(view, below, flag::STURDY_UP_RIGID)
        }
        "redstone_wire" => holds(view, below, flag::STURDY_UP) || kind(data, under) == "hopper",
        "pressure_plate" | "weighted_pressure_plate" => {
            holds(view, below, flag::STURDY_UP_RIGID | flag::STURDY_UP_CENTER)
        }
        "wool_carpet" => !data.is_air_state(under),
        "cocoa" => tagged(
            data,
            "minecraft:supports_cocoa",
            at(view, offset(pos, facing(data, state))),
        ),
        "door" | "weathering_copper_door" => {
            if upper() {
                same_block(data, under, state)
            } else {
                data.has(under, flag::STURDY_UP)
            }
        }
        "nether_wart" => on("minecraft:supports_nether_wart"),
        "wither_rose" => on("minecraft:supports_wither_rose"),
        "bamboo_sapling" => on("minecraft:supports_bamboo"),
        "crop" | "beetroot" | "carrot" | "potato" | "torchflower_crop" => {
            lit() && on("minecraft:supports_crops")
        }
        "stem" | "attached_stem" => {
            if data.reg.name(state).contains("pumpkin") {
                on("minecraft:supports_pumpkin_stem")
            } else {
                on("minecraft:supports_melon_stem")
            }
        }
        "pitcher_crop" => {
            if upper() {
                same_block(data, under, state) && get(data, under, "half") == Some("lower")
            } else {
                lit() && on("minecraft:supports_crops")
            }
        }
        "bubble_column" => same_block(data, under, state) || column_below(data, under).is_some(),
        "farmland" => {
            !flagged(data, view, above, flag::SOLID)
                || tagged(data, "minecraft:maintains_farmland", at(view, above))
        }
        "dirt_path" => {
            !flagged(data, view, above, flag::SOLID) || kind(data, at(view, above)) == "fence_gate"
        }
        "chorus_flower" => chorus_flower_holds(data, view, pos),
        "chorus_plant" => chorus_plant_holds(data, view, state, pos),
        "weeping_vines" | "weeping_vines_plant" | "twisting_vines" | "twisting_vines_plant" => {
            let behind = offset(pos, opposite(growth(data, state)));
            family(data, state, at(view, behind)) || sturdy(view, behind, growth(data, state))
        }
        "hanging_moss" => {
            flagged(data, view, above, flag::FACE_FULL[0])
                || same_block(data, at(view, above), state)
        }
        "glow_lichen" | "multiface" | "sculk_vein" => {
            let mut faces = DIRECTIONS
                .iter()
                .filter(|&&d| get(data, state, face_name(d)) == Some("true"))
                .peekable();
            faces.peek().is_some() && faces.all(|&d| multiface_holds(data, view, pos, d))
        }
        "vine" => {
            tree_shape::vine_has_faces(view, tree_shape::vine_updated_state(view, state, pos))
        }
        "pointed_dripstone" | "sulfur_spike" => tree_shape::speleothem_survives(view, state, pos),
        "scaffolding" => scaffolding_distance(data, view, pos) < 7,
        "piston_head" => piston::head_survives(data, view, state, pos),
        _ if survival::is_supported(data, state) => {
            survival::can_survive(view, state, pos.0, pos.1, pos.2)
        }
        _ => true,
    }
}

/// Куда растет лоза или водоросль.
pub(super) fn growth(data: &BlockData, state: StateId) -> Pos {
    match kind(data, state) {
        "weeping_vines" | "weeping_vines_plant" | "cave_vines" | "cave_vines_plant" => DOWN,
        _ => UP,
    }
}

/// Верхушка или тело того же растения (`weeping_vines` и `weeping_vines_plant`).
pub(super) fn family(data: &BlockData, state: StateId, other: StateId) -> bool {
    let root = |s: StateId| data.reg.name(s).trim_end_matches("_plant");
    root(state) == root(other)
}

/// `ChorusFlowerBlock.canSurvive`.
fn chorus_flower_holds(data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
    let under = at(view, offset(pos, DOWN));
    let plant = |s: StateId| data.reg.name(s) == "minecraft:chorus_plant";
    if plant(under) || tagged(data, "minecraft:supports_chorus_flower", under) {
        return true;
    }
    if !data.is_air_state(under) {
        return false;
    }
    let mut found = false;
    for d in &DIRECTIONS[2..] {
        let neighbour = at(view, offset(pos, *d));
        if plant(neighbour) {
            if found {
                return false;
            }
            found = true;
        } else if !data.is_air_state(neighbour) {
            return false;
        }
    }
    found
}

/// `ChorusPlantBlock.canSurvive`.
fn chorus_plant_holds(data: &BlockData, view: &impl BlockView, state: StateId, pos: Pos) -> bool {
    let under = at(view, offset(pos, DOWN));
    let ground = |s: StateId| tagged(data, "minecraft:supports_chorus_plant", s);
    let squeezed = !data.is_air_state(at(view, offset(pos, UP))) && !data.is_air_state(under);
    for d in &DIRECTIONS[2..] {
        let next = offset(pos, *d);
        if same_block(data, at(view, next), state) {
            if squeezed {
                return false;
            }
            let below = at(view, offset(next, DOWN));
            if same_block(data, below, state) || ground(below) {
                return true;
            }
        }
    }
    same_block(data, under, state) || ground(under)
}

/// Есть ли вода рядом с бетонным порошком (`ConcretePowderBlock.touchesLiquid`).
pub(super) fn touches_water(data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
    DIRECTIONS.into_iter().any(|d| {
        // Снизу вода считается, только когда ею залита сама клетка порошка.
        if d == DOWN && !flagged(data, view, pos, flag::WATER) {
            return false;
        }
        let neighbour = at(view, offset(pos, d));
        data.has(neighbour, flag::WATER) && !data.has(neighbour, flag::sturdy_face(opposite(d)))
    })
}

/// Инструмент нотного блока по блокам над и под ним (`NoteBlock.setInstrument`).
pub(super) fn tuned(data: &BlockData, view: &impl BlockView, state: StateId, pos: Pos) -> StateId {
    let (above, heard) = data.instrument(at(view, offset(pos, UP)));
    let index = if heard {
        above
    } else {
        match data.instrument(at(view, offset(pos, DOWN))) {
            (_, true) => 0,
            (below, false) => below,
        }
    };
    let info = data.reg.block_of(state);
    let name = info
        .properties
        .iter()
        .find(|p| p.name == "instrument")
        .and_then(|p| p.values.get(index));
    match name {
        Some(name) => set(data, state, "instrument", name),
        None => state,
    }
}

/// Медный сундук любой степени окисления: такие срастаются друг с другом.
pub(super) fn copper_chest(data: &BlockData, state: StateId) -> bool {
    matches!(
        kind(data, state),
        "copper_chest" | "weathering_copper_chest"
    )
}

/// Сторона, с которой у сундука вторая половина.
pub(crate) fn chest_partner(data: &BlockData, state: StateId) -> Pos {
    let f = facing(data, state);
    if get(data, state, "type") == Some("left") {
        super::clockwise(f)
    } else {
        super::counter_clockwise(f)
    }
}

/// `CopperChestBlock.updateShape`: сросшийся медный сундук перенимает блок половины.
fn copper_chest_updated(data: &BlockData, state: StateId, dir: Pos, neighbour: StateId) -> StateId {
    let connects = copper_chest(data, neighbour) && dir.1 == 0;
    let mut new = state;
    if connects {
        let theirs = get(data, neighbour, "type");
        if get(data, state, "type") == Some("single")
            && theirs != Some("single")
            && facing(data, state) == facing(data, neighbour)
            && chest_partner(data, neighbour) == opposite(dir)
        {
            let flipped = if theirs == Some("left") {
                "right"
            } else {
                "left"
            };
            new = set(data, new, "type", flipped);
        }
    } else if chest_partner(data, new) == dir {
        new = set(data, new, "type", "single");
    }
    if copper_chest(data, neighbour)
        && get(data, new, "type") != Some("single")
        && chest_partner(data, new) == dir
    {
        let block = data.reg.block_of(neighbour).default_state;
        return super::carry(data, new, block);
    }
    new
}

/// `GrowingPlantHeadBlock` и `GrowingPlantBodyBlock`: верхушка под новым звеном становится телом,
/// тело без продолжения становится верхушкой случайного возраста.
fn growing(
    data: &BlockData,
    view: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: Pos,
    neighbour: StateId,
    random: &mut impl Random,
) -> StateId {
    let growth = growth(data, state);
    let name = data.reg.name(state);
    let head = !name.ends_with("_plant");
    // ламинария, оставаясь собой, тикает своей водой
    let soaked = matches!(kind(data, state), "kelp" | "kelp_plant");
    let stays = |view: &mut _| {
        if soaked {
            fluid::schedule_water(view, pos);
        }
        state
    };
    if dir == opposite(growth) && !survives(data, view, state, pos) {
        schedule(data, view, state, pos, 1);
        return stays(view);
    }
    let extended = family(data, state, neighbour);
    let other = |wanted: String| data.reg.default_state(&wanted).unwrap_or(state);
    let new = if head {
        let ahead = family(data, state, at(view, offset(pos, growth)));
        let buried = dir == opposite(growth) && ahead;
        if !buried && (dir != growth || !extended) {
            return stays(view);
        }
        other(format!("{name}_plant"))
    } else {
        if dir != growth || extended {
            return stays(view);
        }
        let head = other(name.trim_end_matches("_plant").to_string());
        let age = random.next_int_bounded(25).to_string();
        set(data, head, "age", &age)
    };
    // Светящиеся ягоды переезжают вместе с блоком.
    match get(data, state, "berries") {
        Some(berries) => set(data, new, "berries", berries),
        None => new,
    }
}

pub(crate) fn schedule(
    data: &BlockData,
    view: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    delay: i32,
) {
    let block = data.reg.block_index_of(state);
    view.schedule_block_tick(pos.0, pos.1, pos.2, block, delay);
}

/// Живой коралл без воды рядом планирует свою гибель, расходуя случайное число.
fn coral_dies(
    data: &BlockData,
    view: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    random: &mut impl Random,
) {
    let wet = data.has(state, flag::WATER)
        || DIRECTIONS
            .iter()
            .any(|&d| flagged(data, view, offset(pos, d), flag::WATER));
    if !wet {
        let delay = 60 + random.next_int_bounded(40);
        schedule(data, view, state, pos, delay);
    }
}

/// `BlockState.updateShape`: что станет с блоком в `pos` после изменения соседа со стороны `dir`;
/// `neighbour`: новое состояние этого соседа.
pub(super) fn updated(
    data: &BlockData,
    view: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: Pos,
    neighbour: StateId,
    random: &mut impl Random,
) -> StateId {
    if data.is_air_state(state) {
        return state;
    }
    // Залитый водой блок при изменении рядом ставит тик воды.
    if tree_shape::waterlogged_tick(view, state, pos, dir) {
        fluid::schedule_water(view, pos);
    }
    // Ответ `AIR` значит убрать блок: на его месте остается жидкость.
    let gone = emptied(data, state);
    let checked = |view: &mut _| {
        if survives(data, view, state, pos) {
            state
        } else {
            gone
        }
    };
    // `FallingBlock.updateShape`: любое изменение рядом перепроверяет опору; порошок бетона у воды
    // вместо этого твердеет.
    if let Some(delay) = fall_delay(data, state)
        && !(kind(data, state) == "concrete_powder" && touches_water(data, view, pos))
    {
        schedule(data, view, state, pos, delay);
    }
    match kind(data, state) {
        // Растения, ковры и снег пропадают без опоры, с какой бы стороны ни пришло изменение;
        // рельсы так убирает `neighborChanged`.
        "flower" | "tall_grass" | "bush" | "sapling" | "sweet_berry_bush" | "firefly_bush"
        | "eyeblossom" | "flower_bed" | "leaf_litter" | "dry_vegetation" | "short_dry_grass"
        | "tall_dry_grass" | "azalea" | "mushroom" | "cactus_flower" | "lily_pad"
        | "wither_rose" | "nether_roots" | "nether_fungus" | "nether_sprouts" | "nether_wart"
        | "sea_pickle" | "stem" | "crop" | "beetroot" | "carrot" | "potato"
        | "torchflower_crop" | "mangrove_propagule" | "carpet" | "wool_carpet" | "snow_layer"
        | "frogspawn" | "soul_fire" => checked(view),
        "piston_head" if dir == opposite(facing(data, state)) => checked(view),
        "redstone_wire" if dir == DOWN => checked(view),
        "redstone_wire" => wire::shaped(data, view, state, pos, dir),
        "repeater" | "comparator" if dir == DOWN => checked(view),
        "repeater" if (dir.0 != 0) != (facing(data, state).0 != 0) => {
            let locked = redstone::repeater_locked(data, view, pos, state);
            set(data, state, "locked", bool_text(locked))
        }
        // расстояние до опоры подмостки пересчитывают тиком
        "scaffolding" => {
            schedule(data, view, state, pos, 1);
            state
        }
        // огонь заодно решает заново, к каким соседям прижаться
        "fire" if survives(data, view, state, pos) => {
            let age = get(data, state, "age").and_then(|v| v.parse().ok());
            fire::with_age(data, view, pos, age.unwrap_or(0))
        }
        "fire" => gone,
        // `SeagrassBlock.updateShape`: пока трава держится, ее вода тикает.
        "seagrass" => {
            if !survives(data, view, state, pos) {
                return gone;
            }
            fluid::schedule_water(view, pos);
            state
        }
        // Остальным опора нужна только с одной стороны.
        "torch"
        | "redstone_torch"
        | "banner"
        | "standing_sign"
        | "cake"
        | "candle_cake"
        | "pressure_plate"
        | "weighted_pressure_plate"
        | "base_coral_plant"
        | "base_coral_fan" => {
            if dir == DOWN {
                checked(view)
            } else {
                state
            }
        }
        "ceiling_hanging_sign" | "spore_blossom" | "hanging_roots" => {
            if dir == UP {
                checked(view)
            } else {
                state
            }
        }
        "wall_torch"
        | "redstone_wall_torch"
        | "ladder"
        | "trip_wire_hook"
        | "wall_sign"
        | "wall_banner"
        | "base_coral_wall_fan"
        | "amethyst_cluster" => {
            if opposite(dir) == facing(data, state) {
                checked(view)
            } else {
                state
            }
        }
        "cocoa" => {
            if dir == facing(data, state) {
                checked(view)
            } else {
                state
            }
        }
        "lantern" | "weathering_lantern" => {
            let hanging = get(data, state, "hanging") == Some("true");
            if dir == if hanging { UP } else { DOWN } {
                checked(view)
            } else {
                state
            }
        }
        "lever" | "button" | "grindstone" => {
            if opposite(dir) == attached_side(data, state) {
                checked(view)
            } else {
                state
            }
        }
        "nether_portal" => {
            if portal::holds(data, view, state, pos, dir, neighbour) {
                state
            } else {
                gone
            }
        }
        "coral" => {
            coral_dies(data, view, state, pos, random);
            state
        }
        "coral_plant" | "coral_fan" => {
            if dir == DOWN && !survives(data, view, state, pos) {
                return gone;
            }
            coral_dies(data, view, state, pos, random);
            state
        }
        "coral_wall_fan" => {
            if opposite(dir) == facing(data, state) && !survives(data, view, state, pos) {
                return gone;
            }
            coral_dies(data, view, state, pos, random);
            state
        }
        "bell" => {
            let f = facing(data, state);
            let attachment = get(data, state, "attachment");
            let support = match attachment {
                Some("floor") => DOWN,
                Some("ceiling") => UP,
                _ => f,
            };
            if dir == support
                && attachment != Some("double_wall")
                && !survives(data, view, state, pos)
            {
                gone
            } else if attachment == Some("double_wall")
                && (dir == f || dir == opposite(f))
                && !data.has(neighbour, flag::sturdy_face(dir))
            {
                let single = set(data, state, "attachment", "single_wall");
                set(data, single, "facing", face_name(opposite(dir)))
            } else if attachment == Some("single_wall")
                && dir == opposite(f)
                && data.has(neighbour, flag::sturdy_face(f))
            {
                set(data, state, "attachment", "double_wall")
            } else {
                state
            }
        }
        "bed" => {
            let other_half = if get(data, state, "part") == Some("foot") {
                facing(data, state)
            } else {
                opposite(facing(data, state))
            };
            if dir != other_half {
                state
            } else if same_block(data, neighbour, state)
                && get(data, neighbour, "part") != get(data, state, "part")
            {
                match get(data, neighbour, "occupied") {
                    Some(occupied) => set(data, state, "occupied", occupied),
                    None => state,
                }
            } else {
                gone
            }
        }
        "double_plant" | "tall_flower" | "tall_seagrass" | "small_dripleaf" | "pitcher_crop" => {
            let age: u8 = get(data, state, "age")
                .and_then(|a| a.parse().ok())
                .unwrap_or(0);
            if kind(data, state) == "pitcher_crop" && age < 3 {
                return checked(view);
            }
            let lower = get(data, state, "half") == Some("lower");
            let toward_other = dir.1 != 0 && lower == (dir == UP);
            let paired = same_block(data, neighbour, state)
                && get(data, neighbour, "half") != get(data, state, "half");
            if toward_other && !paired {
                gone
            } else {
                checked(view)
            }
        }
        "big_dripleaf" => {
            if dir == DOWN && !survives(data, view, state, pos) {
                gone
            } else if dir == UP && same_block(data, neighbour, state) {
                let stem = data.reg.default_state("minecraft:big_dripleaf_stem");
                super::carry(data, state, stem.unwrap_or(state))
            } else {
                state
            }
        }
        "bamboo_stalk" => {
            let age = |s: StateId| get(data, s, "age").unwrap_or("0");
            if !survives(data, view, state, pos) {
                schedule(data, view, state, pos, 1);
            }
            if dir == UP && same_block(data, neighbour, state) && age(neighbour) > age(state) {
                set(
                    data,
                    state,
                    "age",
                    if age(state) == "0" { "1" } else { "0" },
                )
            } else {
                state
            }
        }
        "bamboo_sapling" => {
            if !survives(data, view, state, pos) {
                gone
            } else if dir == UP && kind(data, neighbour) == "bamboo_stalk" {
                data.reg.default_state("minecraft:bamboo").unwrap_or(state)
            } else {
                state
            }
        }
        // Эти ломаются запланированным тиком.
        "cactus" | "sugar_cane" => {
            if !survives(data, view, state, pos) {
                schedule(data, view, state, pos, 1);
            }
            state
        }
        "dirt_path" | "farmland" => {
            if dir == UP && !survives(data, view, state, pos) {
                schedule(data, view, state, pos, 1);
            }
            state
        }
        "big_dripleaf_stem" => {
            if dir.1 != 0 && !survives(data, view, state, pos) {
                schedule(data, view, state, pos, 1);
            }
            state
        }
        "chorus_flower" => {
            if dir != UP && !survives(data, view, state, pos) {
                schedule(data, view, state, pos, 1);
            }
            state
        }
        "chorus_plant" => {
            if !survives(data, view, state, pos) {
                schedule(data, view, state, pos, 1);
                return state;
            }
            let joined = same_block(data, neighbour, state)
                || data.reg.name(neighbour) == "minecraft:chorus_flower"
                || dir == DOWN && tagged(data, "minecraft:supports_chorus_plant", neighbour);
            set(data, state, face_name(dir), bool_text(joined))
        }
        "kelp"
        | "kelp_plant"
        | "weeping_vines"
        | "weeping_vines_plant"
        | "twisting_vines"
        | "twisting_vines_plant"
        | "cave_vines"
        | "cave_vines_plant" => growing(data, view, state, pos, dir, neighbour, random),
        "campfire" => {
            if dir == DOWN {
                let hay = data.reg.name(neighbour) == "minecraft:hay_block";
                set(data, state, "signal_fire", bool_text(hay))
            } else {
                state
            }
        }
        "grass" | "snowy_dirt" | "mycelium" => {
            if dir == UP {
                let snow = tagged(data, "minecraft:snow", neighbour);
                set(data, state, "snowy", bool_text(snow))
            } else {
                state
            }
        }
        // `LiquidBlock.updateShape`: у источника жидкость потечет, и вода над песком душ или
        // магмой станет пузырьковым столбом.
        "liquid" => {
            fluid::source_updated(data, view, pos, state, neighbour);
            if dir == DOWN
                && is_water_source(data, state)
                && column_below(data, neighbour).is_some()
            {
                schedule(data, view, state, pos, 20);
            }
            state
        }
        // `ObserverBlock.updateShape`: изменение перед наблюдателем дает импульс.
        "observer" => {
            if facing(data, state) == dir && get(data, state, "powered") == Some("false") {
                schedule(data, view, state, pos, 2);
            }
            state
        }
        "creaking_heart" => {
            schedule(data, view, state, pos, 1);
            state
        }
        // `BubbleColumnBlock.updateShape`: столб перестраивается тиком.
        "bubble_column" => {
            fluid::schedule_water(view, pos);
            let grows = dir == UP
                && !same_block(data, neighbour, state)
                && is_water_source(data, neighbour);
            if !survives(data, view, state, pos) || dir == DOWN || grows {
                schedule(data, view, state, pos, 5);
            }
            state
        }
        "huge_mushroom" => {
            if same_block(data, neighbour, state) {
                set(data, state, face_name(dir), "false")
            } else {
                state
            }
        }
        "glow_lichen" | "multiface" | "sculk_vein" => {
            let has = |s: StateId, d: Pos| get(data, s, face_name(d)) == Some("true");
            if !DIRECTIONS.iter().any(|&d| has(state, d)) {
                return gone;
            }
            let full = flag::FACE_FULL[survival::face_index(opposite(dir))];
            if !has(state, dir) || data.has(neighbour, full) {
                return state;
            }
            let trimmed = set(data, state, face_name(dir), "false");
            if DIRECTIONS.iter().any(|&d| has(trimmed, d)) {
                trimmed
            } else {
                gone
            }
        }
        "tripwire" => {
            if dir.1 == 0 {
                let joined = wire_connects(data, neighbour, dir);
                set(data, state, face_name(dir), bool_text(joined))
            } else {
                state
            }
        }
        "concrete_powder" => {
            if touches_water(data, view, pos) {
                let hard = data.reg.name(state).trim_end_matches("_powder");
                data.reg.default_state(hard).unwrap_or(state)
            } else {
                state
            }
        }
        "note" => {
            if dir.1 != 0 {
                tuned(data, view, state, pos)
            } else {
                state
            }
        }
        "copper_chest" | "weathering_copper_chest" => {
            copper_chest_updated(data, state, dir, neighbour)
        }
        "stair"
        | "weathering_copper_stair"
        | "fence"
        | "fence_gate"
        | "wall"
        | "iron_bars"
        | "stained_glass_pane"
        | "weathering_copper_bar"
        | "chest"
        | "trapped_chest"
        | "door"
        | "weathering_copper_door"
        | "attached_stem" => {
            let kind = data.reg.block_of(state).kind.clone();
            block_shape::update_shape(view, state, &kind, pos, dir, neighbour).unwrap_or(state)
        }
        "vine" | "mossy_carpet" | "hanging_moss" | "potent_sulfur" | "pointed_dripstone"
        | "sulfur_spike" => {
            let next = offset(pos, dir);
            tree_shape::new_shape(view, state, pos, dir, next, neighbour)
        }
        // `LeavesBlock.updateShape`: расстояние до ствола пересчитывается тиком.
        _ if data.is_leaves(state) => {
            let from_neighbour = leaf_distance(data, neighbour) + 1;
            if from_neighbour != 1 || leaf_distance(data, state) != from_neighbour {
                schedule(data, view, state, pos, 1);
            }
            state
        }
        _ => state,
    }
}
