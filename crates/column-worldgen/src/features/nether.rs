//! Фичи Нижнего мира: светящийся камень, базальт, дельты, лозы, огромные грибы, лесная растительность.

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel, flag};
use super::predicate::BlockPredicate;
use super::providers::{IntProvider, next_int};
use super::state_provider::StateProvider;
use super::survival;
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Шесть направлений в порядке `Direction.values()`: вниз, вверх, север, юг, запад, восток.
const DIRECTIONS: [Pos; 6] = survival::DIRECTIONS;

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn block_of(data: &BlockData, name: &str) -> Result<u32> {
    data.reg
        .block_index(name)
        .ok_or_else(|| format!("нет блока {name}"))
}

fn is_block(level: &FeatureLevel, state: StateId, block: u32) -> bool {
    level.data.reg.block_index_of(state) == block
}

fn dist_manhattan(a: Pos, b: Pos) -> i32 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs()
}

/// `BlockPos.withinManhattan`: порядок обхода, включая зеркальные по z точки.
fn within_manhattan(origin: Pos, reach_x: i32, reach_y: i32, reach_z: i32) -> Vec<Pos> {
    let max_depth = reach_x + reach_y + reach_z;
    let mut out = Vec::new();
    let (mut depth, mut max_x, mut max_y, mut x, mut y) = (0i32, 0i32, 0i32, 0i32, 0i32);
    let mut z_mirror = false;
    let mut last = origin;
    loop {
        if z_mirror {
            z_mirror = false;
            out.push((last.0, last.1, origin.2 - (last.2 - origin.2)));
            continue;
        }
        let mut found = None;
        while found.is_none() {
            if y > max_y {
                x += 1;
                if x > max_x {
                    depth += 1;
                    if depth > max_depth {
                        return out;
                    }
                    max_x = reach_x.min(depth);
                    x = -max_x;
                }
                max_y = reach_y.min(depth - x.abs());
                y = -max_y;
            }
            let zz = depth - x.abs() - y.abs();
            if zz <= reach_z {
                z_mirror = zz != 0;
                found = Some((origin.0 + x, origin.1 + y, origin.2 + zz));
            }
            y += 1;
        }
        last = found.unwrap();
        out.push(last);
    }
}

/// `GlowstoneFeature`.
#[derive(Debug)]
pub struct GlowstoneBlob {
    glowstone: StateId,
    glowstone_block: u32,
    anchors: [u32; 3],
}

impl GlowstoneBlob {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            glowstone: data.state("minecraft:glowstone")?,
            glowstone_block: block_of(data, "minecraft:glowstone")?,
            anchors: [
                block_of(data, "minecraft:netherrack")?,
                block_of(data, "minecraft:basalt")?,
                block_of(data, "minecraft:blackstone")?,
            ],
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (x, y, z): Pos) -> bool {
        if !level.is_air(x, y, z) {
            return false;
        }
        let above = level.get(x, y + 1, z);
        if !self.anchors.iter().any(|b| is_block(level, above, *b)) {
            return false;
        }
        level.set(x, y, z, self.glowstone);
        for _ in 0..1500 {
            let dx = random.next_int_bounded(8) - random.next_int_bounded(8);
            let dy = -random.next_int_bounded(12);
            let dz = random.next_int_bounded(8) - random.next_int_bounded(8);
            let p = (x + dx, y + dy, z + dz);
            if !level.is_air(p.0, p.1, p.2) {
                continue;
            }
            let mut neighbours = 0;
            for d in DIRECTIONS {
                let s = level.get(p.0 + d.0, p.1 + d.1, p.2 + d.2);
                if is_block(level, s, self.glowstone_block) {
                    neighbours += 1;
                }
                if neighbours > 1 {
                    break;
                }
            }
            if neighbours == 1 {
                level.set(p.0, p.1, p.2, self.glowstone);
            }
        }
        true
    }
}

/// `BasaltPillarFeature`.
#[derive(Debug)]
pub struct BasaltPillar {
    basalt: StateId,
}

