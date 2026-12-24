//! Ход вагонетки по рельсам и без них (`OldMinecartBehavior`, `Entity.move`). Чистый расчет
//! по блокам: седоков, толчки и активирующие рельсы разбирает `carts.rs`.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, flag};
use column_worldgen::jmath::mth_sin;

use super::actions::wrap_degrees;
use super::drops::collide_blocks;
use crate::placement::{Pos, tagged};

/// Коробка вагонетки.
pub(super) const WIDTH: f64 = 0.98_f32 as f64;
pub(super) const HEIGHT: f64 = 0.7_f32 as f64;

#[derive(Debug, Clone, Default)]
pub(super) struct Motion {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f32,
    pub on_ground: bool,
    pub on_rails: bool,
    /// Едет задом наперед (`FlippedRotation`).
    pub flipped: bool,
    /// Паутина и рыхлый снег: множитель следующего шага.
    stuck: [f64; 3],
    /// Тяга печной вагонетки по горизонтали.
    pub engine: [f64; 2],
    /// Сколько пролетела с последней опоры.
    fall: f64,
    /// Уперлась в стену на этом тике.
    pub hit_wall: bool,
    /// С какой высоты упала на этом тике.
    pub landed: f64,
}

/// Что известно о седоке и воде на этом тике.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Ride {
    pub ridden: bool,
    pub wet: bool,
    /// Куда жмет игрок-седок (`getLastClientMoveIntent`): этим стоящую вагонетку толкают.
    pub push: Option<[f64; 3]>,
    /// Печная вагонетка: ее тяга и предел скорости.
    pub furnace: bool,
    /// Замедление вагонетки с грузом: чем полнее, тем сильнее.
    pub keep: Option<f32>,
}

/// Концы рельсы от середины клетки (`AbstractMinecart.EXITS`).
fn exits(shape: &str) -> ([i32; 3], [i32; 3]) {
    match shape {
        "north_south" => ([0, 0, -1], [0, 0, 1]),
        "east_west" => ([-1, 0, 0], [1, 0, 0]),
        "ascending_east" => ([-1, -1, 0], [1, 0, 0]),
        "ascending_west" => ([-1, 0, 0], [1, -1, 0]),
        "ascending_north" => ([0, 0, -1], [0, -1, 1]),
        "ascending_south" => ([0, -1, -1], [0, 0, 1]),
        "south_east" => ([0, 0, 1], [1, 0, 0]),
        "south_west" => ([0, 0, 1], [-1, 0, 0]),
        "north_west" => ([0, 0, -1], [-1, 0, 0]),
        _ => ([0, 0, -1], [1, 0, 0]),
    }
}

/// `Mth.atan2`: таблица на 257 углов, как в ванили.
fn atan2(mut y: f64, mut x: f64) -> f64 {
    const BIAS: f64 = f64::from_bits(4_805_340_802_404_319_232);
    let square = x * x + y * y;
    if square.is_nan() {
        return f64::NAN;
    }
    let (below, behind) = (y < 0.0, x < 0.0);
    y = y.abs();
    x = x.abs();
    let steep = y > x;
    if steep {
        std::mem::swap(&mut x, &mut y);
    }
    let half = 0.5 * square;
    let guess = f64::from_bits(6_910_469_410_427_058_090 - (square.to_bits() >> 1));
    let inverse = guess * (1.5 - half * guess * guess);
    x *= inverse;
    y *= inverse;
    let biased = BIAS + y;
    let index = (biased.to_bits() as u32) as usize;
    let phi = (index as f64 / 256.0).asin();
    let sine = biased - BIAS;
    let delta = y * phi.cos() - x * sine;
    let mut theta = phi + (6.0 + delta * delta) * delta * 0.166_666_666_666_666_66;
    if steep {
        theta = std::f64::consts::FRAC_PI_2 - theta;
    }
    if behind {
        theta = std::f64::consts::PI - theta;
    }
    if below {
        theta = -theta;
    }
    theta
}

