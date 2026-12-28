//! Механизмы редстоуна: что они делают по `neighborChanged`, по тику, при постановке и по щелчку.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, Sound, flag};
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::piston;
use super::signal::{self, Wires};
use super::update::{
    CLIENTS, NEIGHBORS, chest_partner, notify, notify_around, notify_attached, notify_behind,
    notify_comparators, replace, replace_quietly, schedule, set_flags, survives,
};
use super::{
    DIRECTIONS, DOWN, EAST, NORTH, Pos, SOUTH, UP, WEST, at, bool_text, facing, fluid, get, kind,
    offset, opposite, same_block, set, wire,
};

/// `TickPriority`.
const EXTREMELY_HIGH: i8 = -3;
const VERY_HIGH: i8 = -2;
const HIGH: i8 = -1;
const NORMAL: i8 = 0;

/// Факел гаснет надолго после стольких выключений за [`TOGGLE_WINDOW`] тиков.
const MAX_TOGGLES: usize = 8;
const TOGGLE_WINDOW: i64 = 60;
const RESTART_DELAY: i32 = 160;

pub(super) fn is(data: &BlockData, state: StateId, property: &str) -> bool {
    get(data, state, property) == Some("true")
}

pub(super) fn with(data: &BlockData, state: StateId, property: &str, on: bool) -> StateId {
    set(data, state, property, bool_text(on))
}

pub fn powered_by(data: &BlockData, view: &impl BlockView, pos: Pos) -> bool {
    signal::has_neighbor_signal(data, view, pos)
}

/// `SoundSource.RECORDS`.
const RECORDS: u8 = 2;
/// `SoundSource.BLOCKS`.
pub(super) const BLOCKS: u8 = 4;

/// Материал в имени звука двери, люка, калитки и кнопки (`BlockSetType`, `WoodType`); пусто у
/// обычного дерева.
fn material(block: &str) -> &'static str {
    let name = block.trim_start_matches("minecraft:");
    let starts = |prefix: &str| name.starts_with(prefix);
    if name.contains("copper") {
        "copper"
    } else if starts("iron_") {
        "iron"
    } else if starts("cherry_") {
        "cherry_wood"
    } else if starts("bamboo_") {
        "bamboo_wood"
    } else if starts("crimson_") || starts("warped_") {
        "nether_wood"
    } else if starts("stone_") || starts("polished_") {
        "stone"
    } else {
        ""
    }
}

pub(super) fn knock(
    view: &mut impl BlockView,
    pos: Pos,
    name: String,
    volume: f32,
    pitch: f32,
    own: bool,
) {
    view.sound(Sound {
        pos,
        source: BLOCKS,
        name,
        volume,
        pitch,
        own,
    });
}

/// `BellBlock.attemptToRing`: звон, а качается колокол у клиента по событию блока.
pub(super) fn ring(view: &mut impl BlockView, pos: Pos, side: Pos) {
    let index = DIRECTIONS.iter().position(|&d| d == side).unwrap_or(0) as u8;
    view.block_event(pos, 1, index);
    let name = "minecraft:block.bell.use".to_string();
    knock(view, pos, name, 2.0, 1.0, false);
}

/// `BellBlock.isProperHit`: звонят только сбоку по самому колоколу, с подходящей стороны.
pub(super) fn hits_bell(data: &BlockData, state: StateId, face: Pos, height: f32) -> bool {
    if face.1 != 0 || height > 0.8124 {
        return false;
    }
    let along = (facing(data, state).0 != 0) == (face.0 != 0);
    match get(data, state, "attachment") {
        Some("floor") => along,
        Some("single_wall" | "double_wall") => !along,
        _ => true,
    }
}

/// Дверь, люк или калитка открылись или закрылись: высота тона берется из случайных чисел мира.
/// `own` значит, что это сделал щелчок игрока.
pub(super) fn swing(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    open: bool,
    own: bool,
    random: &mut impl Random,
) {
    let pitch = random.next_float() * 0.1 + 0.9;
    let part = match kind(data, state) {
        "fence_gate" => "fence_gate",
        "door" | "weathering_copper_door" => "door",
        _ => "trapdoor",
    };
    let made = match material(data.reg.name(state)) {
        "" if part == "fence_gate" => String::new(),
        "" => "wooden_".to_string(),
        other => format!("{other}_"),
    };
    let action = if open { "open" } else { "close" };
    let name = format!("minecraft:block.{made}{part}.{action}");
    knock(view, pos, name, 1.0, pitch, own);
}

fn priority_tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    delay: i32,
    priority: i8,
) {
    let block = data.reg.block_index_of(state);
    view.schedule_priority_tick(pos.0, pos.1, pos.2, block, delay, priority);
}

