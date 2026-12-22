//! Небольшие фичи: лозы, каменные глыбы, снег и лед, колодец, бамбук, огромные грибы.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::climate::{self, Climate};
use super::level::{BlockData, FeatureLevel, Heightmap, flag};
use super::placement::PlaceShared;
use super::predicate::BlockPredicate;
use super::state_provider::StateProvider;
use super::survival;
use crate::blocks::StateId;
use crate::data::{Result, full_id};
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn state(data: &BlockData, text: &str) -> Result<StateId> {
    data.state(text)
}

/// `VinesFeature`: лоза на первой подходящей грани (вверх, север, юг, запад, восток).
#[derive(Debug)]
pub struct Vines {
    vine: StateId,
}

impl Vines {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            vine: state(data, "minecraft:vine")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, (x, y, z): Pos) -> bool {
        if !level.is_air(x, y, z) {
            return false;
        }
        let faces: [(&str, Pos); 5] = [
            ("up", (0, 1, 0)),
            ("north", (0, 0, -1)),
            ("south", (0, 0, 1)),
            ("west", (-1, 0, 0)),
            ("east", (1, 0, 0)),
        ];
        for (name, d) in faces {
            if survival::vine_acceptable(level, (x + d.0, y + d.1, z + d.2), d) {
                let s = level
                    .data
                    .reg
                    .with_property(self.vine, name, "true")
                    .unwrap();
                level.set(x, y, z, s);
                return true;
            }
        }
        false
    }
}

/// `BlockBlobFeature` (камни в лесу).
#[derive(Debug)]
pub struct BlockBlob {
    state: StateId,
    can_place_on: BlockPredicate,
}

impl BlockBlob {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            state: data.state_json(field(config, "state")?)?,
            can_place_on: BlockPredicate::parse(data, field(config, "can_place_on")?)?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let (mut x, mut y, mut z) = origin;
        let min_y = level.min_y();
        while y > min_y + 3 && !self.can_place_on.test(level, x, y - 1, z) {
            y -= 1;
        }
        if y <= min_y + 3 {
            return false;
        }
        for _ in 0..3 {
            let xr = random.next_int_bounded(2);
            let yr = random.next_int_bounded(2);
            let zr = random.next_int_bounded(2);
            let tr = (xr + yr + zr) as f32 * 0.333f32 + 0.5f32;
            let limit = (tr * tr) as f64;
            for bx in x - xr..=x + xr {
                for by in y - yr..=y + yr {
                    for bz in z - zr..=z + zr {
                        let d = (bx - x) as i64 * (bx - x) as i64
                            + (by - y) as i64 * (by - y) as i64
                            + (bz - z) as i64 * (bz - z) as i64;
                        if d as f64 <= limit {
                            level.set(bx, by, bz, self.state);
                        }
                    }
                }
            }
            x += -1 + random.next_int_bounded(2);
            y -= random.next_int_bounded(2);
            z += -1 + random.next_int_bounded(2);
        }
        true
    }
}

/// `SnowAndFreezeFeature`: лед на воде и снег сверху для чанка.
#[derive(Debug)]
pub struct FreezeTopLayer {
    ice: StateId,
    snow: StateId,
}

impl FreezeTopLayer {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            ice: state(data, "minecraft:ice")?,
            snow: state(data, "minecraft:snow")?,
        })
    }

    pub fn place(&self, shared: &PlaceShared, level: &mut FeatureLevel, origin: Pos) -> bool {
        for dx in 0..16 {
            for dz in 0..16 {
                let (x, z) = (origin.0 + dx, origin.2 + dz);
                let y = level.height(Heightmap::MotionBlocking, x, z);
                let top = (x, y, z);
                let below = (x, y - 1, z);
                let biome = level.biome(x, y, z);
                let climate: Climate = *shared
                    .climates
                    .get(full_id(biome).as_str())
                    .unwrap_or_else(|| panic!("нет климата биома {biome}"));
                if climate::should_freeze(shared, &climate, level, below, false) {
                    level.set(below.0, below.1, below.2, self.ice);
                }
                if climate::should_snow(shared, &climate, level, top) {
                    level.set(x, y, z, self.snow);
                    let below_state = level.get(below.0, below.1, below.2);
                    if level.data.reg.has_property(below_state, "snowy") {
                        let s = level
                            .data
                            .reg
                            .with_property(below_state, "snowy", "true")
                            .unwrap();
                        level.set(below.0, below.1, below.2, s);
                    }
                }
            }
        }
        true
    }
}

