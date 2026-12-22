//! Инструменты `StructurePiece` для частей, строящихся кодом: ящики блоков, колонки, сундуки.
//!
//! Координаты частей локальные: `getWorldX/Y/Z` переводят их по ориентации и рамке части.

use super::bbox::{BoundingBox, Dir};
use super::piece::Piece;
use super::place::create_chest;
use crate::blocks::StateId;
use crate::features::FRandom;
use crate::features::level::{BlockView, FeatureLevel, Heightmap};
use crate::features::template::{Mirror, Rotation, mirror_state, rotate_state, set_block};
use crate::fluid::Fluid;
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Вид части в момент постановки: рамка, ориентация и производные зеркало/поворот.
#[derive(Clone, Copy)]
pub struct Frame {
    pub bbox: BoundingBox,
    pub orientation: Option<Dir>,
    pub mirror: Mirror,
    pub rotation: Rotation,
}

impl Frame {
    /// `setOrientation`: зеркало и поворот по направлению.
    pub fn new(bbox: BoundingBox, orientation: Option<Dir>) -> Self {
        let (mirror, rotation) = match orientation {
            Some(Dir::South) => (Mirror::LeftRight, Rotation::None),
            Some(Dir::West) => (Mirror::LeftRight, Rotation::Clockwise90),
            Some(Dir::East) => (Mirror::None, Rotation::Clockwise90),
            _ => (Mirror::None, Rotation::None),
        };
        Self {
            bbox,
            orientation,
            mirror,
            rotation,
        }
    }

    pub fn of(piece: &Piece) -> Self {
        Self::new(piece.bbox, piece.orientation)
    }

    pub fn world_x(&self, x: i32, z: i32) -> i32 {
        match self.orientation {
            Some(Dir::West) => self.bbox.max_x - z,
            Some(Dir::East) => self.bbox.min_x + z,
            Some(_) => self.bbox.min_x + x,
            None => x,
        }
    }

    pub fn world_y(&self, y: i32) -> i32 {
        if self.orientation.is_none() {
            y
        } else {
            y + self.bbox.min_y
        }
    }

    pub fn world_z(&self, x: i32, z: i32) -> i32 {
        match self.orientation {
            Some(Dir::North) => self.bbox.max_z - z,
            Some(Dir::South) => self.bbox.min_z + z,
            Some(Dir::West | Dir::East) => self.bbox.min_z + x,
            _ => z,
        }
    }

    pub fn world_pos(&self, x: i32, y: i32, z: i32) -> Pos {
        (self.world_x(x, z), self.world_y(y), self.world_z(x, z))
    }
}

/// Блоки, чья форма перепроверяется после генерации (`SHAPE_CHECK_BLOCKS`).
fn shape_check(name: &str) -> bool {
    matches!(
        name,
        "minecraft:nether_brick_fence"
            | "minecraft:torch"
            | "minecraft:wall_torch"
            | "minecraft:oak_fence"
            | "minecraft:spruce_fence"
            | "minecraft:dark_oak_fence"
            | "minecraft:pale_oak_fence"
            | "minecraft:acacia_fence"
            | "minecraft:birch_fence"
            | "minecraft:jungle_fence"
            | "minecraft:ladder"
            | "minecraft:iron_bars"
    )
}

/// Рабочий набор: уровень, рамка чанка и вид части.
pub struct Toolkit<'a, 'l> {
    pub level: &'a mut FeatureLevel<'l>,
    pub chunk_bb: &'a BoundingBox,
    pub frame: Frame,
    /// `canBeReplaced`: индексы блоков, которые `placeBlock` не перезаписывает.
    pub blocked: Vec<u32>,
}

impl<'a, 'l> Toolkit<'a, 'l> {
    pub fn new(level: &'a mut FeatureLevel<'l>, chunk_bb: &'a BoundingBox, frame: Frame) -> Self {
        Self {
            level,
            chunk_bb,
            frame,
            blocked: Vec::new(),
        }
    }

    pub fn state(&self, text: &str) -> StateId {
        self.level
            .data
            .state(text)
            .unwrap_or_else(|e| panic!("состояние {text}: {e}"))
    }

    pub fn air(&self) -> StateId {
        0
    }

    pub fn world_pos(&self, x: i32, y: i32, z: i32) -> Pos {
        self.frame.world_pos(x, y, z)
    }