impl BasaltPillar {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            basalt: data.state("minecraft:basalt")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (x, y, z): Pos) -> bool {
        if !(level.is_air(x, y, z) && !level.is_air(x, y + 1, z)) {
            return false;
        }
        let (px, mut py, pz) = (x, y, z);
        let mut hang = [true; 4];
        // север, юг, запад, восток
        let sides: [Pos; 4] = [(0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
        while level.is_air(px, py, pz) {
            if level.is_outside_build_height(py) {
                return true;
            }
            level.set(px, py, pz, self.basalt);
            for (i, d) in sides.iter().enumerate() {
                hang[i] = hang[i] && self.place_hang_off(level, random, (px + d.0, py, pz + d.2));
            }
            py -= 1;
        }
        py += 1;
        for d in sides {
            if random.next_bool() {
                level.set(px + d.0, py, pz + d.2, self.basalt);
            }
        }
        py -= 1;
        for dx in -3i32..4 {
            for dz in -3i32..4 {
                let probability = dx.abs() * dz.abs();
                if random.next_int_bounded(10) < 10 - probability {
                    let (bx, mut by, bz) = (px + dx, py, pz + dz);
                    let mut max_drop = 3;
                    while level.is_air(bx, by - 1, bz) {
                        by -= 1;
                        max_drop -= 1;
                        if max_drop <= 0 {
                            break;
                        }
                    }
                    if !level.is_air(bx, by - 1, bz) {
                        level.set(bx, by, bz, self.basalt);
                    }
                }
            }
        }
        true
    }

    fn place_hang_off(&self, level: &mut FeatureLevel, random: &mut FRandom, p: Pos) -> bool {
        if random.next_int_bounded(10) != 0 {
            level.set(p.0, p.1, p.2, self.basalt);
            true
        } else {
            false
        }
    }
}

/// `BasaltColumnsFeature`.
#[derive(Debug)]
pub struct BasaltColumns {
    basalt: StateId,
    basalt_block: u32,
    lava_block: u32,
    cannot_place_on: Vec<u32>,
    height: IntProvider,
    reach: IntProvider,
}

impl BasaltColumns {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let mut cannot_place_on = Vec::new();
        for n in [
            "minecraft:lava",
            "minecraft:bedrock",
            "minecraft:magma_block",
            "minecraft:soul_sand",
            "minecraft:nether_bricks",
            "minecraft:nether_brick_fence",
            "minecraft:nether_brick_stairs",
            "minecraft:nether_wart",
            "minecraft:chest",
            "minecraft:spawner",
        ] {
            cannot_place_on.push(block_of(data, n)?);
        }
        Ok(Self {
            basalt: data.state("minecraft:basalt")?,
            basalt_block: block_of(data, "minecraft:basalt")?,
            lava_block: block_of(data, "minecraft:lava")?,
            cannot_place_on,
            height: IntProvider::parse(field(config, "height")?)?,
            reach: IntProvider::parse(field(config, "reach")?)?,
        })
    }

    fn is_air_or_lava_ocean(&self, level: &FeatureLevel, sea: i32, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        level.data.has(s, flag::AIR) || is_block(level, s, self.lava_block) && p.1 <= sea
    }

    fn cannot_place(&self, level: &FeatureLevel, s: StateId) -> bool {
        let b = level.data.reg.block_index_of(s);
        self.cannot_place_on.contains(&b)
    }

    fn can_place_at(&self, level: &FeatureLevel, sea: i32, p: Pos) -> bool {
        if !self.is_air_or_lava_ocean(level, sea, p) {
            return false;
        }
        let below = level.get(p.0, p.1 - 1, p.2);
        !level.data.has(below, flag::AIR) && !self.cannot_place(level, below)
    }

    fn find_surface(
        &self,
        level: &FeatureLevel,
        sea: i32,
        mut p: Pos,
        mut limit: i32,
    ) -> Option<Pos> {
        while p.1 > level.min_y() + 1 && limit > 0 {
            limit -= 1;
            if self.can_place_at(level, sea, p) {
                return Some(p);
            }
            p.1 -= 1;
        }
        None
    }

    fn find_air(&self, level: &FeatureLevel, mut p: Pos, mut limit: i32) -> Option<Pos> {
        while p.1 <= level.max_y() && limit > 0 {
            limit -= 1;
            let s = level.get(p.0, p.1, p.2);
            if self.cannot_place(level, s) {
                return None;
            }
            if level.data.has(s, flag::AIR) {
                return Some(p);
            }
            p.1 += 1;
        }
        None
    }

