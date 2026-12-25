//! Установка блока командой (`BlockInput.place` и `ServerLevel.updateNeighboursOnBlockSet`).

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView};
use column_worldgen::random::Random;

use super::update::{
    CLIENTS, KNOWN_SHAPE, NEIGHBORS, SKIP_ON_PLACE, SKIP_SIDE_EFFECTS, SUPPRESS_DROPS,
    UPDATE_ORDER, after_removal, set_flags, updated,
};
use super::{Pos, at, emptied, notify, offset};

/// Ставит `given`; свойства `defined`, названные в команде, по соседям не меняются. Строгий режим
/// пишет блок как есть и никого не будит. `false`, если клетка не изменилась.
pub fn command_place(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    given: StateId,
    defined: &[(String, String)],
    strict: bool,
    random: &mut impl Random,
) -> bool {
    let old = at(view, pos);
    if strict {
        return old != given && view.set(pos.0, pos.1, pos.2, given);
    }
    // `Block.updateFromNeighbourShapes`
    let mut state = given;
    for d in UPDATE_ORDER {
        let neighbour = at(view, offset(pos, d));
        let next = updated(data, view, state, pos, d, neighbour, random);
        // `updateShape` отвечает воздухом и залитому блоку, здесь вода за ним не остается
        state = if next != state && next == emptied(data, state) {
            data.air
        } else {
            next
        };
    }
    if data.is_air_state(state) {
        state = given;
    }
    for (name, value) in defined {
        state = data.reg.with_property(state, name, value).unwrap_or(state);
    }
    if old == state {
        return false;
    }
    if set_flags(data, view, pos, state, CLIENTS, random) {
        return true;
    }
    at(view, pos) != old
}

/// Запись без соседей и побочных действий (816 у ванили).
const SILENT: u16 = KNOWN_SHAPE | SUPPRESS_DROPS | SKIP_SIDE_EFFECTS | SKIP_ON_PLACE;

fn copy_flags(strict: bool) -> u16 {
    if strict { CLIENTS | SILENT } else { CLIENTS }
}

/// `CloneCommands`: временный барьер, чтобы соседи не осыпались, пока область переписывается.
pub fn clone_barrier(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    strict: bool,
    random: &mut impl Random,
) {
    if let Some(barrier) = data.reg.default_state("minecraft:barrier") {
        set_flags(data, view, pos, barrier, copy_flags(strict) | SILENT, random);
    }
}

/// Копия блока на новом месте.
pub fn clone_place(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    strict: bool,
    random: &mut impl Random,
) -> bool {
    set_flags(data, view, pos, state, copy_flags(strict), random)
}

/// Уборка источника при переносе: воздух на место барьера.
pub fn clone_clear(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    strict: bool,
    random: &mut impl Random,
) {
    let flags = if strict {
        copy_flags(true)
    } else {
        CLIENTS | NEIGHBORS
    };
    set_flags(data, view, pos, data.air, flags, random);
}

/// Соседи узнают о блоке, поставленном командой на место `old`.
pub fn command_placed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    random: &mut impl Random,
) {
    let new = at(view, pos);
    if data.reg.block_index_of(old) != data.reg.block_index_of(new) {
        after_removal(data, view, pos, old, new, random);
    }
    notify(data, view, pos, old, random);
}