fn will_tick(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> bool {
    view.will_tick(pos.0, pos.1, pos.2, data.reg.block_index_of(state))
}

// Факел.

/// Есть ли сигнал в блоке, на котором держится факел.
fn torch_powered(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> bool {
    let toward = if kind(data, state) == "redstone_wall_torch" {
        opposite(facing(data, state))
    } else {
        DOWN
    };
    signal::signal(data, view, offset(pos, toward), toward, Wires::Live) > 0
}

/// `isToggledTooFrequently`.
fn burnt_out(view: &mut impl BlockView, pos: Pos, add: bool) -> bool {
    let Some((now, toggles)) = view.torch_history() else {
        return false;
    };
    if add {
        toggles.push_back((pos, now));
    }
    toggles.iter().filter(|t| t.0 == pos).count() >= MAX_TOGGLES
}

fn torch_tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let signal = torch_powered(data, view, pos, state);
    if let Some((now, toggles)) = view.torch_history() {
        while toggles.front().is_some_and(|t| now - t.1 > TOGGLE_WINDOW) {
            toggles.pop_front();
        }
    }
    if is(data, state, "lit") {
        if signal {
            let off = with(data, state, "lit", false);
            replace(data, view, pos, off, random);
            if burnt_out(view, pos, true) {
                view.level_event(pos, 1502, 0);
                let now = at(view, pos);
                schedule(data, view, now, pos, RESTART_DELAY);
            }
        }
    } else if !signal && !burnt_out(view, pos, false) {
        let on = with(data, state, "lit", true);
        replace(data, view, pos, on, random);
    }
}

// Повторитель и компаратор.

/// `getInputSignal` диода.
fn diode_input(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    let ahead = facing(data, state);
    let from = offset(pos, ahead);
    let input = signal::signal(data, view, from, ahead, Wires::Live);
    let behind = at(view, from);
    if input >= 15 || kind(data, behind) != "redstone_wire" {
        return input;
    }
    let wire = get(data, behind, "power").and_then(|v| v.parse().ok());
    input.max(wire.unwrap_or(0))
}

/// `getAlternateSignal`: сильнейший из боковых входов.
fn diode_sides(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    let diodes_only = kind(data, state) == "repeater";
    let ahead = facing(data, state);
    let sides = if ahead == NORTH || ahead == SOUTH {
        [EAST, WEST]
    } else {
        [NORTH, SOUTH]
    };
    sides
        .into_iter()
        .map(|d| signal::control_input(data, view, offset(pos, d), d, diodes_only))
        .max()
        .unwrap_or(0)
}

pub(super) fn repeater_locked(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
) -> bool {
    diode_sides(data, view, pos, state) > 0
}

fn delay_of(data: &BlockData, state: StateId) -> i32 {
    let delay = get(data, state, "delay").and_then(|v| v.parse::<i32>().ok());
    delay.map_or(2, |d| d * 2)
}

/// `shouldPrioritize`: впереди стоит диод, который смотрит не нам навстречу.
fn prioritized(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> bool {
    let out = opposite(facing(data, state));
    let next = at(view, offset(pos, out));
    matches!(kind(data, next), "repeater" | "comparator") && facing(data, next) != out
}

/// `calculateOutputSignal` компаратора.
fn comparator_value(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    let input = comparator_input(data, view, pos, state);
    if input == 0 {
        return 0;
    }
    let side = diode_sides(data, view, pos, state);
    if side > input {
        0
    } else if get(data, state, "mode") == Some("subtract") {
        input - side
    } else {
        input
    }
}

fn comparator_on(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> bool {
    let input = comparator_input(data, view, pos, state);
    if input == 0 {
        return false;
    }
    let side = diode_sides(data, view, pos, state);
    input > side || input == side && get(data, state, "mode") == Some("compare")
}

/// Вход компаратора: сигнал сзади или заполненность блока, в том числе сквозь сплошной блок.
fn comparator_input(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    let ahead = facing(data, state);
    let near = offset(pos, ahead);
    let target = at(view, near);
    let input = diode_input(data, view, pos, state);
    if let Some(analog) = analog_output(data, view, near, target, ahead) {
        return analog;
    }
    if input < 15 && data.has(target, flag::CONDUCTOR) {
        let far = offset(near, ahead);
        if let Some(analog) = analog_output(data, view, far, at(view, far), ahead) {
            return analog;
        }
    }
    input
}

/// `getAnalogOutputSignal` блоков, чей уровень записан в их состоянии или блок-сущности;
/// `ahead` направление от компаратора к блоку.
/// Кафедра: чем дальше пролистана книга, тем сильнее (`getRedstoneSignal`).
fn lectern_signal(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    if !is(data, state, "has_book") {
        return 0;
    }
    let nbt = view.entity_data(pos.0, pos.1, pos.2);
    let number = |name: &str| nbt.as_ref().and_then(|n| n.get(name).and_then(Tag::as_int));
    // у книги из чужого мира своего счетчика страниц нет
    let listed = || {
        let components = nbt.as_ref()?.get("Book")?.get("components")?;
        let content = components
            .get("minecraft:written_book_content")
            .or_else(|| components.get("minecraft:writable_book_content"))?;
        match content.get("pages") {
            Some(Tag::List(pages)) => Some(pages.len() as i32),
            _ => None,
        }
    };
    let pages = number(crate::game::books::PAGE_COUNT).or_else(listed).unwrap_or(0);
    let turned = if pages > 1 {
        number("Page").unwrap_or(0) as f32 / (pages - 1) as f32
    } else {
        1.0
    };
    (turned * 14.0).floor().clamp(0.0, 14.0) as u8 + 1
}

fn analog_output(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
    ahead: Pos,
) -> Option<u8> {
    let number = |property: &str| {
        get(data, state, property)
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0)
    };
    Some(match kind(data, state) {
        "composter" => number("level"),
        "cake" => (7 - number("bites")) * 2,
        "candle_cake" => 14,
        "cauldron" => 0,
        "copper_bulb_block" | "weathering_copper_bulb" => {
            if is(data, state, "lit") {
                15
            } else {
                0
            }
        }
        "copper_golem_statue" | "weathering_copper_golem_statue" => {
            match get(data, state, "copper_golem_pose") {
                Some("sitting") => 2,
                Some("running") => 3,
                Some("star") => 4,
                _ => 1,
            }
        }
        "layered_cauldron" | "powder_snow_cauldron" => number("level"),
        "lava_cauldron" => 3,
        "end_portal_frame" => {
            if is(data, state, "eye") {
                15
            } else {
                0
            }
        }
        "beehive" => number("honey_level"),
        "respawn_anchor" => number("charges") * 15 / 4,
        "chest" | "trapped_chest" | "copper_chest" | "weathering_copper_chest" => {
            chest_signal(data, view, pos, state)
        }
        "barrel" | "shulker_box" => fullness(data, view, &[pos], 27),
        "furnace" | "blast_furnace" | "smoker" => fullness(data, view, &[pos], 3),
        "hopper" | "brewing_stand" => fullness(data, view, &[pos], 5),
        "dispenser" | "dropper" => fullness(data, view, &[pos], 9),
        // сила это число удач последней команды
        "command" => {
            let nbt = view.entity_data(pos.0, pos.1, pos.2);
            let success = nbt.as_deref().and_then(|n| n.get("SuccessCount"));
            success.and_then(Tag::as_int).map_or(0, |v| v.clamp(0, 15) as u8)
        }
        "crafter" => crafter_signal(view, pos),
        "decorated_pot" => pot_signal(data, view, pos),
        "jukebox" => record_signal(data, view, pos),
        "lectern" => lectern_signal(data, view, pos, state),
        "chiseled_book_shelf" => view
            .entity_data(pos.0, pos.1, pos.2)
            .and_then(|tag| tag.get("last_interacted_slot").and_then(Tag::as_int))
            .map_or(0, |slot| (slot + 1).clamp(0, 15) as u8),
        // полка отдает сигнал только назад: по биту на занятую ячейку
        "shelf" => {
            if facing(data, state) == ahead {
                shelf_signal(view, pos)
            } else {
                0
            }
        }
        // сигнал дают только вагонетки, их пока нет
        "detector_rail" => 0,
        _ => return None,
    })
}

/// Сундук под сплошным блоком не открывается и сигнала не дает; большой считается целиком.
fn chest_signal(data: &BlockData, view: &impl BlockView, pos: Pos, state: StateId) -> u8 {
    let blocked = |cell: Pos| data.has(at(view, offset(cell, UP)), flag::CONDUCTOR);
    let mut halves = vec![pos];
    if get(data, state, "type").is_some_and(|t| t != "single") {
        let dir = chest_partner(data, state);
        let other = offset(pos, dir);
        let theirs = at(view, other);
        if same_block(data, theirs, state)
            && facing(data, theirs) == facing(data, state)
            && chest_partner(data, theirs) == opposite(dir)
            && get(data, theirs, "type") != get(data, state, "type")
        {
            halves.push(other);
        }
    }
    if halves.iter().any(|&p| blocked(p)) {
        return 0;
    }
    let size = halves.len() as u32 * 27;
    fullness(data, view, &halves, size)
}

/// Заполненность вазы: в ней одна стопка в поле `item`.
fn pot_signal(data: &BlockData, view: &impl BlockView, pos: Pos) -> u8 {
    let Some(tag) = view.entity_data(pos.0, pos.1, pos.2) else {
        return 0;
    };
    tag.get("item")
        .map_or(0, |item| stacks_signal(data, std::slice::from_ref(item), 1))
}

fn record_signal(data: &BlockData, view: &impl BlockView, pos: Pos) -> u8 {
    view.entity_data(pos.0, pos.1, pos.2)
        .and_then(|tag| {
            let id = tag.get("RecordItem")?.get("id")?.as_str()?;
            data.record_signals.get()?.get(id).copied()
        })
        .unwrap_or(0)
}

fn shelf_signal(view: &impl BlockView, pos: Pos) -> u8 {
    let Some(tag) = view.entity_data(pos.0, pos.1, pos.2) else {
        return 0;
    };
    let items = tag.get("Items").and_then(Tag::as_list).unwrap_or(&[]);
    items
        .iter()
        .filter_map(|item| item.get("Slot").and_then(Tag::as_int))
        .fold(0, |mask, slot| mask | 1 << (slot & 3))
}

/// Крафтер считает занятые и отключенные ячейки (`getRedstoneSignal`).
fn crafter_signal(view: &impl BlockView, pos: Pos) -> u8 {
    let Some(tag) = view.entity_data(pos.0, pos.1, pos.2) else {
        return 0;
    };
    let items = tag
        .get("Items")
        .and_then(Tag::as_list)
        .map_or(0, <[Tag]>::len);
    let disabled = match tag.get("disabled_slots") {
        Some(Tag::IntArray(slots)) => slots.len(),
        _ => 0,
    };
    (items + disabled).min(9) as u8
}

/// `getRedstoneSignalFromContainer`: средняя заполненность ячеек в долях от 15.
fn fullness(data: &BlockData, view: &impl BlockView, cells: &[Pos], size: u32) -> u8 {
    let mut items = Vec::new();
    for &(x, y, z) in cells {
        let Some(tag) = view.entity_data(x, y, z) else {
            continue;
        };
        items.extend_from_slice(tag.get("Items").and_then(Tag::as_list).unwrap_or(&[]));
    }
    stacks_signal(data, &items, size)
}

/// Сигнал по заполненности `size` ячеек этими стопками (`getRedstoneSignalFromContainer`).
fn stacks_signal(data: &BlockData, items: &[Tag], size: u32) -> u8 {
    let limits = data.stack_limits.get();
    let mut total = 0.0f32;
    for item in items {
        let count = item.get("count").and_then(Tag::as_int).unwrap_or(1);
        let own = item
            .get("components")
            .and_then(|c| c.get("minecraft:max_stack_size"))
            .and_then(Tag::as_int);
        let limit = own.or_else(|| {
            let id = item.get("id")?.as_str()?;
            limits?.get(id).copied()
        });
        total += count as f32 / limit.unwrap_or(64) as f32;
    }
    total /= size as f32;
    (total * 14.0).floor() as u8 + u8::from(total > 0.0)
}

/// Содержимое контейнера изменилось: компараторы рядом перечитывают его.
pub(super) fn contents_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    notify_comparators(data, view, pos, state, random);
}

/// `updateNeighborsInFront` диода: будит клетку перед выходом и ее соседей, кроме себя.
fn notify_front(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    notify_behind(data, view, pos, facing(data, state), state, random);
}

/// `checkTickOnNeighbor`: ставит диоду тик, если вход разошелся с выходом.
fn check_diode(data: &BlockData, view: &mut impl BlockView, pos: Pos, state: StateId) {
    if kind(data, state) == "comparator" {
        if will_tick(data, view, pos, state) {
            return;
        }
        let value = comparator_value(data, view, pos, state);
        let old = view.comparator_output(pos.0, pos.1, pos.2);
        if value != old || is(data, state, "powered") != comparator_on(data, view, pos, state) {
            let priority = if prioritized(data, view, pos, state) {
                HIGH
            } else {
                NORMAL
            };
            priority_tick(data, view, pos, state, 2, priority);
        }
        return;
    }
    if repeater_locked(data, view, pos, state) {
        return;
    }
    let on = is(data, state, "powered");
    let should = diode_input(data, view, pos, state) > 0;
    if on != should && !will_tick(data, view, pos, state) {
        let priority = if prioritized(data, view, pos, state) {
            EXTREMELY_HIGH
        } else if on {
            VERY_HIGH
        } else {
            HIGH
        };
        priority_tick(data, view, pos, state, delay_of(data, state), priority);
    }
}

fn repeater_tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    if repeater_locked(data, view, pos, state) {
        return;
    }
    let on = is(data, state, "powered");
    let should = diode_input(data, view, pos, state) > 0;
    if on && !should {
        replace_quietly(data, view, pos, with(data, state, "powered", false), random);
    } else if !on {
        replace_quietly(data, view, pos, with(data, state, "powered", true), random);
        if !should {
            priority_tick(data, view, pos, state, delay_of(data, state), VERY_HIGH);
        }
    }
}