/// `getInputVector` для намерения седока: вперед и вбок относительно его взгляда.
pub(super) fn intent(forward: f32, left: f32, yaw: f32) -> [f64; 3] {
    let (x, z) = (f64::from(left), f64::from(forward));
    let square = x * x + z * z;
    if square < 1.0e-7 {
        return [0.0; 3];
    }
    let scale = if square > 1.0 {
        1.0 / square.sqrt()
    } else {
        1.0
    };
    let (x, z) = (x * scale, z * scale);
    let angle = f64::from(yaw * (std::f64::consts::PI / 180.0) as f32);
    let sin = f64::from(mth_sin(angle));
    let cos = f64::from(column_worldgen::jmath::mth_cos(angle));
    [x * cos - z * sin, 0.0, z * cos + x * sin]
}

struct Track<'a, F> {
    data: &'a BlockData,
    block: &'a F,
}

impl<F: Fn(Pos) -> StateId> Track<'_, F> {
    fn state(&self, pos: Pos) -> StateId {
        (self.block)(pos)
    }

    fn is_rail(&self, pos: Pos) -> bool {
        tagged(self.data, "minecraft:rails", self.state(pos))
    }

    fn property(&self, state: StateId, name: &str) -> &str {
        self.data.reg.property(state, name).unwrap_or("")
    }

    fn name(&self, state: StateId) -> &str {
        self.data.reg.name(state)
    }

    fn conductor(&self, pos: Pos) -> bool {
        self.data.has(self.state(pos), flag::CONDUCTOR)
    }

    /// `getCurrentBlockPosOrRailBelow`.
    fn rail_pos(&self, at: [f64; 3]) -> Pos {
        let (x, mut y, z) = cell(at);
        if self.is_rail((x, y - 1, z)) {
            y -= 1;
        }
        (x, y, z)
    }

    /// `getPos`: точка на рельсе под вагонеткой или `None` вне рельс.
    fn on_line(&self, [x, y, z]: [f64; 3]) -> Option<[f64; 3]> {
        let (cx, cy, cz) = self.rail_pos([x, y, z]);
        let state = self.state((cx, cy, cz));
        if !self.is_rail((cx, cy, cz)) {
            return None;
        }
        let (a, b) = exits(self.property(state, "shape"));
        let end = |e: [i32; 3]| {
            [
                f64::from(cx) + 0.5 + f64::from(e[0]) * 0.5,
                f64::from(cy) + 0.0625 + f64::from(e[1]) * 0.5,
                f64::from(cz) + 0.5 + f64::from(e[2]) * 0.5,
            ]
        };
        let (from, to) = (end(a), end(b));
        let xd = to[0] - from[0];
        let yd = (to[1] - from[1]) * 2.0;
        let zd = to[2] - from[2];
        let progress = if xd == 0.0 {
            z - f64::from(cz)
        } else if zd == 0.0 {
            x - f64::from(cx)
        } else {
            ((x - from[0]) * xd + (z - from[2]) * zd) * 2.0
        };
        let mut found = [
            from[0] + xd * progress,
            from[1] + yd * progress,
            from[2] + zd * progress,
        ];
        if yd < 0.0 {
            found[1] += 1.0;
        } else if yd > 0.0 {
            found[1] += 0.5;
        }
        Some(found)
    }
}

fn cell(at: [f64; 3]) -> Pos {
    (
        at[0].floor() as i32,
        at[1].floor() as i32,
        at[2].floor() as i32,
    )
}

fn horizontal(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[2] * v[2]).sqrt()
}

/// Коробка вагонетки в этом месте.
pub(super) fn bounds([x, y, z]: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let half = f64::from(0.98_f32 / 2.0);
    ([x - half, y, z - half], [x + half, y + HEIGHT, z + half])
}

