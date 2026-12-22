//! Карверы: пещеры и каньоны Overworld (`specs/carvers.md`).
//!
//! Порядок вызовов ГСЧ и округления повторяют ваниль: результат зависит от каждого
//! `nextFloat`, поэтому код идет строго в порядке этих вызовов.

use std::collections::HashMap;

use serde_json::Value;

use crate::biome_source::MultiNoiseBiomes;
use crate::data::{DataDir, Result, full_id};
use crate::jmath::{floor, mth_cos, mth_sin};
use crate::noise_chunk::{BlockId, BlockStates, NoiseChunk, WorldNoise};
use crate::random::{LegacyRandom, Random, WorldgenRandom};
use crate::surface::{Run, resolve_anchor};

#[derive(Debug, Clone, Copy)]
enum FloatProvider {
    Constant(f32),
    Uniform { min: f32, max: f32 },
    Trapezoid { min: f32, max: f32, plateau: f32 },
}

impl FloatProvider {
    fn parse(v: &Value) -> Result<Self> {
        if let Some(n) = v.as_f64() {
            return Ok(Self::Constant(n as f32));
        }
        let num = |k: &str| {
            v.get(k)
                .and_then(Value::as_f64)
                .map(|n| n as f32)
                .ok_or_else(|| format!("нет поля {k}"))
        };
        match v.get("type").and_then(Value::as_str) {
            Some("minecraft:uniform") => Ok(Self::Uniform {
                min: num("min_inclusive")?,
                max: num("max_exclusive")?,
            }),
            Some("minecraft:trapezoid") => Ok(Self::Trapezoid {
                min: num("min")?,
                max: num("max")?,
                plateau: num("plateau")?,
            }),
            Some("minecraft:constant") => Ok(Self::Constant(num("value")?)),
            other => Err(format!("неизвестный float provider {other:?}")),
        }
    }

    fn sample<R: Random>(&self, random: &mut R) -> f32 {
        match *self {
            Self::Constant(c) => c,
            Self::Uniform { min, max } => random.next_float() * (max - min) + min,
            Self::Trapezoid { min, max, plateau } => {
                let range = max - min;
                let plateau_start = (range - plateau) / 2.0;
                let plateau_end = range - plateau_start;
                min + random.next_float() * plateau_end + random.next_float() * plateau_start
            }
        }
    }
}

/// Общие поля настроек карвера.
struct Common {
    probability: f32,
    lava_level: i32,
    min_y: i32,
    max_y: i32,
    /// По номеру состояния: можно ли заменить блок.
    table: Vec<bool>,
}

struct CaveConfig {
    /// `NetherWorldCarver`: свои границы, толщина, вертикальный масштаб и заполнение.
    nether: bool,
    common: Common,
    y_scale: FloatProvider,
    floor_level: FloatProvider,
    horizontal_radius_multiplier: FloatProvider,
    vertical_radius_multiplier: FloatProvider,
}

struct CanyonConfig {
    common: Common,
    y_scale: FloatProvider,
    vertical_rotation: FloatProvider,
    distance_factor: FloatProvider,
    thickness: FloatProvider,
    horizontal_radius_factor: FloatProvider,
    vertical_radius_default_factor: f32,
    vertical_radius_center_factor: f32,
    width_smoothness: i32,
}

enum Carver {
    Cave(CaveConfig),
    Canyon(CanyonConfig),
}

/// Все карверы мира и их привязка к биомам.
pub struct Carvers {
    carvers: HashMap<String, Carver>,
    biome_carvers: HashMap<&'static str, Vec<String>>,
    seed: i64,
    min_gen_y: i32,
    gen_depth: i32,
    lava: BlockId,
    cave_air: BlockId,
    grass: BlockId,
    mycelium: BlockId,
    dirt: BlockId,
}