/// `refreshOutputState` компаратора.
fn refresh_comparator(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let value = comparator_value(data, view, pos, state);
    let old = view.comparator_output(pos.0, pos.1, pos.2);
    view.set_comparator_output(pos.0, pos.1, pos.2, value);
    if old != value || get(data, state, "mode") == Some("compare") {
        let should = comparator_on(data, view, pos, state);
        if is(data, state, "powered") != should {
            replace_quietly(
                data,
                view,
                pos,
                with(data, state, "powered", should),
                random,
            );
        }
        notify_front(data, view, pos, state, random);
    }
}

// Полки: запитанные полки, смотрящие в одну сторону, сцепляются цепочкой не длиннее трех.

const SHELF_CHAIN: i32 = 3;

/// Сцепки полки с соседями слева и справа (`SideChainPart`).
fn links(data: &BlockData, state: StateId) -> (bool, bool) {
    match get(data, state, "side_chain") {
        Some("left") => (false, true),
        Some("right") => (true, false),
        Some("center") => (true, true),
        _ => (false, false),
    }
}

fn linked(data: &BlockData, state: StateId, left: bool, right: bool) -> StateId {
    let part = match (left, right) {
        (false, true) => "left",
        (true, false) => "right",
        (true, true) => "center",
        _ => "unconnected",
    };
    set(data, state, "side_chain", part)
}

