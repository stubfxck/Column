//! Где встает игрок у кровати или якоря возрождения (`BedBlock.findStandUpPosition`,
//! `RespawnAnchorBlock.findStandUpPosition`, `DismountHelper`).

use super::{Pos, clockwise, get, intersects, kind, offset, opposite, tagged};
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView};
use column_worldgen::jmath::{mth_atan2, mth_cos, mth_sin};

/// Половина ширины и высота стоящего игрока (числа `float` из ванили).
const HALF_WIDTH: f64 = (0.6f32 / 2.0) as f64;
const HEIGHT: f64 = 1.8f32 as f64;

/// Соседи якоря по порядку: стороны и углы на уровне, ниже, выше и клетка над ним.
const AROUND: [(i32, i32); 8] = [
    (0, -1),
    (-1, 0),
    (0, 1),
    (1, 0),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

struct Search<'a, V> {
    data: &'a BlockData,
    view: &'a V,
}

impl<V: BlockView> Search<'_, V> {
    fn state(&self, pos: Pos) -> StateId {
        self.view.get(pos.0, pos.1, pos.2)
    }

    /// Высшая точка коллизии, по которой не лазят; без коллизии `None`.
    fn top(&self, pos: Pos) -> Option<f64> {
        let state = self.state(pos);
        let open = matches!(
            kind(self.data, state),
            "trapdoor" | "weathering_copper_trapdoor"
        ) && get(self.data, state, "open") == Some("true");
        if open || tagged(self.data, "minecraft:climbable", state) {
            return None;
        }
        let boxes = self.data.collision.boxes(state, pos);
        boxes.iter().map(|b| b[4]).reduce(f64::max)
    }

    fn dangerous(&self, pos: Pos) -> bool {
        let state = self.state(pos);
        let name = self.data.reg.name(state);
        let lit_campfire =
            kind(self.data, state) == "campfire" && get(self.data, state, "lit") == Some("true");
        tagged(self.data, "minecraft:fire", state)
            || lit_campfire
            || matches!(
                name.strip_prefix("minecraft:").unwrap_or(name),
                "lava"
                    | "magma_block"
                    | "lava_cauldron"
                    | "wither_rose"
                    | "sweet_berry_bush"
                    | "cactus"
                    | "powder_snow"
            )
    }

    fn free(&self, feet: [f64; 3]) -> bool {
        let min = [feet[0] - HALF_WIDTH, feet[1], feet[2] - HALF_WIDTH];
        let max = [feet[0] + HALF_WIDTH, feet[1] + HEIGHT, feet[2] + HALF_WIDTH];
        // соседние клетки тоже: коллизия забора выше блока, у бамбука она сдвинута
        let range = |i: usize| min[i].floor() as i32 - 1..=max[i].floor() as i32 + 1;
        range(0).all(|x| {
            range(1).all(|y| {
                range(2).all(|z| {
                    let pos = (x, y, z);
                    !intersects(self.data, self.state(pos), pos, min, max)
                })
            })
        })
    }

    /// `findSafeDismountLocation`: место над полом клетки, если игрок там помещается.
    fn dismount(&self, pos: Pos, careful: bool) -> Option<[f64; 3]> {
        if careful && self.dangerous(pos) {
            return None;
        }
        let below = (pos.0, pos.1 - 1, pos.2);
        let floor = match self.top(pos) {
            Some(top) => top,
            None => self.top(below).filter(|&t| t >= 1.0)? - 1.0,
        };
        if floor >= 1.0 || careful && floor <= 0.0 && self.dangerous(below) {
            return None;
        }
        let feet = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + floor,
            f64::from(pos.2) + 0.5,
        ];
        let inside = |p: Pos| tagged(self.data, "minecraft:invalid_spawn_inside", self.state(p));
        let above = (pos.0, pos.1 + 1, pos.2);
        (self.free(feet) && !inside(pos) && !inside(above)).then_some(feet)
    }

    fn first(&self, pos: Pos, offsets: &[(i32, i32)], careful: bool) -> Option<[f64; 3]> {
        offsets
            .iter()
            .find_map(|&(x, z)| self.dismount(offset(pos, (x, 0, z)), careful))
    }
}

/// Поворот головы от `from` к низу клетки `block` (`RespawnPosAngle.calculateLookAtYaw`).
pub fn look_yaw(from: [f64; 3], block: Pos) -> f32 {
    let d = [
        f64::from(block.0) + 0.5 - from[0],
        f64::from(block.1) - from[1],
        f64::from(block.2) + 0.5 - from[2],
    ];
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let [x, z] = if length < f64::from(1.0e-5f32) {
        [0.0; 2]
    } else {
        [d[0] / length, d[2] / length]
    };
    let turn = mth_atan2(z, x) * 180.0 / f64::from(std::f64::consts::PI as f32) - 90.0;
    // `Mth.wrapDegrees`
    let mut yaw = turn % 360.0;
    if yaw >= 180.0 {
        yaw -= 360.0;
    }
    if yaw < -180.0 {
        yaw += 360.0;
    }
    yaw as f32
}

/// Место у кровати, изголовье которой в `pos` и смотрит на `facing`; `yaw` это взгляд игрока.
pub fn bed_stand_up(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    facing: Pos,
    yaw: f32,
) -> Option<[f64; 3]> {
    let search = Search { data, view };
    let right = clockwise(facing);
    let radians = f64::from(yaw * (std::f64::consts::PI / 180.0) as f32);
    let toward = right.0 as f32 * -mth_sin(radians) + right.2 as f32 * mth_cos(radians);
    let side = if toward > 0.0 { opposite(right) } else { right };
    let (f, s) = ((facing.0, facing.2), (side.0, side.2));
    let around = [
        (s.0, s.1),
        (s.0 - f.0, s.1 - f.1),
        (s.0 - f.0 * 2, s.1 - f.1 * 2),
        (-f.0 * 2, -f.1 * 2),
        (-s.0 - f.0 * 2, -s.1 - f.1 * 2),
        (-s.0 - f.0, -s.1 - f.1),
        (-s.0, -s.1),
        (-s.0 + f.0, -s.1 + f.1),
        (f.0, f.1),
        (s.0 + f.0, s.1 + f.1),
    ];
    let over = [(0, 0), (-f.0, -f.1)];
    let below = (pos.0, pos.1 - 1, pos.2);
    if kind(data, search.state(below)) != "bed" {
        let all: Vec<(i32, i32)> = around.iter().chain(&over).copied().collect();
        return search
            .first(pos, &all, true)
            .or_else(|| search.first(pos, &all, false));
    }
    // двухъярусная: сперва вокруг верхней и нижней, потом сверху
    search
        .first(pos, &around, true)
        .or_else(|| search.first(below, &around, true))
        .or_else(|| search.first(pos, &over, true))
        .or_else(|| search.first(pos, &around, false))
        .or_else(|| search.first(below, &around, false))
        .or_else(|| search.first(pos, &over, false))
}

/// Место у якоря возрождения в `pos`.
pub fn anchor_stand_up(data: &BlockData, view: &impl BlockView, pos: Pos) -> Option<[f64; 3]> {
    let search = Search { data, view };
    let around = |careful| {
        [0, -1, 1]
            .iter()
            .flat_map(|&y| AROUND.iter().map(move |&(x, z)| (x, y, z)))
            .chain([(0, 1, 0)])
            .find_map(|d| search.dismount(offset(pos, d), careful))
    };
    around(true).or_else(|| around(false))
}