fn common(
    data: &DataDir,
    states: &BlockStates,
    cfg: &Value,
    min_y: i32,
    height: i32,
) -> Result<Common> {
    let probability = cfg
        .get("probability")
        .and_then(Value::as_f64)
        .ok_or("нет probability")? as f32;
    let lava_level = resolve_anchor(
        cfg.get("lava_level").ok_or("нет lava_level")?,
        min_y,
        height,
    )?;
    let y = cfg.get("y").ok_or("нет y")?;
    if y.get("type").and_then(Value::as_str) != Some("minecraft:uniform") {
        return Err("карвер: поддержан только uniform для y".into());
    }
    let lo = resolve_anchor(
        y.get("min_inclusive").ok_or("нет min_inclusive")?,
        min_y,
        height,
    )?;
    let hi = resolve_anchor(
        y.get("max_inclusive").ok_or("нет max_inclusive")?,
        min_y,
        height,
    )?;
    let tag = cfg
        .get("replaceable")
        .and_then(Value::as_str)
        .ok_or("нет replaceable")?;
    let replaceable = match tag.strip_prefix('#') {
        Some(t) => data.block_tag(t)?,
        None => std::iter::once(full_id(tag)).collect(),
    };
    let table = (0..states.len())
        .map(|i| replaceable.contains(states.name(i as BlockId)))
        .collect();
    Ok(Common {
        probability,
        lava_level,
        min_y: lo,
        max_y: hi,
        table,
    })
}