fn chains(data: &BlockData, state: StateId) -> bool {
    kind(data, state) == "shelf" && is(data, state, "powered")
}

/// Шаг к левому соседу полки, смотрящей в `ahead`; правый с другой стороны.
fn left_of(ahead: Pos) -> Pos {
    (-ahead.2, 0, ahead.0)
}

/// Полка в `pos`, если она сцепляется с полками, смотрящими в `ahead`.
fn shelf_at(data: &BlockData, view: &impl BlockView, pos: Pos, ahead: Pos) -> Option<StateId> {
    let state = at(view, pos);
    (chains(data, state) && facing(data, state) == ahead).then_some(state)
}

/// `getAllBlocksConnectedTo`: полки цепочки, в которой стоит эта, слева направо.
pub fn shelf_row(data: &BlockData, view: &impl BlockView, pos: Pos) -> Vec<Pos> {
    let state = at(view, pos);
    if !chains(data, state) {
        return Vec::new();
    }
    let ahead = facing(data, state);
    let left = left_of(ahead);
    let mut row = vec![pos];
    for (dir, toward_left) in [(left, true), (opposite(left), false)] {
        let mut cell = pos;
        for _ in 1..SHELF_CHAIN {
            cell = offset(cell, dir);
            let Some(next) = shelf_at(data, view, cell, ahead) else {
                break;
            };
            let (l, r) = links(data, next);
            if if toward_left { r } else { l } {
                if toward_left {
                    row.insert(0, cell);
                } else {
                    row.push(cell);
                }
            }
            if !(l && r) {
                break;
            }
        }
    }
    row
}

