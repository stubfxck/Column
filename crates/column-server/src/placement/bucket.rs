//! Щелчок ведром (`BucketItem.use` и `BucketPickup.pickupBlock`).

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::fluid::{self, Fluid};
use column_worldgen::random::Random;

use super::fluid::schedule_water;
use super::ray::{clip, view_vector};
use super::update::{crumble, replace, survives};
use super::{Pos, at, destroy, get, kind, offset, set};

/// Дальность щелчка по блоку в творческом режиме.
const REACH: f64 = 5.0;

/// Что в ведре у игрока.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Empty,
    Water,
    Lava,
}

impl Bucket {
    /// Предметы, которыми это щелкают.
    pub const ITEMS: [(&str, Bucket); 3] = [
        ("minecraft:bucket", Bucket::Empty),
        ("minecraft:water_bucket", Bucket::Water),
        ("minecraft:lava_bucket", Bucket::Lava),
    ];
}

/// Чем кончился щелчок.
pub enum Poured {
    /// Ведро вылито.
    Emptied,
    /// Пустое ведро набрано: каким предметом оно стало.
    Filled(&'static str),
}

/// Откуда и куда смотрит игрок.
pub struct Eyes {
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub sneaking: bool,
}

/// Щелчок ведром в воздух или по блоку: что под взглядом, решает луч. `None`, если ничего не
/// вышло.
pub fn use_bucket(
    data: &BlockData,
    view: &mut impl BlockView,
    bucket: Bucket,
    eyes: &Eyes,
    random: &mut impl Random,
) -> Option<Poured> {
    let look = view_vector(eyes.yaw, eyes.pitch);
    let from = eyes.position;
    let to = std::array::from_fn(|i| from[i] + look[i] * REACH);
    let hit = clip(data, view, from, to, bucket == Bucket::Empty)?;
    if bucket == Bucket::Empty {
        return pick_up(data, view, hit.pos, random).map(Poured::Filled);
    }
    // вода льется внутрь блока, что ее держит, остальное рядом с гранью
    let state = at(view, hit.pos);
    let inside = bucket == Bucket::Water && fluid::is_container(data, state);
    let place = if inside {
        hit.pos
    } else {
        offset(hit.pos, hit.face)
    };
    let side = offset(hit.pos, hit.face);
    let done = pour(data, view, bucket, place, eyes.sneaking, random).unwrap_or_else(|| {
        // в этой клетке жидкости не место: тогда рядом с гранью
        pour(data, view, bucket, side, false, random).unwrap_or(false)
    });
    done.then_some(Poured::Emptied)
}

/// `canPlaceLiquid` игрока в творческом режиме: воду-источник берет любой блок с `waterlogged`,
/// кроме двойной плиты.
fn accepts(data: &BlockData, state: StateId, bucket: Bucket) -> bool {
    bucket == Bucket::Water
        && fluid::is_container(data, state)
        && get(data, state, "waterlogged").is_some()
        && get(data, state, "type") != Some("double")
}

/// `BlockState.canBeReplaced(Fluid)`.
fn replaceable(data: &BlockData, state: StateId) -> bool {
    !matches!(kind(data, state), "end_portal" | "end_gateway")
        && (data.has(state, flag::REPLACEABLE) || !data.has(state, flag::SOLID))
}

/// `BucketItem.emptyContents` в клетке `pos`; `None`, если жидкости здесь не место.
fn pour(
    data: &BlockData,
    view: &mut impl BlockView,
    bucket: Bucket,
    pos: Pos,
    sneaking: bool,
    random: &mut impl Random,
) -> Option<bool> {
    let state = at(view, pos);
    let may_replace = replaceable(data, state);
    let fits = may_replace || accepts(data, state, bucket);
    if !(data.is_air_state(state) || fits && !sneaking) {
        return None;
    }
    // в Нижнем мире вода сразу испаряется, ведро при этом пустеет
    if bucket == Bucket::Water && view.dimension().water_evaporates {
        return Some(true);
    }
    if bucket == Bucket::Water && fluid::is_container(data, state) {
        if accepts(data, state, bucket) && get(data, state, "waterlogged") == Some("false") {
            let mut wet = set(data, state, "waterlogged", "true");
            if get(data, wet, "lit") == Some("true") {
                wet = set(data, wet, "lit", "false");
            }
            replace(data, view, pos, wet, random);
            schedule_water(view, pos);
        }
        return Some(true);
    }
    let was = Fluid::of(data, state);
    let liquid = matches!(kind(data, state), "liquid" | "bubble_column");
    if may_replace && !liquid && !data.is_air_state(state) {
        crumble(data, view, pos, state);
        destroy(data, view, pos, random);
    }
    let lava = bucket == Bucket::Lava;
    let block = Fluid::source(lava).block(data);
    let changed = at(view, pos) != block;
    if changed {
        replace(data, view, pos, block, random);
    }
    Some(changed || was.is_some_and(|f| f.source))
}

/// `pickupBlock`: забирает жидкость из блока и называет получившееся ведро.
fn pick_up(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<&'static str> {
    let state = at(view, pos);
    match kind(data, state) {
        "liquid" => {
            let fluid = Fluid::of(data, state).filter(|f| f.source)?;
            replace(data, view, pos, data.air, random);
            Some(if fluid.lava {
                "minecraft:lava_bucket"
            } else {
                "minecraft:water_bucket"
            })
        }
        "bubble_column" => {
            replace(data, view, pos, data.air, random);
            Some("minecraft:water_bucket")
        }
        "powder_snow" => {
            replace(data, view, pos, data.air, random);
            view.level_event(pos, 2001, i32::from(state));
            Some("minecraft:powder_snow_bucket")
        }
        _ if get(data, state, "waterlogged") == Some("true") => {
            let dry = set(data, state, "waterlogged", "false");
            replace(data, view, pos, dry, random);
            // опору ваниль проверяет по прежнему состоянию, даже если блок уже сменился
            if !survives(data, view, state, pos) {
                destroy(data, view, pos, random);
            }
            Some("minecraft:water_bucket")
        }
        _ => None,
    }
}