impl Carvers {
    pub fn new(
        data: &DataDir,
        world: &mut WorldNoise,
        seed: i64,
        biomes: &MultiNoiseBiomes,
    ) -> Result<Self> {
        let min_y = world.settings.min_y;
        let height = world.settings.height;
        let mut carvers = HashMap::new();
        let mut biome_carvers: HashMap<&'static str, Vec<String>> = HashMap::new();
        for (_, name) in biomes.list().values() {
            if biome_carvers.contains_key(name) {
                continue;
            }
            let b = data.worldgen("biome", &full_id(name))?;
            let list: Vec<String> = match b.get("carvers") {
                None => Vec::new(),
                Some(Value::String(s)) => vec![full_id(s)],
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(full_id)
                            .ok_or_else(|| "carvers: ожидалась строка".to_string())
                    })
                    .collect::<Result<_>>()?,
                Some(_) => return Err("carvers: неизвестный формат".into()),
            };
            for id in &list {
                if carvers.contains_key(id) {
                    continue;
                }
                let json = data.worldgen("configured_carver", id)?;
                let cfg = json.get("config").ok_or("нет config")?;
                let kind = json.get("type").and_then(Value::as_str).unwrap_or("");
                let carver = match kind {
                    "minecraft:cave" | "minecraft:nether_cave" => Carver::Cave(CaveConfig {
                        nether: kind == "minecraft:nether_cave",
                        common: common(data, &world.states, cfg, min_y, height)?,
                        y_scale: FloatProvider::parse(cfg.get("yScale").ok_or("нет yScale")?)?,
                        floor_level: FloatProvider::parse(
                            cfg.get("floor_level").ok_or("нет floor_level")?,
                        )?,
                        horizontal_radius_multiplier: FloatProvider::parse(
                            cfg.get("horizontal_radius_multiplier")
                                .ok_or("нет horizontal_radius_multiplier")?,
                        )?,
                        vertical_radius_multiplier: FloatProvider::parse(
                            cfg.get("vertical_radius_multiplier")
                                .ok_or("нет vertical_radius_multiplier")?,
                        )?,
                    }),
                    "minecraft:canyon" => {
                        let shape = cfg.get("shape").ok_or("нет shape")?;
                        let f = |k: &str| -> Result<FloatProvider> {
                            FloatProvider::parse(
                                shape.get(k).ok_or_else(|| format!("нет shape.{k}"))?,
                            )
                        };
                        let n = |k: &str| -> Result<f64> {
                            shape
                                .get(k)
                                .and_then(Value::as_f64)
                                .ok_or_else(|| format!("нет shape.{k}"))
                        };
                        Carver::Canyon(CanyonConfig {
                            common: common(data, &world.states, cfg, min_y, height)?,
                            y_scale: FloatProvider::parse(cfg.get("yScale").ok_or("нет yScale")?)?,
                            vertical_rotation: FloatProvider::parse(
                                cfg.get("vertical_rotation")
                                    .ok_or("нет vertical_rotation")?,
                            )?,
                            distance_factor: f("distance_factor")?,
                            thickness: f("thickness")?,
                            horizontal_radius_factor: f("horizontal_radius_factor")?,
                            vertical_radius_default_factor: n("vertical_radius_default_factor")?
                                as f32,
                            vertical_radius_center_factor: n("vertical_radius_center_factor")?
                                as f32,
                            width_smoothness: n("width_smoothness")? as i32,
                        })
                    }
                    other => return Err(format!("карвер {other} не поддержан")),
                };
                carvers.insert(id.clone(), carver);
            }
            biome_carvers.insert(*name, list);
        }
        let s = &mut world.states;
        Ok(Self {
            carvers,
            biome_carvers,
            seed,
            min_gen_y: min_y,
            gen_depth: height,
            lava: s.lava,
            cave_air: s.intern("minecraft:cave_air"),
            grass: s.intern("minecraft:grass_block"),
            mycelium: s.intern("minecraft:mycelium"),
            dirt: s.intern("minecraft:dirt"),
        })
    }

    fn replaceable_table<'c>(&self, carver: &'c Carver) -> &'c [bool] {
        match carver {
            Carver::Cave(c) => &c.common.table,
            Carver::Canyon(c) => &c.common.table,
        }
    }

    /// Применяет все карверы к чанку (после стадии surface).
    pub fn carve_chunk(
        &self,
        world: &WorldNoise,
        surface: &crate::surface::SurfaceWorld,
        biomes: &MultiNoiseBiomes,
        chunk_x: i32,
        chunk_z: i32,
        blocks: &mut [BlockId],
    ) -> Vec<u32> {
        let lookup = surface.biome_lookup(world, biomes);
        let mut run = Run::new(surface, world, lookup, chunk_x, chunk_z, blocks);
        let mut aquifer = NoiseChunk::new(world, chunk_x, chunk_z);
        let mut mask = Mask::new(self.gen_depth, self.min_gen_y);
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        for dx in -8..=8 {
            for dz in -8..=8 {
                let (sx, sz) = (chunk_x + dx, chunk_z + dz);
                let biome = run.noise_biome((sx * 16) >> 2, 0, (sz * 16) >> 2);
                let Some(list) = self.biome_carvers.get(biome) else {
                    continue;
                };
                for (index, id) in list.iter().enumerate() {
                    let carver = &self.carvers[id];
                    random.set_large_feature_seed(self.seed.wrapping_add(index as i64), sx, sz);
                    let probability = match carver {
                        Carver::Cave(c) => c.common.probability,
                        Carver::Canyon(c) => c.common.probability,
                    };
                    if random.next_float() <= probability {
                        let mut w = Work {
                            cx: chunk_x,
                            cz: chunk_z,
                            carvers: self,
                            run: &mut run,
                            aquifer: &mut aquifer,
                            mask: &mut mask,
                            replaceable: self.replaceable_table(carver),
                            nether: matches!(carver, Carver::Cave(c) if c.nether),
                            lava_level: match carver {
                                Carver::Cave(c) => c.common.lava_level,
                                Carver::Canyon(c) => c.common.lava_level,
                            },
                        };
                        match carver {
                            Carver::Cave(c) => w.carve_cave(c, &mut random, sx, sz),
                            Carver::Canyon(c) => w.carve_canyon(c, &mut random, sx, sz),
                        }
                    }
                }
            }
        }
        run.marks
    }
}

/// Маска вырезанных блоков чанка (`CarvingMask`).
struct Mask {
    bits: Vec<u64>,
    min_y: i32,
}

impl Mask {
    fn new(height: i32, min_y: i32) -> Self {
        Self {
            bits: vec![0; (256 * height as usize).div_ceil(64)],
            min_y,
        }
    }