fn set_links(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    left: bool,
    right: bool,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    let new = linked(data, state, left, right);
    if new != state {
        replace(data, view, pos, new, random);
    }
}

/// `updateNeighborsAfterPoweringDown`: соседи отцепляются от погасшей или убранной полки.
pub(super) fn unchain(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let ahead = facing(data, state);
    let left = left_of(ahead);
    for (dir, is_left) in [(left, true), (opposite(left), false)] {
        let cell = offset(pos, dir);
        if let Some(next) = shelf_at(data, view, cell, ahead) {
            let (l, r) = links(data, next);
            set_links(data, view, cell, l && is_left, r && !is_left, random);
        }
    }
}

/// `updateSelfAndNeighborsOnPoweringUp`.
fn chain_up(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    state: StateId,
    random: &mut impl Random,
) {
    let connected = |s: StateId| links(data, s) != (false, false);
    if connected(state) || chains(data, old) && connected(old) {
        return;
    }
    let ahead = facing(data, state);
    let left = offset(pos, left_of(ahead));
    let right = offset(pos, opposite(left_of(ahead)));
    let beside = |view: &_, cell| {
        shelf_at(data, view, cell, ahead).map(|s| (s, shelf_row(data, view, cell).len() as i32))
    };
    let (on_left, on_right) = (beside(view, left), beside(view, right));
    let mut length = 1;
    let mut own = (false, false);
    let fits = |other: i32, length: i32| other > 0 && length + other <= SHELF_CHAIN;
    if let Some((next, other)) = on_left.filter(|&(_, n)| fits(n, length)) {
        own.0 = true;
        set_links(data, view, left, links(data, next).0, true, random);
        length += other;
    }
    if let Some((next, _)) = on_right.filter(|&(_, n)| fits(n, length)) {
        own.1 = true;
        set_links(data, view, right, true, links(data, next).1, random);
    }
    set_links(data, view, pos, own.0, own.1, random);
}

// Общие входы.