/// Один тик хода. Возвращает рельсу, по которой вагонетка ехала.
pub(super) fn step(
    motion: &mut Motion,
    ride: Ride,
    data: &BlockData,
    block: &impl Fn(Pos) -> StateId,
) -> Option<(Pos, StateId)> {
    let track = Track { data, block };
    let before = motion.position;
    let turned = motion.yaw;
    motion.hit_wall = false;
    motion.landed = 0.0;
    motion.velocity[1] -= gravity(ride);
    let pos = track.rail_pos(motion.position);
    let state = track.state(pos);
    motion.on_rails = track.is_rail(pos);
    if motion.on_rails {
        along(motion, ride, &track, pos, state);
    } else {
        derail(motion, ride, &track);
    }
    effects(motion, &track);

    let dx = before[0] - motion.position[0];
    let dz = before[2] - motion.position[2];
    if dx * dx + dz * dz > 0.001 {
        motion.yaw = (atan2(dz, dx) * 180.0 / std::f64::consts::PI) as f32;
        if motion.flipped {
            motion.yaw += 180.0;
        }
    }
    let turn = f64::from(wrap_degrees(motion.yaw - turned));
    if !(-170.0..170.0).contains(&turn) {
        motion.yaw += 180.0;
        motion.flipped = !motion.flipped;
    }
    motion.yaw %= 360.0;
    motion.on_rails.then_some((pos, state))
}

fn gravity(ride: Ride) -> f64 {
    if ride.wet { 0.005 } else { 0.04 }
}

fn max_speed(ride: Ride) -> f64 {
    match (ride.furnace, ride.wet) {
        (false, false) => 0.4,
        (false, true) => 0.2,
        (true, false) => 0.2,
        (true, true) => 0.2 * 0.75,
    }
}

/// `applyNaturalSlowdown`: у груженой и печной вагонеток свои.
fn slow_down(motion: &mut Motion, ride: Ride) {
    if let Some(keep) = ride.keep {
        let keep = if ride.wet { keep * 0.95 } else { keep };
        let keep = f64::from(keep);
        motion.velocity = [motion.velocity[0] * keep, 0.0, motion.velocity[2] * keep];
        return;
    }
    if ride.furnace {
        let [px, pz] = motion.engine;
        let square = px * px + pz * pz;
        if square > 1.0e-7 {
            let [x, _, z] = motion.velocity;
            let going = x * x + z * z;
            // тяга разворачивается вдоль хода, сила прежняя
            if square > 1.0e-4 && going > 0.001 {
                let along = (px * x + pz * z) / going;
                let (ax, az) = (x * along, z * along);
                let length = (ax * ax + az * az).sqrt();
                motion.engine = if length < f64::from(1.0e-5_f32) {
                    [0.0; 2]
                } else {
                    let scale = square.sqrt();
                    [ax / length * scale, az / length * scale]
                };
            }
            motion.velocity = [x * 0.8 + motion.engine[0], 0.0, z * 0.8 + motion.engine[1]];
            if ride.wet {
                motion.velocity = motion.velocity.map(|v| v * 0.1);
            }
        } else {
            motion.velocity = [motion.velocity[0] * 0.98, 0.0, motion.velocity[2] * 0.98];
        }
    }
    let slow = if ride.ridden { 0.997 } else { 0.96 };
    motion.velocity = [motion.velocity[0] * slow, 0.0, motion.velocity[2] * slow];
    if ride.wet {
        motion.velocity = motion.velocity.map(|v| v * f64::from(0.95_f32));
    }
}

/// `applyEffectsFromBlocks`: слизь под днищем тормозит, паутина и рыхлый снег вяжут. Ваниль
/// зовет это после каждого хода и еще раз в конце тика.
fn effects<F: Fn(Pos) -> StateId>(motion: &mut Motion, track: &Track<'_, F>) {
    let [x, y, z] = motion.position;
    let ground = cell([x, y - f64::from(0.2_f32), z]);
    let fall = motion.velocity[1].abs();
    if motion.on_ground && fall < 0.1 && track.name(track.state(ground)) == "minecraft:slime_block"
    {
        let scale = 0.4 + fall * 0.2;
        motion.velocity[0] *= scale;
        motion.velocity[2] *= scale;
    }
    let (min, max) = bounds(motion.position);
    let low = cell(min.map(|v| v + 1.0e-5));
    let high = cell(max.map(|v| v - 1.0e-5));
    for x in low.0..=high.0 {
        for y in low.1..=high.1 {
            for z in low.2..=high.2 {
                motion.stuck = match track.name(track.state((x, y, z))) {
                    "minecraft:cobweb" => [0.25, f64::from(0.05_f32), 0.25],
                    "minecraft:powder_snow" => [f64::from(0.9_f32), 1.5, f64::from(0.9_f32)],
                    _ => continue,
                };
            }
        }
    }
}