    fn place_column(
        &self,
        level: &mut FeatureLevel,
        sea: i32,
        origin: Pos,
        column_height: i32,
        reach: i32,
    ) -> bool {
        let mut placed_any = false;
        // `BlockPos.betweenClosed`: x быстрее всего, затем y, затем z.
        for z in origin.2 - reach..=origin.2 + reach {
            for x in origin.0 - reach..=origin.0 + reach {
                let pos = (x, origin.1, z);
                let step_limit = dist_manhattan(pos, origin);
                let column_pos = if self.is_air_or_lava_ocean(level, sea, pos) {
                    self.find_surface(level, sea, pos, step_limit)
                } else {
                    self.find_air(level, pos, step_limit)
                };
                let Some(column_pos) = column_pos else {
                    continue;
                };
                let mut blocks_y = column_height - step_limit / 2;
                let mut cursor = column_pos;
                while blocks_y >= 0 {
                    if self.is_air_or_lava_ocean(level, sea, cursor) {
                        level.set(cursor.0, cursor.1, cursor.2, self.basalt);
                        cursor.1 += 1;
                        placed_any = true;
                    } else {
                        let s = level.get(cursor.0, cursor.1, cursor.2);
                        if !is_block(level, s, self.basalt_block) {
                            break;
                        }
                        cursor.1 += 1;
                    }
                    blocks_y -= 1;
                }
            }
        }
        placed_any
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let sea = level.sea_level;
        if !self.can_place_at(level, sea, origin) {
            return false;
        }
        let column_height = self.height.sample(random);
        let clustered = random.next_float() < 0.9f32;
        let reach = column_height.min(if clustered { 5 } else { 8 });
        let count = if clustered { 50 } else { 15 };
        let mut placed = false;
        // `BlockPos.randomBetweenClosed`: x, y, z по очереди, лениво.
        for _ in 0..count {
            let x = origin.0 - reach + random.next_int_bounded(reach * 2 + 1);
            let y = origin.1 + random.next_int_bounded(1);
            let z = origin.2 - reach + random.next_int_bounded(reach * 2 + 1);
            let blocks_to_place = column_height - dist_manhattan((x, y, z), origin);
            if blocks_to_place >= 0 {
                let r = self.reach.sample(random);
                placed |= self.place_column(level, sea, (x, y, z), blocks_to_place, r);
            }
        }
        placed
    }
}

/// `ReplaceBlobsFeature` (`netherrack_replace_blobs`).
#[derive(Debug)]
pub struct ReplaceBlobs {
    target_block: u32,
    replace: StateId,
    radius: IntProvider,
}

