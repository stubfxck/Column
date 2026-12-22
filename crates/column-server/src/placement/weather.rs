//! Осадки (`ServerLevel.tickPrecipitation`): вода замерзает, ложится снег, наполняются котлы.

use column_worldgen::blocks::StateId;
use column_worldgen::features::climate::{self, Precipitation};
use column_worldgen::features::level::{BlockData, BlockView, Heightmap};
use column_worldgen::random::Random;

use super::update::replace;
use super::{Pos, at, get, same_block, set};
use crate::world::VERTICAL;

/// Правило `max_snow_accumulation_height`: сколько слоев снега наметает.
const SNOW_HEIGHT: i32 = 1;

/// Один выбор колонки случайными тиками: верхний блок под открытым небом и клетка над ним.
pub fn precipitation(
    data: &BlockData,
    view: &mut impl BlockView,
    (x, z): (i32, i32),
    random: &mut impl Random,
) {
    let y = view.height(Heightmap::MotionBlocking, x, z);
    let (top, below) = ((x, y, z), (x, y - 1, z));
    // биом берется по клетке над поверхностью и для замерзания, и для снега
    let biome = view.block_biome(x, y, z).to_owned();
    let sea = view.sea_level();

    if !data.climates.warm_enough_to_rain(&biome, below, sea)
        && lit_dark(view, below)
        && climate::freezable(view, below, true)
    {
        put(data, view, below, "minecraft:ice", random);
    }

    if !view.raining() {
        return;
    }
    if SNOW_HEIGHT > 0
        && data.climates.precipitation(&biome, top, sea) == Precipitation::Snow
        && lit_dark(view, top)
        && climate::snowable(view, top)
    {
        snow(data, view, top, random);
    }
    let falling = data.climates.precipitation(&biome, below, sea);
    if falling != Precipitation::None {
        fill(data, view, below, falling, random);
    }
}

/// Клетка в пределах мира и без яркого света блоков: здесь вода и снег не тают.
fn lit_dark(view: &impl BlockView, (x, y, z): Pos) -> bool {
    (VERTICAL.min_y..VERTICAL.min_y + VERTICAL.height).contains(&y) && view.light(x, y, z).1 < 10
}

fn put(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    name: &str,
    random: &mut impl Random,
) {
    if let Some(state) = data.reg.default_state(name) {
        replace(data, view, pos, state, random);
    }
}

fn snow(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let Some(fresh) = data.reg.default_state("minecraft:snow") else {
        return;
    };
    let state = at(view, pos);
    if !same_block(data, state, fresh) {
        replace(data, view, pos, fresh, random);
        return;
    }
    let layers = level_of(data, state, "layers");
    if layers < SNOW_HEIGHT.min(8) {
        let grown = set(data, state, "layers", &(layers + 1).to_string());
        replace(data, view, pos, grown, random);
    }
}

fn level_of(data: &BlockData, state: StateId, property: &str) -> i32 {
    get(data, state, property)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// `handlePrecipitation`: его переопределяют только котлы.
fn fill(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    falling: Precipitation,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    let holds = match data.reg.name(state) {
        "minecraft:cauldron" => None,
        "minecraft:water_cauldron" => Some(Precipitation::Rain),
        "minecraft:powder_snow_cauldron" => Some(Precipitation::Snow),
        _ => return,
    };
    let chance = if falling == Precipitation::Rain {
        0.05
    } else {
        0.1
    };
    if random.next_float() >= chance {
        return;
    }
    match holds {
        None if falling == Precipitation::Rain => {
            put(data, view, pos, "minecraft:water_cauldron", random);
        }
        None => put(data, view, pos, "minecraft:powder_snow_cauldron", random),
        Some(kind) if kind == falling => {
            let level = level_of(data, state, "level");
            if level != 3 {
                let fuller = set(data, state, "level", &(level + 1).to_string());
                replace(data, view, pos, fuller, random);
            }
        }
        Some(_) => {}
    }
}