/// `moveAlongTrack`.
fn along<F: Fn(Pos) -> StateId>(
    motion: &mut Motion,
    ride: Ride,
    track: &Track<'_, F>,
    pos: Pos,
    state: StateId,
) {
    motion.fall = 0.0;
    let [mut x, _, mut z] = motion.position;
    let old = track.on_line(motion.position);
    let mut y = f64::from(pos.1);
    let powered = track.name(state) == "minecraft:powered_rail";
    let lit = track.property(state, "powered") == "true";
    let boost = powered && lit;
    let mut halt = powered && !lit;
    let slide = if ride.wet { 0.0078125 * 0.2 } else { 0.0078125 };
    let shape = track.property(state, "shape");
    let uphill = match shape {
        "ascending_east" => Some((0, -slide)),
        "ascending_west" => Some((0, slide)),
        "ascending_north" => Some((2, slide)),
        "ascending_south" => Some((2, -slide)),
        _ => None,
    };
    if let Some((axis, push)) = uphill {
        motion.velocity[axis] += push;
        y += 1.0;
    }

    let (a, b) = exits(shape);
    let mut xd = f64::from(b[0] - a[0]);
    let mut zd = f64::from(b[2] - a[2]);
    let length = (xd * xd + zd * zd).sqrt();
    if motion.velocity[0] * xd + motion.velocity[2] * zd < 0.0 {
        xd = -xd;
        zd = -zd;
    }
    let pace = horizontal(motion.velocity).min(2.0);
    motion.velocity[0] = pace * xd / length;
    motion.velocity[2] = pace * zd / length;

    if let Some(push) = ride.push {
        let strength = push.map(|v| v * v).iter().sum::<f64>();
        let own = motion.velocity[0].powi(2) + motion.velocity[2].powi(2);
        if strength > 0.0 && own < 0.01 {
            motion.velocity[0] += push[0] * 0.001;
            motion.velocity[2] += push[2] * 0.001;
            halt = false;
        }
    }
    if halt {
        if horizontal(motion.velocity) < 0.03 {
            motion.velocity = [0.0; 3];
        } else {
            motion.velocity = [motion.velocity[0] * 0.5, 0.0, motion.velocity[2] * 0.5];
        }
    }

    let x0 = f64::from(pos.0) + 0.5 + f64::from(a[0]) * 0.5;
    let z0 = f64::from(pos.2) + 0.5 + f64::from(a[2]) * 0.5;
    let x1 = f64::from(pos.0) + 0.5 + f64::from(b[0]) * 0.5;
    let z1 = f64::from(pos.2) + 0.5 + f64::from(b[2]) * 0.5;
    let (xd, zd) = (x1 - x0, z1 - z0);
    let progress = if xd == 0.0 {
        z - f64::from(pos.2)
    } else if zd == 0.0 {
        x - f64::from(pos.0)
    } else {
        ((x - x0) * xd + (z - z0) * zd) * 2.0
    };
    x = x0 + xd * progress;
    z = z0 + zd * progress;
    motion.position = [x, y, z];

    let scale = if ride.ridden { 0.75 } else { 1.0 };
    let top = max_speed(ride);
    let wanted = [
        (scale * motion.velocity[0]).clamp(-top, top),
        0.0,
        (scale * motion.velocity[2]).clamp(-top, top),
    ];
    travel(motion, ride, track, wanted);
    // на склоне вагонетка переходит на соседнюю высоту у края клетки
    let (nx, _, nz) = cell(motion.position);
    for end in [a, b] {
        if end[1] != 0 && nx - pos.0 == end[0] && nz - pos.2 == end[2] {
            motion.position[1] += f64::from(end[1]);
            break;
        }
    }

    slow_down(motion, ride);
    if let (Some(old), Some(new)) = (old, track.on_line(motion.position)) {
        let gain = (old[1] - new[1]) * 0.05;
        let pace = horizontal(motion.velocity);
        if pace > 0.0 {
            motion.velocity[0] *= (pace + gain) / pace;
            motion.velocity[2] *= (pace + gain) / pace;
        }
        motion.position[1] = new[1];
    }

    let (nx, _, nz) = cell(motion.position);
    if nx != pos.0 || nz != pos.2 {
        let pace = horizontal(motion.velocity);
        motion.velocity[0] = pace * f64::from(nx - pos.0);
        motion.velocity[2] = pace * f64::from(nz - pos.2);
    }

    if boost {
        let pace = horizontal(motion.velocity);
        if pace > 0.01 {
            motion.velocity[0] += motion.velocity[0] / pace * 0.06;
            motion.velocity[2] += motion.velocity[2] / pace * 0.06;
        } else {
            // стоящую вагонетку рельса отталкивает от твердого блока в торце
            let (px, py, pz) = pos;
            if shape == "east_west" {
                if track.conductor((px - 1, py, pz)) {
                    motion.velocity[0] = 0.02;
                } else if track.conductor((px + 1, py, pz)) {
                    motion.velocity[0] = -0.02;
                }
            } else if shape == "north_south" {
                if track.conductor((px, py, pz - 1)) {
                    motion.velocity[2] = 0.02;
                } else if track.conductor((px, py, pz + 1)) {
                    motion.velocity[2] = -0.02;
                }
            }
        }
    }
}