impl ReplaceBlobs {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let target = data.state_json(field(config, "target")?)?;
        Ok(Self {
            target_block: data.reg.block_index_of(target),
            replace: data.state_json(field(config, "state")?)?,
            radius: IntProvider::parse(field(config, "radius")?)?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let mut cursor = (
            origin.0,
            origin.1.clamp(level.min_y() + 1, level.max_y()),
            origin.2,
        );
        let mut center = None;
        while cursor.1 > level.min_y() + 1 {
            let s = level.get(cursor.0, cursor.1, cursor.2);
            if is_block(level, s, self.target_block) {
                center = Some(cursor);
                break;
            }
            cursor.1 -= 1;
        }
        let Some(center) = center else {
            return false;
        };
        let rx = self.radius.sample(random);
        let ry = self.radius.sample(random);
        let rz = self.radius.sample(random);
        let max_radius = rx.max(ry.max(rz));
        let mut replaced = false;
        for p in within_manhattan(center, rx, ry, rz) {
            if dist_manhattan(p, center) > max_radius {
                break;
            }
            let s = level.get(p.0, p.1, p.2);
            if is_block(level, s, self.target_block) {
                level.set(p.0, p.1, p.2, self.replace);
                replaced = true;
            }
        }
        replaced
    }
}

/// `NetherForestVegetationFeature`.
#[derive(Debug)]
pub struct NetherForestVegetation {
    provider: StateProvider,
    spread_width: i32,
    spread_height: i32,
}

impl NetherForestVegetation {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let provider = StateProvider::parse(data, field(config, "state_provider")?)?;
        let mut states = Vec::new();
        provider.possible_states(&mut states);
        if let Some(bad) = states.iter().find(|s| !survival::is_supported(data, **s)) {
            return Err(format!(
                "canSurvive не разобран для {}",
                data.reg.block_of(*bad).name
            ));
        }
        Ok(Self {
            provider,
            spread_width: field(config, "spread_width")?
                .as_i64()
                .ok_or("spread_width")? as i32,
            spread_height: field(config, "spread_height")?
                .as_i64()
                .ok_or("spread_height")? as i32,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (x, y, z): Pos) -> bool {
        let below = level.get(x, y - 1, z);
        if !level.data.tag("minecraft:nylium").expect("тег nylium")[below as usize] {
            return false;
        }
        if !(y > level.min_y() && y < level.max_y()) {
            return false;
        }
        let (w, h) = (self.spread_width, self.spread_height);
        let mut placed = 0;
        for _ in 0..w * w {
            let dx = random.next_int_bounded(w) - random.next_int_bounded(w);
            let dy = random.next_int_bounded(h) - random.next_int_bounded(h);
            let dz = random.next_int_bounded(w) - random.next_int_bounded(w);
            let p = (x + dx, y + dy, z + dz);
            let state = self.provider.get(level, random, p);
            if level.is_air(p.0, p.1, p.2)
                && p.1 > level.min_y()
                && survival::can_survive(level, state, p.0, p.1, p.2)
            {
                level.set(p.0, p.1, p.2, state);
                placed += 1;
            }
        }
        placed > 0
    }
}

/// Лианы роста вниз и вверх: общие блоки.
#[derive(Debug)]
struct VineBlocks {
    weeping: StateId,
    weeping_plant: StateId,
    twisting: StateId,
    twisting_plant: StateId,
}

impl VineBlocks {
    fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            weeping: data.state("minecraft:weeping_vines")?,
            weeping_plant: data.state("minecraft:weeping_vines_plant")?,
            twisting: data.state("minecraft:twisting_vines")?,
            twisting_plant: data.state("minecraft:twisting_vines_plant")?,
        })
    }

    fn aged(level: &FeatureLevel, head: StateId, age: i32) -> StateId {
        level
            .data
            .reg
            .with_property(head, "age", &age.to_string())
            .expect("свойство age")
    }

    /// `WeepingVinesFeature.placeWeepingVinesColumn`: растет вниз от `pos`.
    fn weeping_column(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        mut pos: Pos,
        total_height: i32,
        min_age: i32,
        max_age: i32,
    ) {
        for height in 0..=total_height {
            if level.is_air(pos.0, pos.1, pos.2) {
                if height == total_height || !level.is_air(pos.0, pos.1 - 1, pos.2) {
                    let age = next_int(random, min_age, max_age);
                    let s = Self::aged(level, self.weeping, age);
                    level.set(pos.0, pos.1, pos.2, s);
                    break;
                }
                level.set(pos.0, pos.1, pos.2, self.weeping_plant);
            }
            pos.1 -= 1;
        }
    }

    /// `TwistingVinesFeature.placeWeepingVinesColumn`: растет вверх от `pos`.
    fn twisting_column(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        mut pos: Pos,
        total_height: i32,
        min_age: i32,
        max_age: i32,
    ) {
        for height in 1..=total_height {
            if level.is_air(pos.0, pos.1, pos.2) {
                if height == total_height || !level.is_air(pos.0, pos.1 + 1, pos.2) {
                    let age = next_int(random, min_age, max_age);
                    let s = Self::aged(level, self.twisting, age);
                    level.set(pos.0, pos.1, pos.2, s);
                    break;
                }
                level.set(pos.0, pos.1, pos.2, self.twisting_plant);
            }
            pos.1 += 1;
        }
    }
}

/// `WeepingVinesFeature`.
#[derive(Debug)]
pub struct WeepingVines {
    vines: VineBlocks,
    wart_block: StateId,
    wart_block_id: u32,
    netherrack: u32,
}