    fn index(&self, x: i32, y: i32, z: i32) -> usize {
        ((x & 15) | ((z & 15) << 4) | ((y - self.min_y) << 8)) as usize
    }

    fn get(&self, x: i32, y: i32, z: i32) -> bool {
        let i = self.index(x, y, z);
        self.bits[i >> 6] >> (i & 63) & 1 != 0
    }

    fn set(&mut self, x: i32, y: i32, z: i32) {
        let i = self.index(x, y, z);
        self.bits[i >> 6] |= 1 << (i & 63);
    }
}

#[derive(Clone, Copy)]
enum Skip<'a> {
    Cave { floor_level: f64 },
    Canyon { width_factors: &'a [f32] },
}

struct Work<'a, 'b> {
    cx: i32,
    cz: i32,
    carvers: &'a Carvers,
    run: &'a mut Run<'b>,
    aquifer: &'a mut NoiseChunk<'b>,
    mask: &'a mut Mask,
    replaceable: &'a [bool],
    lava_level: i32,
    /// Заполнение `NetherWorldCarver`: лава у дна, иначе пещерный воздух.
    nether: bool,
}

fn can_reach(
    chunk_x: i32,
    chunk_z: i32,
    x: f64,
    z: f64,
    step: i32,
    total: i32,
    thickness: f32,
) -> bool {
    let x_mid = (chunk_x * 16 + 8) as f64;
    let z_mid = (chunk_z * 16 + 8) as f64;
    let xd = x - x_mid;
    let zd = z - z_mid;
    let remaining = (total - step) as f64;
    let rr = (thickness + 2.0f32 + 16.0f32) as f64;
    xd * xd + zd * zd - remaining * remaining <= rr * rr
}

const PI_F: f32 = std::f32::consts::PI;

impl Work<'_, '_> {
    fn carve_ellipsoid(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        horizontal_radius: f64,
        vertical_radius: f64,
        skip: Skip,
    ) -> bool {
        let c = self.carvers;
        let center_x = (self.cx * 16 + 8) as f64;
        let center_z = (self.cz * 16 + 8) as f64;
        let max_delta = 16.0 + horizontal_radius * 2.0;
        if (x - center_x).abs() > max_delta || (z - center_z).abs() > max_delta {
            return false;
        }
        let chunk_min_x = self.cx * 16;
        let chunk_min_z = self.cz * 16;
        let min_x_index = (floor(x - horizontal_radius) - chunk_min_x - 1).max(0);
        let max_x_index = (floor(x + horizontal_radius) - chunk_min_x).min(15);
        let min_y = (floor(y - vertical_radius) - 1).max(c.min_gen_y + 1);
        let max_y = (floor(y + vertical_radius) + 1).min(c.min_gen_y + c.gen_depth - 1 - 7);
        let min_z_index = (floor(z - horizontal_radius) - chunk_min_z - 1).max(0);
        let max_z_index = (floor(z + horizontal_radius) - chunk_min_z).min(15);
        let mut carved = false;
        for x_index in min_x_index..=max_x_index {
            let world_x = chunk_min_x + x_index;
            let xd = (world_x as f64 + 0.5 - x) / horizontal_radius;
            for z_index in min_z_index..=max_z_index {
                let world_z = chunk_min_z + z_index;
                let zd = (world_z as f64 + 0.5 - z) / horizontal_radius;
                if xd * xd + zd * zd >= 1.0 {
                    continue;
                }
                let mut has_grass = false;
                let mut world_y = max_y;
                while world_y > min_y {
                    let yd = (world_y as f64 - 0.5 - y) / vertical_radius;
                    let skipped = match skip {
                        Skip::Cave { floor_level } => {
                            if yd <= floor_level {
                                true
                            } else {
                                xd * xd + yd * yd + zd * zd >= 1.0
                            }
                        }
                        Skip::Canyon { width_factors } => {
                            let y_index = (world_y - c.min_gen_y) as usize;
                            (xd * xd + zd * zd) * width_factors[y_index - 1] as f64 + yd * yd / 6.0
                                >= 1.0
                        }
                    };
                    if !skipped && !self.mask.get(x_index, world_y, z_index) {
                        self.mask.set(x_index, world_y, z_index);
                        carved |= self.carve_block(world_x, world_y, world_z, &mut has_grass);
                    }
                    world_y -= 1;
                }
            }
        }
        carved
    }