    /// `placeBlock`: ставит блок с зеркалом и поворотом, если позиция в рамке чанка.
    pub fn place_block(&mut self, state: StateId, x: i32, y: i32, z: i32) {
        let pos = self.world_pos(x, y, z);
        if !self.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
            return;
        }
        let data = self.level.data;
        if !self.blocked.is_empty() {
            let current = self.level.get(pos.0, pos.1, pos.2);
            if self.blocked.contains(&data.reg.block_index_of(current)) {
                return;
            }
        }
        let mut state = state;
        if self.frame.mirror != Mirror::None {
            state = mirror_state(data, state, self.frame.mirror);
        }
        if self.frame.rotation != Rotation::None {
            state = rotate_state(data, state, self.frame.rotation);
        }
        set_block(self.level, pos, state, 2);
        // жидкость в клетке получает тик: после генерации она растечется
        if let Some(f) = Fluid::of(data, self.level.get(pos.0, pos.1, pos.2)) {
            BlockView::schedule_fluid_tick(self.level, pos.0, pos.1, pos.2, f.kind(), 0);
        }
        if shape_check(data.reg.name(state)) {
            self.level.mark_for_post_processing(pos.0, pos.1, pos.2);
        }
    }

    /// `getBlock`: воздух вне рамки чанка.
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> StateId {
        let pos = self.world_pos(x, y, z);
        if !self.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
            return 0;
        }
        self.level.get(pos.0, pos.1, pos.2)
    }

    fn is_air_at(&self, x: i32, y: i32, z: i32) -> bool {
        let s = self.get_block(x, y, z);
        self.level.data.is_air_state(s)
    }

    /// `isInterior`.
    pub fn is_interior(&mut self, x: i32, y: i32, z: i32) -> bool {
        let pos = self.world_pos(x, y + 1, z);
        if !self.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
            return false;
        }
        pos.1 < self.level.height(Heightmap::OceanFloorWg, pos.0, pos.2)
    }

    pub fn generate_air_box(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        let air = self.air();
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    self.place_block(air, x, y, z);
                }
            }
        }
    }

    /// `generateBox(edge, fill, skipAir)`.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_box(
        &mut self,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
        edge: StateId,
        fill: StateId,
        skip_air: bool,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if !skip_air || !self.is_air_at(x, y, z) {
                        let inner = y != y0 && y != y1 && x != x0 && x != x1 && z != z0 && z != z1;
                        self.place_block(if inner { fill } else { edge }, x, y, z);
                    }
                }
            }
        }
    }

    /// `generateBox(..., selector)`: блок выбирает замыкание `(ГСЧ, x, y, z, край)`.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_box_with(
        &mut self,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
        skip_air: bool,
        random: &mut FRandom,
        selector: &mut dyn FnMut(&mut FRandom, i32, i32, i32, bool) -> StateId,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if !skip_air || !self.is_air_at(x, y, z) {
                        let edge = y == y0 || y == y1 || x == x0 || x == x1 || z == z0 || z == z1;
                        let s = selector(random, x, y, z, edge);
                        self.place_block(s, x, y, z);
                    }
                }
            }
        }
    }

    /// `generateMaybeBox`.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_maybe_box(
        &mut self,
        random: &mut FRandom,
        probability: f32,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
        edge: StateId,
        fill: StateId,
        skip_air: bool,
        has_to_be_inside: bool,
    ) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if !(random.next_float() > probability)
                        && (!skip_air || !self.is_air_at(x, y, z))
                        && (!has_to_be_inside || self.is_interior(x, y, z))
                    {
                        let inner = y != y0 && y != y1 && x != x0 && x != x1 && z != z0 && z != z1;
                        self.place_block(if inner { fill } else { edge }, x, y, z);
                    }
                }
            }
        }
    }

    /// `maybeGenerateBlock`.
    pub fn maybe_generate_block(
        &mut self,
        random: &mut FRandom,
        probability: f32,
        x: i32,
        y: i32,
        z: i32,
        state: StateId,
    ) {
        if random.next_float() < probability {
            self.place_block(state, x, y, z);
        }
    }

    /// `generateUpperHalfSphere`.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_upper_half_sphere(
        &mut self,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
        fill: StateId,
        skip_air: bool,
    ) {
        let (dx, dy, dz) = (
            (x1 - x0 + 1) as f32,
            (y1 - y0 + 1) as f32,
            (z1 - z0 + 1) as f32,
        );
        let cx = x0 as f32 + dx / 2.0;
        let cz = z0 as f32 + dz / 2.0;
        for y in y0..=y1 {
            let ny = (y - y0) as f32 / dy;
            for x in x0..=x1 {
                let nx = (x as f32 - cx) / (dx * 0.5);
                for z in z0..=z1 {
                    let nz = (z as f32 - cz) / (dz * 0.5);
                    if (!skip_air || !self.is_air_at(x, y, z))
                        && nx * nx + ny * ny + nz * nz <= 1.05
                    {
                        self.place_block(fill, x, y, z);
                    }
                }
            }
        }
    }

    /// `isReplaceableByStructures`.
    pub fn replaceable(&self, state: StateId) -> bool {
        let data = self.level.data;
        data.is_air_state(state)
            || matches!(
                data.reg.name(state),
                "minecraft:water"
                    | "minecraft:lava"
                    | "minecraft:bubble_column"
                    | "minecraft:glow_lichen"
                    | "minecraft:seagrass"
                    | "minecraft:tall_seagrass"
            )
    }

    /// `fillColumnDown`.
    pub fn fill_column_down(&mut self, state: StateId, x: i32, start_y: i32, z: i32) {
        let (px, mut py, pz) = self.world_pos(x, start_y, z);
        if !self.chunk_bb.is_inside(px, py, pz) {
            return;
        }
        while self.replaceable(self.level.get(px, py, pz)) && py > self.level.min_y() + 1 {
            set_block(self.level, (px, py, pz), state, 2);
            py -= 1;
        }
    }

    /// `createChest(level, chunkBB, random, x, y, z, lootTable)`.
    pub fn create_chest(
        &mut self,
        random: &mut FRandom,
        x: i32,
        y: i32,
        z: i32,
        loot_table: &str,
    ) -> bool {
        let pos = self.world_pos(x, y, z);
        create_chest(self.level, self.chunk_bb, random, pos, loot_table)
    }

    /// `createDispenser`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_dispenser(
        &mut self,
        random: &mut FRandom,
        x: i32,
        y: i32,
        z: i32,
        facing: &str,
        loot_table: &str,
    ) -> bool {
        let pos = self.world_pos(x, y, z);
        if !self.chunk_bb.is_inside(pos.0, pos.1, pos.2)
            || self
                .level
                .data
                .reg
                .name(self.level.get(pos.0, pos.1, pos.2))
                == "minecraft:dispenser"
        {
            return false;
        }
        let state = self.state(&format!("minecraft:dispenser[facing={facing}]"));
        self.place_block(state, x, y, z);
        self.level
            .set_loot_table(pos, loot_table, random.next_long());
        true
    }
}
