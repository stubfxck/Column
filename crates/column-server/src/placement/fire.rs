//! Огонь (`FireBlock`, `BaseFireBlock`), поджоги лавой и огниво. Порталы не зажигаются,
//! подожженный динамит просто сгорает: для него нужны сущности.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::random::Random;

use super::explosion;
use super::portal;
use super::redstone;
use super::update::{replace, replace_quietly, schedule, survives};
use super::{DOWN, Pos, UP, at, emptied, get, kind, offset, set, tagged};

/// Сложность мира (`Difficulty.NORMAL`), ее же сервер сообщает клиенту.
const DIFFICULTY: i32 = 2;
/// Стороны, у которых есть свойство огня, в порядке `Direction.values()`.
const SIDES: [(Pos, &str); 5] = [
    (UP, "up"),
    ((0, 0, -1), "north"),
    ((0, 0, 1), "south"),
    ((-1, 0, 0), "west"),
    ((1, 0, 0), "east"),
];

pub fn is_fire(data: &BlockData, state: StateId) -> bool {
    matches!(kind(data, state), "fire" | "soul_fire")
}

fn can_burn(data: &BlockData, state: StateId) -> bool {
    data.fire_odds(state).0 > 0
}

fn age(data: &BlockData, state: StateId) -> i32 {
    get(data, state, "age")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// `BaseFireBlock.getState`: каким будет огонь, появившийся в клетке.
pub(super) fn state_for(data: &BlockData, view: &impl BlockView, pos: Pos) -> StateId {
    let below = at(view, offset(pos, DOWN));
    let block = |name: &str| data.reg.default_state(name).unwrap_or(data.air);
    if tagged(data, "minecraft:soul_fire_base_blocks", below) {
        return block("minecraft:soul_fire");
    }
    let mut state = block("minecraft:fire");
    // без опоры снизу пламя прижимается к горючим соседям
    if !can_burn(data, below) && !data.has(below, flag::STURDY_UP) {
        for (side, name) in SIDES {
            let burns = can_burn(data, at(view, offset(pos, side)));
            state = set(data, state, name, if burns { "true" } else { "false" });
        }
    }
    state
}

/// `getStateWithAge`.
pub(super) fn with_age(data: &BlockData, view: &impl BlockView, pos: Pos, age: i32) -> StateId {
    let state = state_for(data, view, pos);
    if data.reg.name(state) == "minecraft:fire" {
        set(data, state, "age", &age.to_string())
    } else {
        state
    }
}

/// `Level.removeBlock`.
fn remove(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let left = emptied(data, at(view, pos));
    replace(data, view, pos, left, random);
}

fn delay(random: &mut impl Random) -> i32 {
    30 + random.next_int_bounded(10)
}

/// `onPlace`: огонь без опоры сразу гаснет, обычный еще и ставит себе тик.
pub(super) fn placed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    new_block: bool,
    state: StateId,
    random: &mut impl Random,
) {
    if new_block && !portal::light(data, view, pos) && !survives(data, view, state, pos) {
        remove(data, view, pos, random);
    }
    if kind(data, state) == "fire" {
        let delay = delay(random);
        schedule(data, view, state, pos, delay);
    }
}

/// `FireBlock.tick`: огонь стареет, сжигает соседей и расходится.
pub(super) fn tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let wait = delay(random);
    schedule(data, view, state, pos, wait);
    if !view.fire_spreads(pos) {
        return;
    }
    if !survives(data, view, state, pos) {
        remove(data, view, pos, random);
    }
    let below = offset(pos, DOWN);
    let eternal = tagged(data, view.dimension().infiniburn, at(view, below));
    let age = age(data, state);
    if !eternal
        && view.raining()
        && near_rain(view, pos)
        && random.next_float() < 0.2 + age as f32 * 0.03
    {
        remove(data, view, pos, random);
        return;
    }
    let older = (age + random.next_int_bounded(3) / 2).min(15);
    if age != older {
        let aged = set(data, state, "age", &older.to_string());
        replace_quietly(data, view, pos, aged, random);
    }
    if !eternal {
        let fed = DIRECTIONS
            .iter()
            .any(|&d| can_burn(data, at(view, offset(pos, d))));
        if !fed {
            if !data.has(at(view, below), flag::STURDY_UP) || age > 3 {
                remove(data, view, pos, random);
            }
            return;
        }
        if age == 15 && random.next_int_bounded(4) == 0 && !can_burn(data, at(view, below)) {
            remove(data, view, pos, random);
            return;
        }
    }

    let faster = data.fire_burns_faster(view.biome(pos.0, pos.1, pos.2));
    let extra = if faster { -50 } else { 0 };
    for (side, chance) in [
        ((1, 0, 0), 300),
        ((-1, 0, 0), 300),
        (DOWN, 250),
        (UP, 250),
        ((0, 0, -1), 300),
        ((0, 0, 1), 300),
    ] {
        burn_out(data, view, offset(pos, side), chance + extra, age, random);
    }
    for x in -1..=1 {
        for z in -1..=1 {
            for y in -1..=4 {
                if (x, y, z) == (0, 0, 0) {
                    continue;
                }
                let rate = 100 + (y - 1).max(0) * 100;
                let target = offset(pos, (x, y, z));
                let odds = ignite_odds(data, view, target);
                if odds <= 0 {
                    continue;
                }
                let mut odds = (odds + 40 + DIFFICULTY * 7) / (age + 30);
                if faster {
                    odds /= 2;
                }
                if odds > 0
                    && random.next_int_bounded(rate) <= odds
                    && !(view.raining() && near_rain(view, target))
                {
                    let age = (age + random.next_int_bounded(5) / 4).min(15);
                    let fire = with_age(data, view, target, age);
                    replace(data, view, target, fire, random);
                }
            }
        }
    }
}