impl WeepingVines {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            vines: VineBlocks::new(data)?,
            wart_block: data.state("minecraft:nether_wart_block")?,
            wart_block_id: block_of(data, "minecraft:nether_wart_block")?,
            netherrack: block_of(data, "minecraft:netherrack")?,
        })
    }

    fn roof(&self, level: &FeatureLevel, s: StateId) -> bool {
        is_block(level, s, self.netherrack) || is_block(level, s, self.wart_block_id)
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (x, y, z): Pos) -> bool {
        if !level.is_air(x, y, z) {
            return false;
        }
        let above = level.get(x, y + 1, z);
        if !self.roof(level, above) {
            return false;
        }
        // placeRoofNetherWart
        level.set(x, y, z, self.wart_block);
        for _ in 0..200 {
            let dx = random.next_int_bounded(6) - random.next_int_bounded(6);
            let dy = random.next_int_bounded(2) - random.next_int_bounded(5);
            let dz = random.next_int_bounded(6) - random.next_int_bounded(6);
            let p = (x + dx, y + dy, z + dz);
            if level.is_air(p.0, p.1, p.2) {
                let mut neighbours = 0;
                for d in DIRECTIONS {
                    let s = level.get(p.0 + d.0, p.1 + d.1, p.2 + d.2);
                    if self.roof(level, s) {
                        neighbours += 1;
                    }
                    if neighbours > 1 {
                        break;
                    }
                }
                if neighbours == 1 {
                    level.set(p.0, p.1, p.2, self.wart_block);
                }
            }
        }
        // placeRoofWeepingVines
        for _ in 0..100 {
            let dx = random.next_int_bounded(8) - random.next_int_bounded(8);
            let dy = random.next_int_bounded(2) - random.next_int_bounded(7);
            let dz = random.next_int_bounded(8) - random.next_int_bounded(8);
            let p = (x + dx, y + dy, z + dz);
            if level.is_air(p.0, p.1, p.2) {
                let above = level.get(p.0, p.1 + 1, p.2);
                if self.roof(level, above) {
                    let mut vine_height = next_int(random, 1, 8);
                    if random.next_int_bounded(6) == 0 {
                        vine_height *= 2;
                    }
                    if random.next_int_bounded(5) == 0 {
                        vine_height = 1;
                    }
                    self.vines
                        .weeping_column(level, random, p, vine_height, 17, 25);
                }
            }
        }
        true
    }
}

/// `TwistingVinesFeature`.
#[derive(Debug)]
pub struct TwistingVines {
    vines: VineBlocks,
    below_ok: [u32; 3],
    spread_width: i32,
    spread_height: i32,
    max_height: i32,
}

impl TwistingVines {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let int = |k: &str| -> Result<i32> {
            field(config, k)?
                .as_i64()
                .map(|v| v as i32)
                .ok_or_else(|| format!("{k}: ожидалось число"))
        };
        Ok(Self {
            vines: VineBlocks::new(data)?,
            below_ok: [
                block_of(data, "minecraft:netherrack")?,
                block_of(data, "minecraft:warped_nylium")?,
                block_of(data, "minecraft:warped_wart_block")?,
            ],
            spread_width: int("spread_width")?,
            spread_height: int("spread_height")?,
            max_height: int("max_height")?,
        })
    }

    fn invalid(&self, level: &FeatureLevel, p: Pos) -> bool {
        if !level.is_air(p.0, p.1, p.2) {
            return true;
        }
        let below = level.get(p.0, p.1 - 1, p.2);
        !self.below_ok.iter().any(|b| is_block(level, below, *b))
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        if self.invalid(level, origin) {
            return false;
        }
        let (w, h) = (self.spread_width, self.spread_height);
        for _ in 0..w * w {
            let dx = next_int(random, -w, w);
            let dy = next_int(random, -h, h);
            let dz = next_int(random, -w, w);
            let mut p = (origin.0 + dx, origin.1 + dy, origin.2 + dz);
            // findFirstAirBlockAboveGround
            let found = loop {
                p.1 -= 1;
                if level.is_outside_build_height(p.1) {
                    break false;
                }
                if !level.is_air(p.0, p.1, p.2) {
                    p.1 += 1;
                    break true;
                }
            };
            if found && !self.invalid(level, p) {
                let mut vine_height = next_int(random, 1, self.max_height);
                if random.next_int_bounded(6) == 0 {
                    vine_height *= 2;
                }
                if random.next_int_bounded(5) == 0 {
                    vine_height = 1;
                }
                self.vines
                    .twisting_column(level, random, p, vine_height, 17, 25);
            }
        }
        true
    }
}