/// `DesertWellFeature`.
#[derive(Debug)]
pub struct DesertWell {
    sand: StateId,
    sandstone: StateId,
    slab: StateId,
    water: StateId,
    suspicious: StateId,
}

impl DesertWell {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            sand: state(data, "minecraft:sand")?,
            sandstone: state(data, "minecraft:sandstone")?,
            slab: state(data, "minecraft:sandstone_slab")?,
            water: state(data, "minecraft:water")?,
            suspicious: state(data, "minecraft:suspicious_sand")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let (ox, mut oy, oz) = origin;
        oy += 1;
        let min_y = level.min_y();
        while level.is_air(ox, oy, oz) && oy > min_y + 2 {
            oy -= 1;
        }
        if level.get(ox, oy, oz) != self.sand {
            return false;
        }
        for dx in -2..=2 {
            for dz in -2..=2 {
                if level.is_air(ox + dx, oy - 1, oz + dz) && level.is_air(ox + dx, oy - 2, oz + dz)
                {
                    return false;
                }
            }
        }
        for dy in -2..=0 {
            for dx in -2..=2 {
                for dz in -2..=2 {
                    level.set(ox + dx, oy + dy, oz + dz, self.sandstone);
                }
            }
        }
        let horizontal = [(0, -1), (1, 0), (0, 1), (-1, 0)];
        level.set(ox, oy, oz, self.water);
        for (dx, dz) in horizontal {
            level.set(ox + dx, oy, oz + dz, self.water);
        }
        level.set(ox, oy - 1, oz, self.sand);
        for (dx, dz) in horizontal {
            level.set(ox + dx, oy - 1, oz + dz, self.sand);
        }
        for dx in -2..=2i32 {
            for dz in -2..=2i32 {
                if dx.abs() == 2 || dz.abs() == 2 {
                    level.set(ox + dx, oy + 1, oz + dz, self.sandstone);
                }
            }
        }
        for (dx, dz) in [(2, 0), (-2, 0), (0, 2), (0, -2)] {
            level.set(ox + dx, oy + 1, oz + dz, self.slab);
        }
        for dx in -1..=1 {
            for dz in -1..=1 {
                let s = if dx == 0 && dz == 0 {
                    self.sandstone
                } else {
                    self.slab
                };
                level.set(ox + dx, oy + 4, oz + dz, s);
            }
        }
        for dy in 1..=3 {
            for (dx, dz) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
                level.set(ox + dx, oy + dy, oz + dz, self.sandstone);
            }
        }
        // Центр воды и ее соседи: восток, юг, запад, север (порядок `List.of`).
        let water_positions = [(0, 0), (1, 0), (0, 1), (-1, 0), (0, -1)];
        for depth in 1..=2 {
            let (dx, dz) =
                water_positions[random.next_int_bounded(water_positions.len() as i32) as usize];
            level.set(ox + dx, oy - depth, oz + dz, self.suspicious);
        }
        true
    }
}

/// `BambooFeature`.
#[derive(Debug)]
pub struct Bamboo {
    probability: f32,
    trunk: StateId,
    final_large: StateId,
    top_large: StateId,
    top_small: StateId,
    podzol: StateId,
    default_bamboo: StateId,
    replaceable: Arc<Vec<bool>>,
}