    fn carve_block(&mut self, x: i32, y: i32, z: i32, has_grass: &mut bool) -> bool {
        let c = self.carvers;
        let state = self.run.get_block(x, y, z);
        if self.nether {
            if !self
                .replaceable
                .get(state as usize)
                .copied()
                .unwrap_or(false)
            {
                return false;
            }
            let new_state = if y <= c.min_gen_y + 31 {
                c.lava
            } else {
                c.cave_air
            };
            self.run.set_block(x, y, z, new_state);
            return true;
        }
        if state == c.grass || state == c.mycelium {
            *has_grass = true;
        }
        if !self
            .replaceable
            .get(state as usize)
            .copied()
            .unwrap_or(false)
        {
            return false;
        }
        let carved = if y <= self.lava_level {
            Some(c.lava)
        } else {
            self.aquifer.carve_substance(x, y, z)
        };
        let Some(new_state) = carved else {
            return false;
        };
        self.run.set_block(x, y, z, new_state);
        // Ваниль спрашивает водоносный слой и тогда, когда лаву дал уровень лавы: там остается
        // ответ прошлого блока.
        if self.aquifer.schedules_fluid_update() && self.run.is_fluid(new_state) {
            self.run.mark(x, y, z);
        }
        if *has_grass && self.run.get_block(x, y - 1, z) == c.dirt {
            let under_fluid = self.run.is_fluid(new_state);
            if let Some(top) = self.run.top_material(x, y - 1, z, under_fluid) {
                self.run.set_block(x, y - 1, z, top);
                if self.run.is_fluid(top) {
                    self.run.mark(x, y - 1, z);
                }
            }
        }
        true
    }

    fn sample_y(&self, cfg: &Common, random: &mut impl Random) -> i32 {
        if cfg.min_y > cfg.max_y {
            cfg.min_y
        } else {
            random.next_int_bounded(cfg.max_y - cfg.min_y + 1) + cfg.min_y
        }
    }

    // пещеры