/// `comeOffTrack`.
fn derail<F: Fn(Pos) -> StateId>(motion: &mut Motion, ride: Ride, track: &Track<'_, F>) {
    let top = max_speed(ride);
    motion.velocity[0] = motion.velocity[0].clamp(-top, top);
    motion.velocity[2] = motion.velocity[2].clamp(-top, top);
    if motion.on_ground {
        motion.velocity = motion.velocity.map(|v| v * 0.5);
    }
    travel(motion, ride, track, motion.velocity);
    if !motion.on_ground {
        motion.velocity = motion.velocity.map(|v| v * f64::from(0.95_f32));
    }
}

/// `Entity.move` для вагонетки.
fn travel<F: Fn(Pos) -> StateId>(
    motion: &mut Motion,
    ride: Ride,
    track: &Track<'_, F>,
    mut wanted: [f64; 3],
) {
    let square = |v: [f64; 3]| v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if square(motion.stuck) > 1.0e-7 {
        for (step, factor) in wanted.iter_mut().zip(motion.stuck) {
            *step *= factor;
        }
        motion.stuck = [0.0; 3];
        motion.velocity = [0.0; 3];
    }
    let (min, max) = bounds(motion.position);
    let moved = if square(wanted) == 0.0 {
        wanted
    } else {
        collide_blocks(track.data, track.block, min, max, wanted)
    };
    if square(moved) > 1.0e-7 || square(wanted) - square(moved) < 1.0e-7 {
        for (at, step) in motion.position.iter_mut().zip(moved) {
            *at += step;
        }
    }
    let close = |a: f64, b: f64| (b - a).abs() < f64::from(1.0e-5_f32);
    let hit_x = !close(wanted[0], moved[0]);
    let hit_z = !close(wanted[2], moved[2]);
    let hit_y = wanted[1] != moved[1];
    motion.on_ground = hit_y && wanted[1] < 0.0;
    motion.hit_wall |= hit_x || hit_z;
    if motion.on_ground {
        motion.landed = motion.landed.max(motion.fall);
        motion.fall = 0.0;
    } else if moved[1] < 0.0 {
        motion.fall -= moved[1];
    }

    let [x, y, z] = motion.position;
    let under = |depth: f64| {
        track.state((
            x.floor() as i32,
            (y - depth).floor() as i32,
            z.floor() as i32,
        ))
    };
    if hit_x || hit_z || hit_y && wanted[1].abs() > 0.0 {
        let current = motion.velocity;
        if hit_x {
            motion.velocity[0] = 0.0;
        }
        if hit_z {
            motion.velocity[2] = 0.0;
        }
        if hit_y {
            let ground = under(f64::from(0.2_f32));
            let pull = gravity(ride);
            let mut bounce = 0.0;
            if motion.on_ground
                && -current[1] >= pull
                && !tagged(track.data, "minecraft:suppresses_bounce", ground)
            {
                let springy = track.name(ground);
                let base: f32 = if springy == "minecraft:slime_block" {
                    1.0
                } else if springy.ends_with("_bed") {
                    0.75
                } else {
                    0.0
                };
                bounce = f64::from(base * 0.8_f32);
            }
            motion.velocity[1] = if bounce > 0.0 {
                let part = moved[1] / current[1];
                let drag = 1.0 + part * (f64::from(0.95_f32) - 1.0);
                (part * pull - current[1]) * drag * bounce
            } else {
                0.0
            };
        }
    }

    let factor = speed_factor(track, motion.position);
    motion.velocity[0] *= factor;
    motion.velocity[2] *= factor;
    effects(motion, track);
}