impl Bamboo {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let reg = &data.reg;
        let bamboo = reg.default_state("minecraft:bamboo").ok_or("нет bamboo")?;
        let set = |s: StateId, p: &str, v: &str| reg.with_property(s, p, v).ok_or("свойство");
        let trunk = set(
            set(set(bamboo, "age", "1")?, "leaves", "none")?,
            "stage",
            "0",
        )?;
        Ok(Self {
            probability: field(config, "probability")?
                .as_f64()
                .ok_or("probability")? as f32,
            trunk,
            final_large: set(set(trunk, "leaves", "large")?, "stage", "1")?,
            top_large: set(trunk, "leaves", "large")?,
            top_small: set(trunk, "leaves", "small")?,
            podzol: state(data, "minecraft:podzol")?,
            default_bamboo: bamboo,
            replaceable: data.tag("minecraft:beneath_bamboo_podzol_replaceable")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let (ox, oy, oz) = origin;
        if !level.is_air(ox, oy, oz) {
            return false;
        }
        if survival::can_survive(level, self.default_bamboo, ox, oy, oz) {
            let height = random.next_int_bounded(12) + 5;
            if random.next_float() < self.probability {
                let r = random.next_int_bounded(4) + 1;
                for xx in ox - r..=ox + r {
                    for zz in oz - r..=oz + r {
                        let (xd, zd) = (xx - ox, zz - oz);
                        if xd * xd + zd * zd <= r * r {
                            let py = level.height(Heightmap::WorldSurface, xx, zz) - 1;
                            if self.replaceable[level.get(xx, py, zz) as usize] {
                                level.set(xx, py, zz, self.podzol);
                            }
                        }
                    }
                }
            }
            let mut y = oy;
            let mut i = 0;
            while i < height && level.is_air(ox, y, oz) {
                level.set(ox, y, oz, self.trunk);
                y += 1;
                i += 1;
            }
            if y - oy >= 3 {
                level.set(ox, y, oz, self.final_large);
                level.set(ox, y - 1, oz, self.top_large);
                level.set(ox, y - 2, oz, self.top_small);
            }
        }
        true
    }
}

/// `HugeRedMushroomFeature` и `HugeBrownMushroomFeature`.
#[derive(Debug)]
pub struct HugeMushroom {
    red: bool,
    can_place_on: BlockPredicate,
    cap: StateProvider,
    stem: StateProvider,
    radius: i32,
    replaceable: Arc<Vec<bool>>,
    leaves: Arc<Vec<bool>>,
}

impl HugeMushroom {
    pub fn parse(data: &BlockData, config: &Value, red: bool) -> Result<Self> {
        Ok(Self {
            red,
            can_place_on: BlockPredicate::parse(data, field(config, "can_place_on")?)?,
            cap: StateProvider::parse(data, field(config, "cap_provider")?)?,
            stem: StateProvider::parse(data, field(config, "stem_provider")?)?,
            radius: match config.get("foliage_radius") {
                Some(v) => v.as_i64().ok_or("foliage_radius")? as i32,
                None => 2,
            },
            replaceable: data.tag("minecraft:replaceable_by_mushrooms")?,
            leaves: data.tag("minecraft:leaves")?,
        })
    }

    /// `getTreeRadiusForHeight` (проверка места зовет его с `treeHeight = -1`).
    fn radius_for_height(&self, tree_height: i32, yo: i32) -> i32 {
        if self.red {
            if (yo < tree_height && yo >= tree_height - 3) || yo == tree_height {
                self.radius
            } else {
                0
            }
        } else if yo <= 3 {
            0
        } else {
            self.radius
        }
    }

    fn place_block(&self, level: &mut FeatureLevel, p: Pos, s: StateId) {
        let cur = level.get(p.0, p.1, p.2);
        if level.data.has(cur, flag::AIR) || self.replaceable[cur as usize] {
            level.set(p.0, p.1, p.2, s);
        }
    }