    fn carve_cave(
        &mut self,
        cfg: &CaveConfig,
        random: &mut WorldgenRandom<LegacyRandom>,
        sx: i32,
        sz: i32,
    ) {
        let max_distance = (4 * 2 - 1) * 16;
        let a = random.next_int_bounded(if cfg.nether { 10 } else { 15 });
        let b = random.next_int_bounded(a + 1);
        let cave_count = random.next_int_bounded(b + 1);
        for _ in 0..cave_count {
            let x = (sx * 16 + random.next_int_bounded(16)) as f64;
            let y = self.sample_y(&cfg.common, random) as f64;
            let z = (sz * 16 + random.next_int_bounded(16)) as f64;
            let horizontal_radius_multiplier =
                cfg.horizontal_radius_multiplier.sample(random) as f64;
            let vertical_radius_multiplier = cfg.vertical_radius_multiplier.sample(random) as f64;
            let floor_level = cfg.floor_level.sample(random) as f64;
            let skip = Skip::Cave { floor_level };
            let mut tunnels = 1;
            if random.next_int_bounded(4) == 0 {
                let y_scale = cfg.y_scale.sample(random) as f64;
                let thickness = 1.0f32 + random.next_float() * 6.0f32;
                // createRoom
                let horizontal_radius = 1.5 + (mth_sin((PI_F / 2.0) as f64) * thickness) as f64;
                let vertical_radius = horizontal_radius * y_scale;
                self.carve_ellipsoid(x + 1.0, y, z, horizontal_radius, vertical_radius, skip);
                tunnels += random.next_int_bounded(4);
            }
            for _ in 0..tunnels {
                let horizontal_rotation = random.next_float() * (PI_F * 2.0);
                let vertical_rotation = (random.next_float() - 0.5f32) / 4.0f32;
                let mut thickness = random.next_float() * 2.0f32 + random.next_float();
                if cfg.nether {
                    thickness *= 2.0f32;
                } else if random.next_int_bounded(10) == 0 {
                    thickness *= random.next_float() * random.next_float() * 3.0f32 + 1.0f32;
                }
                let distance = max_distance - random.next_int_bounded(max_distance / 4);
                let seed = random.next_long();
                self.create_tunnel(
                    seed,
                    (x, y, z),
                    horizontal_radius_multiplier,
                    vertical_radius_multiplier,
                    thickness,
                    horizontal_rotation,
                    vertical_rotation,
                    0,
                    distance,
                    if cfg.nether { 5.0 } else { 1.0 },
                    skip,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_tunnel(
        &mut self,
        tunnel_seed: i64,
        (mut x, mut y, mut z): (f64, f64, f64),
        horizontal_radius_multiplier: f64,
        vertical_radius_multiplier: f64,
        thickness: f32,
        mut horizontal_rotation: f32,
        mut vertical_rotation: f32,
        step: i32,
        dist: i32,
        y_scale: f64,
        skip: Skip,
    ) {
        let mut random = LegacyRandom::new(tunnel_seed);
        let split_point = random.next_int_bounded(dist / 2) + dist / 4;
        let steep = random.next_int_bounded(6) == 0;
        let mut y_rota = 0.0f32;
        let mut x_rota = 0.0f32;
        let mut current_step = step;
        while current_step < dist {
            let horizontal_radius = 1.5
                + (mth_sin((PI_F * current_step as f32 / dist as f32) as f64) * thickness) as f64;
            let vertical_radius = horizontal_radius * y_scale;
            let cos_x = mth_cos(vertical_rotation as f64);
            x += (mth_cos(horizontal_rotation as f64) * cos_x) as f64;
            y += mth_sin(vertical_rotation as f64) as f64;
            z += (mth_sin(horizontal_rotation as f64) * cos_x) as f64;
            vertical_rotation *= if steep { 0.92f32 } else { 0.7f32 };
            vertical_rotation += x_rota * 0.1f32;
            horizontal_rotation += y_rota * 0.1f32;
            x_rota *= 0.9f32;
            y_rota *= 0.75f32;
            x_rota += (random.next_float() - random.next_float()) * random.next_float() * 2.0f32;
            y_rota += (random.next_float() - random.next_float()) * random.next_float() * 4.0f32;
            if current_step == split_point && thickness > 1.0f32 {
                let s1 = random.next_long();
                let t1 = random.next_float() * 0.5f32 + 0.5f32;
                self.create_tunnel(
                    s1,
                    (x, y, z),
                    horizontal_radius_multiplier,
                    vertical_radius_multiplier,
                    t1,
                    horizontal_rotation - PI_F / 2.0,
                    vertical_rotation / 3.0f32,
                    current_step,
                    dist,
                    1.0,
                    skip,
                );
                let s2 = random.next_long();
                let t2 = random.next_float() * 0.5f32 + 0.5f32;
                self.create_tunnel(
                    s2,
                    (x, y, z),
                    horizontal_radius_multiplier,
                    vertical_radius_multiplier,
                    t2,
                    horizontal_rotation + PI_F / 2.0,
                    vertical_rotation / 3.0f32,
                    current_step,
                    dist,
                    1.0,
                    skip,
                );
                return;
            }
            if random.next_int_bounded(4) != 0 {
                if !can_reach(self.cx, self.cz, x, z, current_step, dist, thickness) {
                    return;
                }
                self.carve_ellipsoid(
                    x,
                    y,
                    z,
                    horizontal_radius * horizontal_radius_multiplier,
                    vertical_radius * vertical_radius_multiplier,
                    skip,
                );
            }
            current_step += 1;
        }
    }

    // каньоны

    fn carve_canyon(
        &mut self,
        cfg: &CanyonConfig,
        random: &mut WorldgenRandom<LegacyRandom>,
        sx: i32,
        sz: i32,
    ) {
        let max_distance = (4 * 2 - 1) * 16;
        let x = (sx * 16 + random.next_int_bounded(16)) as f64;
        let y = self.sample_y(&cfg.common, random) as f64;
        let z = (sz * 16 + random.next_int_bounded(16)) as f64;
        let horizontal_rotation = random.next_float() * (PI_F * 2.0);
        let vertical_rotation = cfg.vertical_rotation.sample(random);
        let y_scale = cfg.y_scale.sample(random) as f64;
        let thickness = cfg.thickness.sample(random);
        let distance = (max_distance as f32 * cfg.distance_factor.sample(random)) as i32;
        let seed = random.next_long();
        self.do_carve_canyon(
            cfg,
            seed,
            (x, y, z),
            thickness,
            horizontal_rotation,
            vertical_rotation,
            distance,
            y_scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn do_carve_canyon(
        &mut self,
        cfg: &CanyonConfig,
        tunnel_seed: i64,
        (mut x, mut y, mut z): (f64, f64, f64),
        thickness: f32,
        mut horizontal_rotation: f32,
        mut vertical_rotation: f32,
        distance: i32,
        y_scale: f64,
    ) {
        let mut random = LegacyRandom::new(tunnel_seed);
        // initWidthFactors
        let depth = self.carvers.gen_depth as usize;
        let mut width_factors = vec![0f32; depth];
        let mut width_factor = 1.0f32;
        for (i, w) in width_factors.iter_mut().enumerate() {
            if i == 0 || random.next_int_bounded(cfg.width_smoothness) == 0 {
                width_factor = 1.0f32 + random.next_float() * random.next_float();
            }
            *w = width_factor * width_factor;
        }
        let mut y_rota = 0.0f32;
        let mut x_rota = 0.0f32;
        for current_step in 0..distance {
            let mut horizontal_radius = 1.5
                + (mth_sin((current_step as f32 * PI_F / distance as f32) as f64) * thickness)
                    as f64;
            let vertical_radius0 = horizontal_radius * y_scale;
            horizontal_radius *= cfg.horizontal_radius_factor.sample(&mut random) as f64;
            // updateVerticalRadius
            let vertical_multiplier =
                1.0f32 - (0.5f32 - current_step as f32 / distance as f32).abs() * 2.0f32;
            let factor = cfg.vertical_radius_default_factor
                + cfg.vertical_radius_center_factor * vertical_multiplier;
            let vertical_radius = factor as f64
                * vertical_radius0
                * (random.next_float() * (1.0f32 - 0.75f32) + 0.75f32) as f64;
            let xc = mth_cos(vertical_rotation as f64);
            let xs = mth_sin(vertical_rotation as f64);
            x += (mth_cos(horizontal_rotation as f64) * xc) as f64;
            y += xs as f64;
            z += (mth_sin(horizontal_rotation as f64) * xc) as f64;
            vertical_rotation *= 0.7f32;
            vertical_rotation += x_rota * 0.05f32;
            horizontal_rotation += y_rota * 0.05f32;
            x_rota *= 0.8f32;
            y_rota *= 0.5f32;
            x_rota += (random.next_float() - random.next_float()) * random.next_float() * 2.0f32;
            y_rota += (random.next_float() - random.next_float()) * random.next_float() * 4.0f32;
            if random.next_int_bounded(4) != 0 {
                if !can_reach(self.cx, self.cz, x, z, current_step, distance, thickness) {
                    return;
                }
                self.carve_ellipsoid(
                    x,
                    y,
                    z,
                    horizontal_radius,
                    vertical_radius,
                    Skip::Canyon {
                        width_factors: &width_factors,
                    },
                );
            }
        }
    }
}