/// `neighborChanged` механизма; `source` состояние блока, от которого пришла весть.
pub(super) fn neighbor_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    source: StateId,
    random: &mut impl Random,
) {
    match kind(data, state) {
        // питание и условия лежат в данных блока, их разбирает сервер
        "command" => view.command_block(pos, false),
        "crafter" => {
            let signal = powered_by(data, view, pos);
            let triggered = is(data, state, "triggered");
            if signal && !triggered {
                schedule(data, view, state, pos, 4);
                replace_quietly(
                    data,
                    view,
                    pos,
                    with(data, state, "triggered", true),
                    random,
                );
            } else if !signal && triggered {
                let calm = with(
                    data,
                    with(data, state, "triggered", false),
                    "crafting",
                    false,
                );
                replace_quietly(data, view, pos, calm, random);
            }
        }
        "big_dripleaf" => {
            if powered_by(data, view, pos) {
                reset_tilt(data, view, pos, state, random);
            }
        }
        "redstone_wire" => {
            if survives(data, view, state, pos) {
                wire::update_power(data, view, pos, state, random);
            } else {
                view.drop_resources(pos, state);
                replace(data, view, pos, data.air, random);
            }
        }
        "redstone_torch" | "redstone_wall_torch" => {
            if is(data, state, "lit") == torch_powered(data, view, pos, state)
                && !will_tick(data, view, pos, state)
            {
                schedule(data, view, state, pos, 2);
            }
        }
        "repeater" | "comparator" => {
            if survives(data, view, state, pos) {
                check_diode(data, view, pos, state);
            } else {
                view.drop_resources(pos, state);
                replace(data, view, pos, data.air, random);
                notify_around(data, view, pos, state, random);
            }
        }
        "redstone_lamp" => {
            let lit = is(data, state, "lit");
            if lit != powered_by(data, view, pos) {
                if lit {
                    schedule(data, view, state, pos, 4);
                } else {
                    replace_quietly(data, view, pos, with(data, state, "lit", true), random);
                }
            }
        }
        "trapdoor" | "weathering_copper_trapdoor" => {
            let signal = powered_by(data, view, pos);
            if signal != is(data, state, "powered") {
                if is(data, state, "open") != signal {
                    swing(data, view, pos, state, signal, false, random);
                }
                let moved = with(data, state, "open", signal);
                let new = with(data, moved, "powered", signal);
                replace_quietly(data, view, pos, new, random);
                if is(data, state, "waterlogged") {
                    fluid::schedule_water(view, pos);
                }
            }
        }
        "door" | "weathering_copper_door" => {
            let other = if get(data, state, "half") == Some("lower") {
                UP
            } else {
                DOWN
            };
            let signal = powered_by(data, view, pos) || powered_by(data, view, offset(pos, other));
            // вести от такой же двери пропускаются
            if !same_block(data, source, state) && signal != is(data, state, "powered") {
                if is(data, state, "open") != signal {
                    swing(data, view, pos, state, signal, false, random);
                }
                let moved = with(data, state, "open", signal);
                let new = with(data, moved, "powered", signal);
                replace_quietly(data, view, pos, new, random);
            }
        }
        "fence_gate" => {
            let signal = powered_by(data, view, pos);
            if is(data, state, "powered") != signal {
                let moved = with(data, state, "open", signal);
                let new = with(data, moved, "powered", signal);
                replace_quietly(data, view, pos, new, random);
                if is(data, state, "open") != signal {
                    swing(data, view, pos, state, signal, false, random);
                }
            }
        }
        "skull" | "wall_skull" | "player_head" | "player_wall_head" | "wither_skull"
        | "wither_wall_skull" | "piglinwallskull" => {
            let signal = powered_by(data, view, pos);
            if signal != is(data, state, "powered") {
                replace_quietly(
                    data,
                    view,
                    pos,
                    with(data, state, "powered", signal),
                    random,
                );
            }
        }
        "copper_bulb_block" | "weathering_copper_bulb" => flip_bulb(data, view, pos, state, random),
        "note" => {
            let signal = powered_by(data, view, pos);
            if signal != is(data, state, "powered") {
                if signal {
                    play_note(data, view, pos);
                }
                replace(
                    data,
                    view,
                    pos,
                    with(data, state, "powered", signal),
                    random,
                );
            }
        }
        "bell" => {
            let signal = powered_by(data, view, pos);
            if signal != is(data, state, "powered") {
                if signal {
                    ring(view, pos, facing(data, state));
                }
                replace(
                    data,
                    view,
                    pos,
                    with(data, state, "powered", signal),
                    random,
                );
            }
        }
        "shelf" => {
            let signal = powered_by(data, view, pos);
            if signal != is(data, state, "powered") {
                let mut new = with(data, state, "powered", signal);
                if !signal {
                    new = linked(data, new, false, false);
                }
                replace(data, view, pos, new, random);
                let way = if signal { "activate" } else { "deactivate" };
                let name = format!("minecraft:block.shelf.{way}");
                knock(view, pos, name, 1.0, 1.0, false);
            }
        }
        "hopper" => check_hopper(data, view, pos, state, random),
        "dispenser" | "dropper" => {
            let signal = powered_by(data, view, pos) || powered_by(data, view, offset(pos, UP));
            let triggered = is(data, state, "triggered");
            if signal && !triggered {
                schedule(data, view, state, pos, 4);
                replace_quietly(
                    data,
                    view,
                    pos,
                    with(data, state, "triggered", true),
                    random,
                );
            } else if !signal && triggered {
                replace_quietly(
                    data,
                    view,
                    pos,
                    with(data, state, "triggered", false),
                    random,
                );
            }
        }
        _ => {}
    }
}

fn check_hopper(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let enabled = !powered_by(data, view, pos);
    if enabled != is(data, state, "enabled") {
        replace_quietly(
            data,
            view,
            pos,
            with(data, state, "enabled", enabled),
            random,
        );
    }
}

/// Медная лампа переключается по переднему фронту.
fn flip_bulb(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let signal = powered_by(data, view, pos);
    if signal != is(data, state, "powered") {
        let mut new = state;
        if !is(data, state, "powered") {
            let lit = !is(data, state, "lit");
            new = with(data, new, "lit", lit);
            let turn = if lit { "on" } else { "off" };
            let name = format!("minecraft:block.copper_bulb.turn_{turn}");
            knock(view, pos, name, 1.0, 1.0, false);
        }
        replace(data, view, pos, with(data, new, "powered", signal), random);
    }
}

/// `NoteBlock.playNote`: звук идет событием блока, если над блоком пусто.
pub fn play_note(data: &BlockData, view: &mut impl BlockView, pos: Pos) {
    let state = at(view, pos);
    let above = get(data, state, "instrument").is_some_and(|i| {
        matches!(
            i,
            "zombie"
                | "skeleton"
                | "creeper"
                | "dragon"
                | "wither_skeleton"
                | "piglin"
                | "custom_head"
        )
    });
    if above || data.is_air_state(at(view, offset(pos, UP))) {
        view.block_event(pos, 0, 0);
    }
}