/// `isNearRain`: дождь идет в клетке или у одного из четырех соседей по горизонтали.
fn near_rain(view: &impl BlockView, pos: Pos) -> bool {
    [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)]
        .iter()
        .any(|&(x, z)| view.rain_at(pos.0 + x, pos.1, pos.2 + z))
}

/// Насколько охотно вспыхнет пустая клетка: по самому горючему из соседей.
fn ignite_odds(data: &BlockData, view: &impl BlockView, pos: Pos) -> i32 {
    if !data.is_air_state(at(view, pos)) {
        return 0;
    }
    DIRECTIONS
        .iter()
        .map(|&d| data.fire_odds(at(view, offset(pos, d))).0)
        .max()
        .unwrap_or(0)
}

/// `checkBurnOut`: горючий сосед сгорает дотла или загорается.
fn burn_out(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    chance: i32,
    age: i32,
    random: &mut impl Random,
) {
    let odds = data.fire_odds(at(view, pos)).1;
    if random.next_int_bounded(chance) >= odds {
        return;
    }
    let tnt = kind(data, at(view, pos)) == "tnt";
    if random.next_int_bounded(age + 10) < 5 && !view.rain_at(pos.0, pos.1, pos.2) {
        let age = (age + random.next_int_bounded(5) / 4).min(15);
        let fire = with_age(data, view, pos, age);
        replace(data, view, pos, fire, random);
    } else {
        remove(data, view, pos, random);
    }
    // сгоревший динамит взводится
    if tnt {
        view.prime_tnt(explosion::primed(pos, random));
    }
}

/// `LavaFluid.randomTick`: лава поджигает горючее над собой и рядом.
pub(super) fn lava_tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    if !view.fire_spreads(pos) {
        return;
    }
    let vert = view.dimension().vert;
    let inside = |y: i32| (vert.min_y..vert.min_y + vert.height).contains(&y);
    let ignitable =
        |view: &_, pos: Pos| inside(pos.1) && data.has(at(view, pos), flag::IGNITED_BY_LAVA);
    let passes = random.next_int_bounded(3);
    let mut side = |from: i32| from + random.next_int_bounded(3) - 1;
    let target = if passes > 0 {
        let mut test = pos;
        let mut found = None;
        for _ in 0..passes {
            test = (side(test.0), test.1 + 1, side(test.2));
            if !inside(test.1) {
                return;
            }
            let state = at(view, test);
            if data.is_air_state(state) {
                if DIRECTIONS.iter().any(|&d| ignitable(view, offset(test, d))) {
                    found = Some(test);
                    break;
                }
            } else if data.has(state, flag::BLOCKS_MOTION) {
                return;
            }
        }
        found
    } else {
        // три попытки по бокам идут все, каждая со своими числами
        for _ in 0..3 {
            let test = (
                pos.0 + random.next_int_bounded(3) - 1,
                pos.1,
                pos.2 + random.next_int_bounded(3) - 1,
            );
            let above = offset(test, UP);
            if data.is_air_state(at(view, above)) && ignitable(view, test) {
                // состояние ваниль берет по горючей клетке, хотя огонь встает над ней
                let fire = state_for(data, view, test);
                replace(data, view, above, fire, random);
            }
        }
        return;
    };
    if let Some(target) = target {
        let fire = state_for(data, view, target);
        replace(data, view, target, fire, random);
    }
}

/// Свеча, торт со свечой или костер, которые еще не горят и не залиты.
pub(super) fn can_light(data: &BlockData, state: StateId) -> bool {
    let lamp = [
        "minecraft:campfires",
        "minecraft:candles",
        "minecraft:candle_cakes",
    ]
    .iter()
    .any(|tag| tagged(data, tag, state));
    lamp && get(data, state, "lit") == Some("false")
        && get(data, state, "waterlogged") != Some("true")
}

/// Огонь на месте воздуха в клетке `pos` (`BaseFireBlock.getState`).
pub fn kindle(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    if data.is_air_state(at(view, pos)) {
        let state = state_for(data, view, pos);
        replace(data, view, pos, state, random);
    }
}

/// Огниво и огненный шар по блоку `pos` с грани `face`; `facing`: куда смотрит игрок по
/// горизонтали, `striker`: в руке огниво. Ложь, если поджечь нечего.
pub fn ignite(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    face: Pos,
    facing: Pos,
    striker: bool,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    if can_light(data, state) {
        strike(view, pos, striker, random);
        replace(data, view, pos, set(data, state, "lit", "true"), random);
        return true;
    }
    let target = offset(pos, face);
    if !data.is_air_state(at(view, target)) {
        return false;
    }
    let fire = state_for(data, view, target);
    if !survives(data, view, fire, target) && !portal::fits(data, view, target, facing) {
        return false;
    }
    strike(view, target, striker, random);
    replace(data, view, target, fire, random);
    true
}

/// Огниво щелкнувшему уже озвучил его клиент, огненный шар сервер озвучивает всем.
fn strike(view: &mut impl BlockView, pos: Pos, striker: bool, random: &mut impl Random) {
    let (name, pitch) = if striker {
        ("item.flintandsteel.use", random.next_float() * 0.4 + 0.8)
    } else {
        let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
        ("item.firecharge.use", pitch)
    };
    redstone::knock(view, pos, format!("minecraft:{name}"), 1.0, pitch, striker);
}