/// `getBlockSpeedFactor`: на рельсах не тормозит ничто.
fn speed_factor<F: Fn(Pos) -> StateId>(track: &Track<'_, F>, at: [f64; 3]) -> f64 {
    let here = track.state(cell(at));
    if tagged(track.data, "minecraft:rails", here) {
        return 1.0;
    }
    let slows = |state: StateId| {
        matches!(
            track.name(state),
            "minecraft:soul_sand" | "minecraft:honey_block"
        )
    };
    let below = || track.state(cell([at[0], at[1] - f64::from(0.500_001_f32), at[2]]));
    let water = matches!(
        track.name(here),
        "minecraft:water" | "minecraft:bubble_column"
    );
    if slows(here) || !water && slows(below()) {
        f64::from(0.4_f32)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Пути эталона: каждый тик должен совпасть с ванильным до бита.
    #[test]
    fn carts_move_as_in_vanilla() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
        let dir = column_worldgen::data::DataDir::new(root);
        if !dir.root().join("data").is_dir() {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        }
        let data = BlockData::load(&dir).unwrap();
        let golden = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/carts.txt"
        ))
        .unwrap();
        let stone = data.reg.default_state("minecraft:stone").unwrap();
        let air = data.reg.default_state("minecraft:air").unwrap();
        let number = |v: &str| v.parse::<i64>().unwrap();
        let double = |v: &str| f64::from_bits(number(v) as u64);

        let mut blocks: HashMap<Pos, StateId> = HashMap::new();
        let mut floor = stone;
        let mut motion = Motion::default();
        let mut ride = Ride::default();
        let (mut case, mut tick, mut cases) = (String::new(), 0, 0);
        let mut failed: Vec<String> = Vec::new();
        for line in golden.lines() {
            let mut fields = line.split(' ');
            let kind = fields.next().unwrap();
            let values: Vec<&str> = fields.collect();
            match kind {
                "case" => {
                    case = values[0].to_string();
                    cases += 1;
                    tick = 0;
                    blocks.clear();
                    motion = Motion::default();
                    motion.position = [double(values[2]), double(values[3]), double(values[4])];
                    motion.velocity = [double(values[5]), double(values[6]), double(values[7])];
                    ride = Ride {
                        ridden: values[1] == "1",
                        ..Ride::default()
                    };
                }
                "floor" => floor = number(values[0]) as StateId,
                "block" => {
                    let pos = |i: usize| number(values[i]) as i32;
                    blocks.insert((pos(0), pos(1), pos(2)), number(values[3]) as StateId);
                }
                _ => {
                    tick += 1;
                    let block = |p: Pos| match blocks.get(&p) {
                        Some(&state) => state,
                        None if p.1 == 60 && p.0.abs() <= 24 && p.2.abs() <= 24 => floor,
                        None => air,
                    };
                    if failed
                        .last()
                        .is_some_and(|f| f.starts_with(&format!("{case} ")))
                    {
                        continue;
                    }
                    step(&mut motion, ride, &data, &block);
                    let want: Vec<f64> = values[..6].iter().map(|v| double(v)).collect();
                    let got = [motion.position, motion.velocity].concat();
                    let yaw = f32::from_bits(number(values[6]) as u32);
                    let rails = values[7] == "1";
                    if got != want || motion.yaw != yaw || motion.on_rails != rails {
                        failed.push(format!(
                            "{case} тик {tick}: ждали {want:?} {yaw} {rails}, получили {got:?} {} {}",
                            motion.yaw, motion.on_rails
                        ));
                    }
                }
            }
        }
        assert!(cases >= 300, "в эталоне {cases} путей");
        let shown: Vec<&String> = failed.iter().take(8).collect();
        assert!(failed.is_empty(), "разошлись {}: {shown:#?}", failed.len());
    }
}