/// `DeltaFeature`.
#[derive(Debug)]
pub struct Delta {
    contents: StateId,
    contents_block: u32,
    rim: StateId,
    size: IntProvider,
    rim_size: IntProvider,
    cannot_replace: Vec<u32>,
}

impl Delta {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let contents = data.state_json(field(config, "contents")?)?;
        let mut cannot_replace = Vec::new();
        for n in [
            "minecraft:bedrock",
            "minecraft:nether_bricks",
            "minecraft:nether_brick_fence",
            "minecraft:nether_brick_stairs",
            "minecraft:nether_wart",
            "minecraft:chest",
            "minecraft:spawner",
        ] {
            cannot_replace.push(block_of(data, n)?);
        }
        Ok(Self {
            contents,
            contents_block: data.reg.block_index_of(contents),
            rim: data.state_json(field(config, "rim")?)?,
            size: IntProvider::parse(field(config, "size")?)?,
            rim_size: IntProvider::parse(field(config, "rim_size")?)?,
            cannot_replace,
        })
    }

    fn is_clear(&self, level: &FeatureLevel, p: Pos) -> bool {
        let s = level.get(p.0, p.1, p.2);
        if is_block(level, s, self.contents_block) {
            return false;
        }
        if self
            .cannot_replace
            .contains(&level.data.reg.block_index_of(s))
        {
            return false;
        }
        for (i, d) in DIRECTIONS.iter().enumerate() {
            let air = level.is_air(p.0 + d.0, p.1 + d.1, p.2 + d.2);
            let up = i == 1;
            if (air && !up) || (!air && up) {
                return false;
            }
        }
        true
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let mut any = false;
        let spawn_rim = random.next_double() < 0.9;
        let rim_x = if spawn_rim {
            self.rim_size.sample(random)
        } else {
            0
        };
        let rim_z = if spawn_rim {
            self.rim_size.sample(random)
        } else {
            0
        };
        let has_rim = spawn_rim && rim_x != 0 && rim_z != 0;
        let radius_x = self.size.sample(random);
        let radius_z = self.size.sample(random);
        let limit = radius_x.max(radius_z);
        for p in within_manhattan(origin, radius_x, 0, radius_z) {
            if dist_manhattan(p, origin) > limit {
                break;
            }
            if self.is_clear(level, p) {
                if has_rim {
                    any = true;
                    level.set(p.0, p.1, p.2, self.rim);
                }
                let q = (p.0 + rim_x, p.1, p.2 + rim_z);
                if self.is_clear(level, q) {
                    any = true;
                    level.set(q.0, q.1, q.2, self.contents);
                }
            }
        }
        any
    }
}

/// `HugeFungusFeature` (растущий в мире гриб; посаженный костной мукой не нужен).
#[derive(Debug)]
pub struct HugeFungus {
    valid_base: u32,
    stem: StateId,
    hat: StateId,
    hat_block: u32,
    decor: StateId,
    replaceable: BlockPredicate,
    vines: VineBlocks,
    wart_block: u32,
}

