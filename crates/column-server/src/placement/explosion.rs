//! Взрыв по `ServerExplosion`: лучи от центра набирают клетки, клетки разрушаются в случайном
//! порядке, задетый динамит взводится, после может лечь огонь.

use column_worldgen::blocks::StateId;
use column_worldgen::features::jset::PosSet;
use column_worldgen::features::level::{BlockData, BlockView, Primed, flag};
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::Destroyed;

use super::update::{CLIENTS, IMMEDIATE, NEIGHBORS};
use super::{DOWN, Pos, UP, at, fire, get, kind, offset, ray, replace, set_flags, signal};

/// Лучи пускаются из узлов на гранях сетки с такой стороной.
const RAYS: i32 = 16;
/// Шаг луча и потеря силы на шаге.
const STEP: f32 = 0.3;
const FADE: f32 = 0.225_000_01;
/// Стойкость к взрыву воды и лавы.
const WATER_RESISTANCE: f32 = 100.0;
/// Фитиль динамита, взведенного не взрывом.
pub const FUSE: i32 = 80;

/// `getBlockExplosionResistance`: у пустой клетки стойкости нет вовсе.
fn resistance(data: &BlockData, state: StateId) -> Option<f32> {
    let fluid = Fluid::of(data, state);
    if data.is_air_state(state) && fluid.is_none() {
        return None;
    }
    let block = data.resistance(state);
    Some(fluid.map_or(block, |_| block.max(WATER_RESISTANCE)))
}

/// `calculateExplodedPositions`: задетые клетки, пустые тоже, в порядке обхода ванильного набора.
/// Клетка `flooded` держит взрыв, как вода: так ведет себя якорь возрождения в воде.
pub fn exploded(
    data: &BlockData,
    view: &impl BlockView,
    center: [f64; 3],
    radius: f32,
    flooded: Option<Pos>,
    random: &mut impl Random,
) -> Vec<Pos> {
    let held = |pos: Pos| {
        if flooded == Some(pos) {
            return Some(WATER_RESISTANCE);
        }
        resistance(data, view.get(pos.0, pos.1, pos.2))
    };
    rays(view.height_range(), center, radius, random, held)
}

/// Взрыв синего черепа: все, кроме неподвластного иссушителю, держит не крепче камня из песка.
pub fn shattered(
    data: &BlockData,
    view: &impl BlockView,
    center: [f64; 3],
    radius: f32,
    random: &mut impl Random,
) -> Vec<Pos> {
    let held = |(x, y, z): Pos| {
        let state = view.get(x, y, z);
        let immune = super::tagged(data, "minecraft:wither_immune", state);
        resistance(data, state).map(|r| if immune { r } else { r.min(0.8) })
    };
    rays(view.height_range(), center, radius, random, held)
}

/// Клетки порыва ветра: лучи гасят только блоки, неподвластные ветру, остальные им не помеха.
pub fn gusted(
    data: &BlockData,
    view: &impl BlockView,
    center: [f64; 3],
    radius: f32,
    random: &mut impl Random,
) -> Vec<Pos> {
    let held = |(x, y, z): Pos| {
        let immune = "minecraft:blocks_wind_charge_explosions";
        super::tagged(data, immune, view.get(x, y, z)).then_some(3_600_000.0)
    };
    rays(view.height_range(), center, radius, random, held)
}

fn rays(
    (min_y, max_y): (i32, i32),
    center: [f64; 3],
    radius: f32,
    random: &mut impl Random,
    held: impl Fn(Pos) -> Option<f32>,
) -> Vec<Pos> {
    let edge = |v: i32| v == 0 || v == RAYS - 1;
    let mut found = PosSet::new();
    for x in 0..RAYS {
        for y in 0..RAYS {
            for z in (0..RAYS).filter(|&z| edge(x) || edge(y) || edge(z)) {
                let toward = [x, y, z].map(|v| f64::from(v as f32 / 15.0 * 2.0 - 1.0));
                let length = toward.iter().map(|v| v * v).sum::<f64>().sqrt();
                let step = toward.map(|v| v / length * f64::from(STEP));
                let mut power = radius * (0.7 + random.next_float() * 0.6);
                let mut point = center;
                while power > 0.0 {
                    let [px, py, pz] = point.map(|v| v.floor() as i32);
                    if !(min_y..=max_y).contains(&py) {
                        break;
                    }
                    if let Some(resistance) = held((px, py, pz)) {
                        power -= (resistance + 0.3) * 0.3;
                    }
                    if power > 0.0 {
                        found.insert((px, py, pz));
                    }
                    for (value, step) in point.iter_mut().zip(step) {
                        *value += step;
                    }
                    power -= FADE;
                }
            }
        }
    }
    found.to_vec()
}