/// Нота доигрывается по событию блока (`NoteBlock.triggerEvent`). Ложь, если звука нет: у
/// блока под чужой головой он записан в самой голове, а ее данные не хранятся.
pub(super) fn sound_note(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    let instrument = get(data, state, "instrument").unwrap_or("harp");
    let (name, tuned) = match instrument {
        "custom_head" => return false,
        "zombie" | "skeleton" | "creeper" | "wither_skeleton" | "piglin" => {
            (format!("imitate.{instrument}"), false)
        }
        "dragon" => ("imitate.ender_dragon".to_string(), false),
        other => (other.to_string(), true),
    };
    let note = get(data, state, "note").and_then(|v| v.parse::<i32>().ok());
    let pitch = if tuned {
        2.0f64.powf(f64::from(note.unwrap_or(0) - 12) / 12.0) as f32
    } else {
        1.0
    };
    // зерно звука тоже берется из потока мира
    random.next_long();
    view.sound(Sound {
        pos,
        source: RECORDS,
        name: format!("minecraft:block.note_block.{name}"),
        volume: 3.0,
        pitch,
        own: false,
    });
    true
}

/// Тик механизма. Ложь, если у блока своего редстоунового тика нет.
pub(super) fn tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) -> bool {
    match kind(data, state) {
        "redstone_torch" | "redstone_wall_torch" => torch_tick(data, view, pos, state, random),
        "repeater" => repeater_tick(data, view, pos, state, random),
        "comparator" => refresh_comparator(data, view, pos, state, random),
        // выдает сервер: вещи лежат в данных блока
        "dispenser" | "dropper" => view.dispense(pos),
        "command" => view.command_block(pos, true),
        // вещей в крафтере пока не бывает, выдавать нечего
        "crafter" => {}
        "big_dripleaf" => {
            if powered_by(data, view, pos) {
                reset_tilt(data, view, pos, state, random);
            } else {
                match get(data, state, "tilt") {
                    Some("unstable") => tip(data, view, pos, state, "partial", 10, random),
                    Some("partial") => tip(data, view, pos, state, "full", 100, random),
                    Some("full") => reset_tilt(data, view, pos, state, random),
                    _ => {}
                }
            }
        }
        "redstone_lamp" => {
            if is(data, state, "lit") && !powered_by(data, view, pos) {
                replace_quietly(data, view, pos, with(data, state, "lit", false), random);
            }
        }
        "button" => {
            if is(data, state, "powered") {
                let off = with(data, state, "powered", false);
                replace(data, view, pos, off, random);
                notify_attached(data, view, pos, off, random);
                let made = match material(data.reg.name(state)) {
                    "" => "wooden",
                    other => other,
                };
                let name = format!("minecraft:block.{made}_button.click_off");
                knock(view, pos, name, 1.0, 1.0, false);
            }
        }
        _ => return false,
    }
    true
}

/// Следующий наклон большого листа; звук берет из случайных чисел мира высоту тона.
fn tip(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    tilt: &str,
    delay: i32,
    random: &mut impl Random,
) {
    let next = set(data, state, "tilt", tilt);
    replace_quietly(data, view, pos, next, random);
    tilt_sound(view, pos, "down", random);
    schedule(data, view, next, pos, delay);
}

/// `BigDripleafBlock.resetTilt`.
fn reset_tilt(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let level = set(data, state, "tilt", "none");
    replace_quietly(data, view, pos, level, random);
    if level != state {
        tilt_sound(view, pos, "up", random);
    }
}

fn tilt_sound(view: &mut impl BlockView, pos: Pos, way: &str, random: &mut impl Random) {
    let pitch = random.next_float() * (1.2f32 - 0.8) + 0.8;
    let name = format!("minecraft:block.big_dripleaf.tilt_{way}");
    knock(view, pos, name, 1.0, pitch, false);
}

/// `PoweredRailBlock.updateState`: питание от соседей или по рельсам не дальше восьми.
pub(super) fn power_rail(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let should = powered_by(data, view, pos)
        || rail_signal(data, view, pos, state, true, 0)
        || rail_signal(data, view, pos, state, false, 0);
    if should == is(data, state, "powered") {
        return;
    }
    let new = with(data, state, "powered", should);
    replace(data, view, pos, new, random);
    notify(data, view, offset(pos, DOWN), new, random);
    if get(data, state, "shape").is_some_and(|s| s.starts_with("ascending")) {
        notify(data, view, offset(pos, UP), new, random);
    }
}

/// `findPoweredRailSignal`: запитанный рельс дальше по пути в сторону `forward`.
fn rail_signal(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
    forward: bool,
    depth: u8,
) -> bool {
    if depth >= 8 {
        return false;
    }
    let shape = get(data, state, "shape").unwrap_or("north_south");
    // шаг по форме рельса; в гору рельс снизу не ищется
    let (step, climbs, straight) = match shape {
        "east_west" => (if forward { WEST } else { EAST }, false, "east_west"),
        "ascending_east" => (if forward { WEST } else { EAST }, !forward, "east_west"),
        "ascending_west" => (if forward { WEST } else { EAST }, forward, "east_west"),
        "ascending_north" => (if forward { SOUTH } else { NORTH }, !forward, "north_south"),
        "ascending_south" => (if forward { SOUTH } else { NORTH }, forward, "north_south"),
        _ => (if forward { SOUTH } else { NORTH }, false, "north_south"),
    };
    let mut next = offset(pos, step);
    if climbs {
        next = offset(next, UP);
    }
    let powered = |cell| rail_powered(data, view, cell, state, forward, depth, straight);
    powered(next) || !climbs && powered(offset(next, DOWN))
}