impl HugeFungus {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        if config
            .get("planted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err("huge_fungus: planted не поддержан".into());
        }
        let hat = data.state_json(field(config, "hat_state")?)?;
        Ok(Self {
            valid_base: data
                .reg
                .block_index_of(data.state_json(field(config, "valid_base_block")?)?),
            stem: data.state_json(field(config, "stem_state")?)?,
            hat,
            hat_block: data.reg.block_index_of(hat),
            decor: data.state_json(field(config, "decor_state")?)?,
            replaceable: BlockPredicate::parse(data, field(config, "replaceable_blocks")?)?,
            vines: VineBlocks::new(data)?,
            wart_block: block_of(data, "minecraft:nether_wart_block")?,
        })
    }

    fn is_replaceable(&self, level: &mut FeatureLevel, p: Pos, check_plants: bool) -> bool {
        let s = level.get(p.0, p.1, p.2);
        if level.data.has(s, flag::REPLACEABLE) {
            return true;
        }
        check_plants && self.replaceable.test(level, p.0, p.1, p.2)
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let below = level.get(origin.0, origin.1 - 1, origin.2);
        if !is_block(level, below, self.valid_base) {
            return false;
        }
        let mut total_height = next_int(random, 4, 13);
        if random.next_int_bounded(12) == 0 {
            total_height *= 2;
        }
        if origin.1 + total_height + 1 >= level.vert.height {
            return false;
        }
        let is_huge = random.next_float() < 0.06f32;
        let air = level.data.air;
        level.set(origin.0, origin.1, origin.2, air);
        self.place_stem(level, random, origin, total_height, is_huge);
        self.place_hat(level, random, origin, total_height, is_huge);
        true
    }

    fn place_stem(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        total_height: i32,
        is_huge: bool,
    ) {
        let radius = i32::from(is_huge);
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let corner = is_huge && dx.abs() == radius && dz.abs() == radius;
                for dy in 0..total_height {
                    let p = (origin.0 + dx, origin.1 + dy, origin.2 + dz);
                    if self.is_replaceable(level, p, true) {
                        if corner {
                            if random.next_float() < 0.1f32 {
                                level.set(p.0, p.1, p.2, self.stem);
                            }
                        } else {
                            level.set(p.0, p.1, p.2, self.stem);
                        }
                    }
                }
            }
        }
    }

    fn place_hat(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
        total_height: i32,
        is_huge: bool,
    ) {
        let place_vines = self.hat_block == self.wart_block;
        let hat_height = (random.next_int_bounded(1 + total_height / 3) + 5).min(total_height);
        let hat_start = total_height - hat_height;
        for dy in hat_start..=total_height {
            let mut radius = if dy < total_height - random.next_int_bounded(3) {
                2
            } else {
                1
            };
            if hat_height > 8 && dy < hat_start + 4 {
                radius = 3;
            }
            if is_huge {
                radius += 1;
            }
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let edge_x = dx == -radius || dx == radius;
                    let edge_z = dz == -radius || dz == radius;
                    let inside = !edge_x && !edge_z && dy != total_height;
                    let corner = edge_x && edge_z;
                    let hat_bottom = dy < hat_start + 3;
                    let p = (origin.0 + dx, origin.1 + dy, origin.2 + dz);
                    if !self.is_replaceable(level, p, false) {
                        continue;
                    }
                    if hat_bottom {
                        if !inside {
                            self.place_hat_drop(level, random, p, place_vines);
                        }
                    } else if inside {
                        self.place_hat_block(
                            level,
                            random,
                            p,
                            0.1,
                            0.2,
                            if place_vines { 0.1 } else { 0.0 },
                        );
                    } else if corner {
                        self.place_hat_block(
                            level,
                            random,
                            p,
                            0.01,
                            0.7,
                            if place_vines { 0.083 } else { 0.0 },
                        );
                    } else {
                        self.place_hat_block(
                            level,
                            random,
                            p,
                            5.0e-4,
                            0.98,
                            if place_vines { 0.07 } else { 0.0 },
                        );
                    }
                }
            }
        }
    }

    fn place_hat_block(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        p: Pos,
        decor: f32,
        hat: f32,
        vines: f32,
    ) {
        if random.next_float() < decor {
            level.set(p.0, p.1, p.2, self.decor);
        } else if random.next_float() < hat {
            level.set(p.0, p.1, p.2, self.hat);
            if random.next_float() < vines {
                self.try_place_vines(level, random, p);
            }
        }
    }

    fn place_hat_drop(&self, level: &mut FeatureLevel, random: &mut FRandom, p: Pos, vines: bool) {
        let below = level.get(p.0, p.1 - 1, p.2);
        if is_block(level, below, self.hat_block) {
            level.set(p.0, p.1, p.2, self.hat);
        } else if (random.next_float() as f64) < 0.15 {
            level.set(p.0, p.1, p.2, self.hat);
            if vines && random.next_int_bounded(11) == 0 {
                self.try_place_vines(level, random, p);
            }
        }
    }

    fn try_place_vines(&self, level: &mut FeatureLevel, random: &mut FRandom, hat: Pos) {
        let p = (hat.0, hat.1 - 1, hat.2);
        if level.is_air(p.0, p.1, p.2) {
            let mut goal = next_int(random, 1, 5);
            if random.next_int_bounded(7) == 0 {
                goal *= 2;
            }
            self.vines.weeping_column(level, random, p, goal, 23, 25);
        }
    }
}