    fn valid(&self, level: &mut FeatureLevel, origin: Pos, tree_height: i32) -> bool {
        let y = origin.1;
        if !(y > level.min_y() && y + tree_height < level.max_y()) {
            return false;
        }
        if !self.can_place_on.test(level, origin.0, y - 1, origin.2) {
            return false;
        }
        for dy in 0..=tree_height {
            let r = self.radius_for_height(-1, dy);
            for dx in -r..=r {
                for dz in -r..=r {
                    let s = level.get(origin.0 + dx, y + dy, origin.2 + dz);
                    if !level.data.has(s, flag::AIR) && !self.leaves[s as usize] {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn with_flags(level: &FeatureLevel, mut s: StateId, props: &[(&str, bool)]) -> StateId {
        for (name, v) in props {
            s = level
                .data
                .reg
                .with_property(s, name, if *v { "true" } else { "false" })
                .unwrap_or(s);
        }
        s
    }

    fn cap_brown(&self, level: &mut FeatureLevel, random: &mut FRandom, o: Pos, th: i32) {
        let r = self.radius;
        for dx in -r..=r {
            for dz in -r..=r {
                let (min_x, max_x, min_z, max_z) = (dx == -r, dx == r, dz == -r, dz == r);
                let (x_edge, z_edge) = (min_x || max_x, min_z || max_z);
                if !x_edge || !z_edge {
                    let west = min_x || z_edge && dx == 1 - r;
                    let east = max_x || z_edge && dx == r - 1;
                    let north = min_z || x_edge && dz == 1 - r;
                    let south = max_z || x_edge && dz == r - 1;
                    let mut s = self.cap.get(level, random, o);
                    if level.data.reg.has_property(s, "west")
                        && level.data.reg.has_property(s, "east")
                        && level.data.reg.has_property(s, "north")
                        && level.data.reg.has_property(s, "south")
                    {
                        s = Self::with_flags(
                            level,
                            s,
                            &[
                                ("west", west),
                                ("east", east),
                                ("north", north),
                                ("south", south),
                            ],
                        );
                    }
                    self.place_block(level, (o.0 + dx, o.1 + th, o.2 + dz), s);
                }
            }
        }
    }

    fn cap_red(&self, level: &mut FeatureLevel, random: &mut FRandom, o: Pos, th: i32) {
        for dy in th - 3..=th {
            let r = if dy < th {
                self.radius
            } else {
                self.radius - 1
            };
            let center = self.radius - 2;
            for dx in -r..=r {
                for dz in -r..=r {
                    let (min_x, max_x, min_z, max_z) = (dx == -r, dx == r, dz == -r, dz == r);
                    let (x_edge, z_edge) = (min_x || max_x, min_z || max_z);
                    if dy >= th || x_edge != z_edge {
                        let mut s = self.cap.get(level, random, o);
                        let reg = &level.data.reg;
                        if ["west", "east", "north", "south", "up"]
                            .iter()
                            .all(|p| reg.has_property(s, p))
                        {
                            s = Self::with_flags(
                                level,
                                s,
                                &[
                                    ("up", dy >= th - 1),
                                    ("west", dx < -center),
                                    ("east", dx > center),
                                    ("north", dz < -center),
                                    ("south", dz > center),
                                ],
                            );
                        }
                        self.place_block(level, (o.0 + dx, o.1 + dy, o.2 + dz), s);
                    }
                }
            }
        }
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let mut th = random.next_int_bounded(3) + 4;
        if random.next_int_bounded(12) == 0 {
            th *= 2;
        }
        if !self.valid(level, origin, th) {
            return false;
        }
        if self.red {
            self.cap_red(level, random, origin, th);
        } else {
            self.cap_brown(level, random, origin, th);
        }
        for dy in 0..th {
            let s = self.stem.get(level, random, origin);
            self.place_block(level, (origin.0, origin.1 + dy, origin.2), s);
        }
        true
    }
}

/// `BlockPileFeature`: куча блоков (сено, арбузы, лед) вокруг точки.
#[derive(Debug)]
pub struct BlockPile {
    state: StateProvider,
}

impl BlockPile {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        Ok(Self {
            state: StateProvider::parse(data, field(config, "state_provider")?)?,
        })
    }

    fn try_place(&self, level: &mut FeatureLevel, random: &mut FRandom, p: Pos) {
        if !level.data.has(level.get(p.0, p.1, p.2), flag::AIR) {
            return;
        }
        let below = level.get(p.0, p.1 - 1, p.2);
        let ok = if level.data.reg.name(below) == "minecraft:dirt_path" {
            random.next_bool()
        } else {
            level.data.has(below, flag::STURDY_UP)
        };
        if ok {
            let s = self.state.get(level, random, p);
            level.set(p.0, p.1, p.2, s);
        }
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        if origin.1 < level.min_y() + 5 {
            return false;
        }
        let xr = 2 + random.next_int_bounded(2);
        let zr = 2 + random.next_int_bounded(2);
        // `BlockPos.betweenClosed`: x быстрее всего, затем y, затем z.
        for z in origin.2 - zr..=origin.2 + zr {
            for y in origin.1..=origin.1 + 1 {
                for x in origin.0 - xr..=origin.0 + xr {
                    let (xd, zd) = (origin.0 - x, origin.2 - z);
                    let dist = (xd * xd + zd * zd) as f32;
                    let a = random.next_float();
                    let b = random.next_float();
                    if dist <= a * 10.0 - b * 6.0 {
                        self.try_place(level, random, (x, y, z));
                    } else if random.next_float() < 0.031 {
                        self.try_place(level, random, (x, y, z));
                    }
                }
            }
        }
        true
    }
}