fn rail_powered(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    origin: StateId,
    forward: bool,
    depth: u8,
    straight: &str,
) -> bool {
    let state = at(view, pos);
    // питаемые и активирующие рельсы друг другу сигнал не передают
    if !same_block(data, state, origin) {
        return false;
    }
    let shape = get(data, state, "shape").unwrap_or("north_south");
    let across = if straight == "east_west" {
        matches!(shape, "north_south" | "ascending_north" | "ascending_south")
    } else {
        matches!(shape, "east_west" | "ascending_east" | "ascending_west")
    };
    !across
        && is(data, state, "powered")
        && (powered_by(data, view, pos) || rail_signal(data, view, pos, state, forward, depth + 1))
}

/// `onPlace` механизма: вызывается и при смене одного состояния.
pub(super) fn on_place(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    old: StateId,
    state: StateId,
    random: &mut impl Random,
) {
    let new_block = !same_block(data, old, state);
    match kind(data, state) {
        "redstone_torch" | "redstone_wall_torch" => {
            notify_around(data, view, pos, state, random);
        }
        "repeater" | "comparator" => notify_front(data, view, pos, state, random),
        "redstone_wire" if new_block => {
            wire::update_power(data, view, pos, state, random);
            notify(data, view, offset(pos, UP), state, random);
            notify(data, view, offset(pos, DOWN), state, random);
            wire::notify_neighbors(data, view, pos, state, random);
        }
        "copper_bulb_block" | "weathering_copper_bulb" if new_block => {
            flip_bulb(data, view, pos, state, random);
        }
        "hopper" if new_block => check_hopper(data, view, pos, state, random),
        "shelf" => {
            if is(data, state, "powered") {
                chain_up(data, view, pos, old, state, random);
            } else {
                unchain(data, view, pos, state, random);
            }
        }
        _ => {}
    }
}

/// `setPlacedBy` диода: вход уже есть, значит тик на следующем шаге.
pub(super) fn placed_by(data: &BlockData, view: &mut impl BlockView, pos: Pos) {
    let state = at(view, pos);
    if kind(data, state) == "piston_base" {
        piston::check(data, view, pos, state);
    }
    let on = match kind(data, state) {
        "repeater" => diode_input(data, view, pos, state) > 0,
        "comparator" => comparator_on(data, view, pos, state),
        "crafter" if is(data, state, "triggered") => {
            schedule(data, view, state, pos, 4);
            false
        }
        _ => false,
    };
    if on {
        schedule(data, view, state, pos, 1);
    }
}

/// Щелчок по механизму. Ложь, если блок на него не отвечает.
/// `ButtonBlock.press`; `own` значит, что нажал игрок: у него клиент щелчок играет сам.
pub(super) fn press_button(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    own: bool,
    random: &mut impl Random,
) {
    if is(data, state, "powered") {
        return;
    }
    let on = with(data, state, "powered", true);
    set_flags(data, view, pos, on, NEIGHBORS | CLIENTS, random);
    notify_attached(data, view, pos, on, random);
    let time = if data.reg.name(on).contains("stone") {
        20
    } else {
        30
    };
    schedule(data, view, on, pos, time);
    let made = match material(data.reg.name(on)) {
        "" => "wooden",
        other => other,
    };
    let name = format!("minecraft:block.{made}_button.click_on");
    knock(view, pos, name, 1.0, 1.0, own);
}

pub(super) fn click(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    match kind(data, state) {
        "repeater" => {
            let delay = get(data, state, "delay").and_then(|v| v.parse::<u8>().ok());
            let next = delay.unwrap_or(1) % 4 + 1;
            let new = set(data, state, "delay", &next.to_string());
            replace(data, view, pos, new, random);
        }
        "comparator" => {
            let mode = if get(data, state, "mode") == Some("compare") {
                "subtract"
            } else {
                "compare"
            };
            let new = set(data, state, "mode", mode);
            let pitch = if mode == "subtract" { 0.55 } else { 0.5 };
            let name = "minecraft:block.comparator.click".to_string();
            knock(view, pos, name, 0.3, pitch, true);
            replace_quietly(data, view, pos, new, random);
            if kind(data, at(view, pos)) == "comparator" {
                refresh_comparator(data, view, pos, new, random);
            }
        }
        "redstone_wire" => return wire::toggle(data, view, pos, random),
        "note" => {
            let note = get(data, state, "note").and_then(|v| v.parse::<u8>().ok());
            let next = (note.unwrap_or(0) + 1) % 25;
            let new = set(data, state, "note", &next.to_string());
            replace(data, view, pos, new, random);
            play_note(data, view, pos);
        }
        "button" => press_button(data, view, pos, state, true, random),
        _ => return false,
    }
    true
}