/// `getSeenPercent`: какая доля точек коробки от `min` до `max` видна из центра взрыва.
pub fn seen_percent(
    data: &BlockData,
    view: &impl BlockView,
    center: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
) -> f32 {
    let step: [f64; 3] = std::array::from_fn(|i| 1.0 / ((max[i] - min[i]) * 2.0 + 1.0));
    if step.iter().any(|&s| s < 0.0) {
        return 0.0;
    }
    // по горизонтали сетка точек встает посередине коробки
    let shift = |s: f64| (1.0 - (1.0 / s).floor() * s) / 2.0;
    let lerp = |t: f64, i: usize| min[i] + t * (max[i] - min[i]);
    let ticks = |step: f64| {
        std::iter::successors(Some(0.0), move |t| Some(t + step)).take_while(|&t| t <= 1.0)
    };
    let (mut seen, mut count) = (0, 0);
    for x in ticks(step[0]) {
        for y in ticks(step[1]) {
            for z in ticks(step[2]) {
                let from = [
                    lerp(x, 0) + shift(step[0]),
                    lerp(y, 1),
                    lerp(z, 2) + shift(step[2]),
                ];
                seen += u32::from(!ray::obstructed(data, view, from, center));
                count += 1;
            }
        }
    }
    seen as f32 / count as f32
}

/// `interactWithBlocks`: перемешивает клетки и разрушает занятые. Возвращает блоки, что оставляют
/// добычу, по порядку разрушения.
pub fn blow_up(
    data: &BlockData,
    view: &mut impl BlockView,
    blocks: &mut [Pos],
    random: &mut impl Random,
) -> Vec<Destroyed> {
    // `Util.shuffle`
    for i in (1..blocks.len()).rev() {
        let other = random.next_int_bounded(i as i32 + 1) as usize;
        blocks.swap(i, other);
    }
    let mut destroyed = Vec::new();
    for &pos in blocks.iter() {
        let state = at(view, pos);
        if data.is_air_state(state) {
            continue;
        }
        let tnt = kind(data, state) == "tnt";
        // динамит сам не выпадает, он взрывается следом
        if !tnt {
            destroyed.push(Destroyed {
                pos,
                state,
                above: at(view, offset(pos, UP)),
                below: at(view, offset(pos, DOWN)),
                nbt: view.entity_data(pos.0, pos.1, pos.2),
            });
        }
        replace(data, view, pos, data.air, random);
        if tnt {
            let mut primed = primed(pos, random);
            primed.fuse = random.next_int_bounded(FUSE / 4) + FUSE / 8;
            primed.hiss = false;
            view.prime_tnt(primed);
        }
    }
    destroyed
}

/// Конструктор `PrimedTnt`: динамит подпрыгивает и чуть сдвигается в случайную сторону.
pub fn primed(pos: Pos, random: &mut impl Random) -> Primed {
    let angle = random.next_double() * f64::from(std::f32::consts::TAU);
    Primed {
        position: [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1),
            f64::from(pos.2) + 0.5,
        ],
        velocity: [-angle.sin() * 0.02, f64::from(0.2_f32), -angle.cos() * 0.02],
        fuse: FUSE,
        hiss: true,
    }
}

/// Сигнал редстоуна взводит динамит (`TntBlock.neighborChanged` и `onPlace`).
pub(super) fn powered_tnt(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    if view.rules().tnt_explodes && signal::has_neighbor_signal(data, view, pos) {
        view.prime_tnt(primed(pos, random));
        replace(data, view, pos, data.air, random);
    }
}

/// Огниво и огненный шар по динамиту (`TntBlock.useItemOn`). `false`, если это не динамит.
pub fn light_tnt(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    if kind(data, at(view, pos)) != "tnt" || !view.rules().tnt_explodes {
        return false;
    }
    view.prime_tnt(primed(pos, random));
    let flags = NEIGHBORS | CLIENTS | IMMEDIATE;
    set_flags(data, view, pos, data.air, flags, random);
    true
}

/// `TntBlock.playerWillDestroy`: нестабильный динамит взводится, когда его ломают в выживании.
pub fn disturb_tnt(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    if kind(data, state) == "tnt" && get(data, state, "unstable") == Some("true") {
        view.prime_tnt(primed(pos, random));
    }
}

/// `createFire`: треть пустых клеток над сплошными блоками загорается.
pub fn set_fire(
    data: &BlockData,
    view: &mut impl BlockView,
    blocks: &[Pos],
    random: &mut impl Random,
) {
    for &pos in blocks {
        if random.next_int_bounded(3) == 0
            && data.is_air_state(at(view, pos))
            && data.has(at(view, offset(pos, DOWN)), flag::SOLID_RENDER)
        {
            let state = fire::state_for(data, view, pos);
            replace(data, view, pos, state, random);
        }
    }
}
