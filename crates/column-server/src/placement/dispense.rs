//! Что раздатчик делает с блоком перед собой (`DispenseItemBehavior`).

use column_worldgen::features::level::{BlockData, BlockView, Sound, flag};
use column_worldgen::features::survival;
use column_worldgen::random::Random;

use super::bucket::{Bucket, pick_up, pour};
use super::explosion::primed;
use super::tool::{Tool, use_tool};
use super::update::{replace, survives};
use super::{DOWN, Pos, at, fire, get, kind, offset, portal, redstone, set, tagged};

/// Огниво раздатчика. Ложь только у динамита, когда взрывы выключены.
pub fn light_ahead(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    facing: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    if data.is_air_state(state) {
        let flame = fire::state_for(data, view, pos);
        if survives(data, view, flame, pos) || portal::fits(data, view, pos, facing) {
            replace(data, view, pos, flame, random);
            return true;
        }
    }
    if fire::can_light(data, state) {
        replace(data, view, pos, set(data, state, "lit", "true"), random);
    } else if kind(data, state) == "tnt" {
        if !view.rules().tnt_explodes {
            return false;
        }
        view.prime_tnt(primed(pos, random));
        replace(data, view, pos, data.air, random);
    }
    true
}

/// Ведро выливается в клетку; `false`, если жидкости там не место.
pub fn pour_ahead(
    data: &BlockData,
    view: &mut impl BlockView,
    bucket: Bucket,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    pour(data, view, bucket, pos, false, random).unwrap_or(false)
}

/// Ведро рыхлого снега ставит его в пустую клетку (`SolidBucketItem`).
pub fn heap_snow(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let snow = data.reg.default_state("minecraft:powder_snow");
    let Some(snow) = snow.filter(|_| data.is_air_state(at(view, pos))) else {
        return false;
    };
    replace(data, view, pos, snow, random);
    noise(view, pos, "item.bucket.empty_powder_snow");
    true
}

/// Пустое ведро набирает из клетки; возвращает, каким ведром оно стало.
pub fn scoop_ahead(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<&'static str> {
    pick_up(data, view, pos, random)
}

/// Бутылка воды превращает землю в грязь.
pub fn muddy(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    if !tagged(data, "minecraft:convertable_to_mud", at(view, pos)) {
        return false;
    }
    let Some(mud) = data.reg.default_state("minecraft:mud") else {
        return false;
    };
    noise(view, pos, "item.bottle.empty");
    replace(data, view, pos, mud, random);
    true
}

/// Светопыль заряжает якорь возрождения: `None`, если это не он, ложь, если он полон.
pub fn charge_anchor(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<bool> {
    let state = at(view, pos);
    if kind(data, state) != "respawn_anchor" {
        return None;
    }
    let charges = get(data, state, "charges")?.parse::<i32>().ok()?;
    if charges >= 4 {
        return Some(false);
    }
    let charged = set(data, state, "charges", &(charges + 1).to_string());
    replace(data, view, pos, charged, random);
    noise(view, pos, "block.respawn_anchor.charge");
    Some(true)
}

/// Шалкеровый ящик встает блоком: набок, если под ним пусто, иначе крышкой вверх.
pub fn set_box(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    name: &str,
    facing: &str,
    random: &mut impl Random,
) -> bool {
    if !data.has(at(view, pos), flag::REPLACEABLE) {
        return false;
    }
    let Some(state) = data.reg.default_state(name) else {
        return false;
    };
    let hanging = data.is_air_state(at(view, offset(pos, DOWN)));
    let side = if hanging { facing } else { "up" };
    replace(data, view, pos, set(data, state, "facing", side), random);
    true
}

/// Соты покрывают медь воском.
pub fn wax_ahead(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    let Some(done) = use_tool(data, Tool::Honeycomb, state, false, false) else {
        return false;
    };
    replace(data, view, pos, done.state, random);
    if let Some((event, _)) = done.event {
        view.level_event(pos, event, 0);
    }
    true
}

/// Полный улей опустошается; `false`, если это не он или меда мало.
pub fn drain_hive(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    let full =
        tagged(data, "minecraft:beehives", state) && get(data, state, "honey_level") == Some("5");
    if full {
        replace(
            data,
            view,
            pos,
            set(data, state, "honey_level", "0"),
            random,
        );
    }
    full
}

fn noise(view: &mut impl BlockView, pos: Pos, name: &str) {
    let name = format!("minecraft:{name}");
    view.sound(Sound {
        pos,
        source: redstone::BLOCKS,
        name,
        volume: 1.0,
        pitch: 1.0,
        own: false,
    });
}

/// Направление блока по трехмерному номеру: вниз, вверх, север, юг, запад, восток.
pub fn facing_step(name: &str) -> Option<(usize, Pos)> {
    let names = ["down", "up", "north", "south", "west", "east"];
    let index = names.iter().position(|&n| n == name)?;
    Some((index, survival::DIRECTIONS[index]))
}
