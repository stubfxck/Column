//! Стадия surface: правила поверхности, глина бесплодных земель, айсберги (`specs/surface.md`).
//!
//! Правила читаются из `surface_rule` настроек шума. Условия чистые, поэтому ленивые
//! кэши ванили здесь нужны только ради скорости: результат от них не зависит.

use std::collections::HashMap;

use serde_json::Value;

use crate::biome_source::{BiomeLookup, ClimateSampler, MultiNoiseBiomes};
use crate::data::{DataDir, Result, full_id};
use crate::density::read_noise_def;
use crate::jmath::{self, floor};
use crate::noise::NormalNoise;
use crate::noise_chunk::{AnyRandom, BlockId, BlockStates, Factory, WorldNoise};
use crate::random::LegacyRandom;
use crate::simplex::PerlinSimplexNoise;

// ---------------------------------------------------------------------------
// Правила
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Cond {
    /// Имена и маска по номерам биомов (заполняется после разбора, `SurfaceWorld::new`).
    Biome(Vec<String>, u128),
    Noise {
        index: usize,
        min: f64,
        max: f64,
        is_3d: bool,
    },
    Gradient {
        factory: usize,
        true_at_and_below: i32,
        false_at_and_above: i32,
    },
    YAbove {
        anchor: i32,
        multiplier: i32,
        add_stone_depth: bool,
    },
    Water {
        offset: i32,
        multiplier: i32,
        add_stone_depth: bool,
    },
    StoneDepth {
        offset: i32,
        add_surface_depth: bool,
        secondary_range: i32,
        ceiling: bool,
    },
    Temperature,
    Steep,
    Hole,
    AbovePreliminarySurface,
    Not(Box<Cond>),
}

#[derive(Debug)]
enum Rule {
    Block(BlockId),
    Sequence(Vec<Rule>),
    Test(Cond, Box<Rule>),
    Bandlands,
}

struct Parser<'a> {
    data: &'a DataDir,
    states: &'a mut BlockStates,
    root: &'a Factory,
    min_y: i32,
    height: i32,
    noise_ids: HashMap<String, usize>,
    noises: Vec<NormalNoise>,
    factory_ids: HashMap<String, usize>,
    factories: Vec<Factory>,
}

fn str_field<'v>(v: &'v Value, key: &str) -> Result<&'v str> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("нет строкового поля `{key}`"))
}

fn int_field(v: &Value, key: &str) -> Result<i32> {
    v.get(key)
        .and_then(Value::as_i64)
        .map(|i| i as i32)
        .ok_or_else(|| format!("нет целого поля `{key}`"))
}

fn f64_field(v: &Value, key: &str) -> Result<f64> {
    v.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("нет числового поля `{key}`"))
}

fn bool_field(v: &Value, key: &str) -> Result<bool> {
    v.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("нет логического поля `{key}`"))
}

impl Parser<'_> {
    fn anchor(&self, v: &Value) -> Result<i32> {
        resolve_anchor(v, self.min_y, self.height)
    }

    fn noise_index(&mut self, name: &str) -> Result<usize> {
        let name = full_id(name);
        if let Some(&i) = self.noise_ids.get(&name) {
            return Ok(i);
        }
        let def = read_noise_def(self.data, &name)?;
        let noise = self
            .root
            .create_noise(&def.id, def.first_octave, &def.amplitudes);
        self.noises.push(noise);
        self.noise_ids.insert(name, self.noises.len() - 1);
        Ok(self.noises.len() - 1)
    }

    fn factory_index(&mut self, name: &str) -> usize {
        let name = full_id(name);
        if let Some(&i) = self.factory_ids.get(&name) {
            return i;
        }
        let f = self.root.named(&name).fork_positional();
        self.factories.push(f);
        self.factory_ids.insert(name, self.factories.len() - 1);
        self.factories.len() - 1
    }

    fn cond(&mut self, v: &Value) -> Result<Cond> {
        let kind = str_field(v, "type")?;
        Ok(match kind.trim_start_matches("minecraft:") {
            "biome" => {
                let b = v.get("biome_is").ok_or("нет biome_is")?;
                let names: Vec<&str> = match b {
                    Value::String(s) => vec![s.as_str()],
                    Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                    _ => return Err("biome_is: неизвестный формат".into()),
                };
                if names.iter().any(|n| n.starts_with('#')) {
                    return Err("теги биомов в правилах не поддержаны".into());
                }
                Cond::Biome(
                    names
                        .iter()
                        .map(|n| n.trim_start_matches("minecraft:").to_string())
                        .collect(),
                    0,
                )
            }
            "noise_threshold" => Cond::Noise {
                index: self.noise_index(str_field(v, "noise")?)?,
                min: f64_field(v, "min_threshold")?,
                max: f64_field(v, "max_threshold")?,
                is_3d: v.get("is_3d").and_then(Value::as_bool).unwrap_or(false),
            },
            "vertical_gradient" => Cond::Gradient {
                factory: self.factory_index(str_field(v, "random_name")?),
                true_at_and_below: self
                    .anchor(v.get("true_at_and_below").ok_or("нет true_at_and_below")?)?,
                false_at_and_above: self.anchor(
                    v.get("false_at_and_above")
                        .ok_or("нет false_at_and_above")?,
                )?,
            },
            "y_above" => Cond::YAbove {
                anchor: self.anchor(v.get("anchor").ok_or("нет anchor")?)?,
                multiplier: int_field(v, "surface_depth_multiplier")?,
                add_stone_depth: bool_field(v, "add_stone_depth")?,
            },
            "water" => Cond::Water {
                offset: int_field(v, "offset")?,
                multiplier: int_field(v, "surface_depth_multiplier")?,
                add_stone_depth: bool_field(v, "add_stone_depth")?,
            },
            "stone_depth" => Cond::StoneDepth {
                offset: int_field(v, "offset")?,
                add_surface_depth: bool_field(v, "add_surface_depth")?,
                secondary_range: int_field(v, "secondary_depth_range")?,
                ceiling: match str_field(v, "surface_type")? {
                    "ceiling" => true,
                    "floor" => false,
                    other => return Err(format!("surface_type: {other}")),
                },
            },
            "temperature" => Cond::Temperature,
            "steep" => Cond::Steep,
            "hole" => Cond::Hole,
            "above_preliminary_surface" => Cond::AbovePreliminarySurface,
            "not" => Cond::Not(Box::new(self.cond(v.get("invert").ok_or("нет invert")?)?)),
            other => return Err(format!("неизвестное условие поверхности {other}")),
        })
    }

    fn rule(&mut self, v: &Value) -> Result<Rule> {
        let kind = str_field(v, "type")?;
        Ok(match kind.trim_start_matches("minecraft:") {
            "block" => {
                let name = v
                    .get("result_state")
                    .and_then(|s| s.get("Name"))
                    .and_then(Value::as_str)
                    .ok_or("нет result_state.Name")?;
                Rule::Block(self.states.intern(name))
            }
            "sequence" => {
                let items = v
                    .get("sequence")
                    .and_then(Value::as_array)
                    .ok_or("нет sequence")?;
                if items.is_empty() {
                    return Err("пустая sequence".into());
                }
                Rule::Sequence(items.iter().map(|r| self.rule(r)).collect::<Result<_>>()?)
            }
            "condition" => {
                let cond = self.cond(v.get("if_true").ok_or("нет if_true")?)?;
                let then = self.rule(v.get("then_run").ok_or("нет then_run")?)?;
                Rule::Test(cond, Box::new(then))
            }
            "bandlands" => Rule::Bandlands,
            other => return Err(format!("неизвестное правило поверхности {other}")),
        })
    }
}

// ---------------------------------------------------------------------------
// Мир поверхности
// ---------------------------------------------------------------------------

struct BiomeTemperature {
    base: f32,
    frozen: bool,
}

/// Всё, что нужно стадии surface для одного мира и зерна.
pub struct SurfaceWorld {
    seed: i64,
    rule: Rule,
    noises: Vec<NormalNoise>,
    gradients: Vec<Factory>,
    noise_random: Factory,
    surface: NormalNoise,
    surface_secondary: NormalNoise,
    clay_bands_offset: NormalNoise,
    badlands_pillar: NormalNoise,
    badlands_pillar_roof: NormalNoise,
    badlands_surface: NormalNoise,
    iceberg_pillar: NormalNoise,
    iceberg_pillar_roof: NormalNoise,
    iceberg_surface: NormalNoise,
    clay_bands: Vec<BlockId>,
    temperatures: HashMap<&'static str, BiomeTemperature>,
    /// Номер биома (0..128) по листу таблицы параметров; пусто, если быстрый путь выключен.
    leaf_ids: Vec<u8>,
    temperature_noise: PerlinSimplexNoise,
    frozen_temperature_noise: PerlinSimplexNoise,
    biome_info_noise: PerlinSimplexNoise,
    snow_block: BlockId,
    packed_ice: BlockId,
    water: BlockId,
    default_block: BlockId,
    air: BlockId,
    sea_level: i32,
    min_y: i32,
    height: i32,
    use_legacy_random: bool,
}

/// Заполняет маски условий `biome` по номерам биомов.
fn assign_masks(rule: &mut Rule, ids: &HashMap<&'static str, u8>) {
    fn cond(c: &mut Cond, ids: &HashMap<&'static str, u8>) {
        match c {
            Cond::Biome(names, mask) => {
                *mask = 0;
                for n in names.iter() {
                    if let Some(&i) = ids.get(n.as_str()) {
                        *mask |= 1u128 << i;
                    }
                }
            }
            Cond::Not(inner) => cond(inner, ids),
            _ => {}
        }
    }
    match rule {
        Rule::Sequence(rules) => rules.iter_mut().for_each(|r| assign_masks(r, ids)),
        Rule::Test(c, then) => {
            cond(c, ids);
            assign_masks(then, ids);
        }
        _ => {}
    }
}

fn make_bands(random: &mut AnyRandom, bands: &mut [BlockId], base_width: i32, state: BlockId) {
    let count = random.next_int_between_inclusive(6, 15);
    for _ in 0..count {
        let width = base_width + random.next_int_bounded(3);
        let start = random.next_int_bounded(bands.len() as i32);
        let mut p = 0;
        while start + p < bands.len() as i32 && p < width {
            bands[(start + p) as usize] = state;
            p += 1;
        }
    }
}

fn generate_bands(random: &mut AnyRandom, states: &mut BlockStates) -> Vec<BlockId> {
    let white = states.intern("minecraft:white_terracotta");
    let orange = states.intern("minecraft:orange_terracotta");
    let terracotta = states.intern("minecraft:terracotta");
    let yellow = states.intern("minecraft:yellow_terracotta");
    let brown = states.intern("minecraft:brown_terracotta");
    let red = states.intern("minecraft:red_terracotta");
    let light_gray = states.intern("minecraft:light_gray_terracotta");
    let mut bands = vec![terracotta; 192];
    let len = bands.len() as i32;
    let mut i = 0;
    while i < len {
        i += random.next_int_bounded(5) + 1;
        if i < len {
            bands[i as usize] = orange;
        }
        i += 1;
    }
    make_bands(random, &mut bands, 1, yellow);
    make_bands(random, &mut bands, 2, brown);
    make_bands(random, &mut bands, 1, red);
    let white_count = random.next_int_between_inclusive(9, 15);
    let mut i = 0;
    let mut start = 0;
    while i < white_count && start < len {
        bands[start as usize] = white;
        if start - 1 > 0 && random.next_bool() {
            bands[(start - 1) as usize] = light_gray;
        }
        if start + 1 < len && random.next_bool() {
            bands[(start + 1) as usize] = light_gray;
        }
        i += 1;
        start += random.next_int_bounded(16) + 4;
    }
    bands
}

/// `Math.round(double)`: округление к ближайшему целому, половины вверх.
fn java_round(x: f64) -> i64 {
    let f = x.floor();
    (if x - f >= 0.5 { f + 1.0 } else { f }) as i64
}

impl SurfaceWorld {
    /// `states` — таблица блоков мира: правила добавляют в неё свои состояния.
    pub fn new(
        data: &DataDir,
        settings_id: &str,
        world: &mut WorldNoise,
        seed: i64,
        biomes: &MultiNoiseBiomes,
    ) -> Result<Self> {
        let json = data.worldgen("noise_settings", &full_id(settings_id))?;
        let rule_json = json.get("surface_rule").ok_or("нет surface_rule")?;
        let legacy = world.settings.legacy_random_source;
        let min_y = world.settings.min_y;
        let height = world.settings.height;
        let sea_level = world.settings.sea_level;
        let noise_random = Factory::root(seed, legacy);
        let root = Factory::root(seed, legacy);

        let mut parser = Parser {
            data,
            states: &mut world.states,
            root: &root,
            min_y,
            height,
            noise_ids: HashMap::new(),
            noises: Vec::new(),
            factory_ids: HashMap::new(),
            factories: Vec::new(),
        };
        let mut rule = parser.rule(rule_json)?;
        let Parser {
            noises, factories, ..
        } = parser;

        let named = |id: &str| -> Result<NormalNoise> {
            let def = read_noise_def(data, id)?;
            Ok(root.create_noise(&def.id, def.first_octave, &def.amplitudes))
        };
        let clay_bands = generate_bands(
            &mut noise_random.named("minecraft:clay_bands"),
            &mut world.states,
        );

        let mut temperatures = HashMap::new();
        for (_, name) in biomes.list().values() {
            if temperatures.contains_key(name) {
                continue;
            }
            let b = data.worldgen("biome", &full_id(name))?;
            let base =
                b.get("temperature")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| format!("биом {name}: нет temperature"))? as f32;
            let frozen = match b.get("temperature_modifier").and_then(Value::as_str) {
                None | Some("none") => false,
                Some("frozen") => true,
                Some(other) => return Err(format!("temperature_modifier {other}")),
            };
            temperatures.insert(*name, BiomeTemperature { base, frozen });
        }

        // Номера биомов: быстрый путь проверки биома по ячейкам (не для Энда, не больше 128 биомов).
        let mut ids: HashMap<&'static str, u8> = HashMap::new();
        let mut leaf_ids = Vec::new();
        if !biomes.is_end() {
            for (_, name) in biomes.list().values() {
                let next = ids.len();
                leaf_ids.push(*ids.entry(name).or_insert(next.min(255) as u8));
            }
            if ids.len() > 128 {
                leaf_ids.clear();
            }
        }
        if !leaf_ids.is_empty() {
            assign_masks(&mut rule, &ids);
        }

        Ok(Self {
            seed,
            rule,
            leaf_ids,
            noises,
            gradients: factories,
            noise_random,
            surface: named("minecraft:surface")?,
            surface_secondary: named("minecraft:surface_secondary")?,
            clay_bands_offset: named("minecraft:clay_bands_offset")?,
            badlands_pillar: named("minecraft:badlands_pillar")?,
            badlands_pillar_roof: named("minecraft:badlands_pillar_roof")?,
            badlands_surface: named("minecraft:badlands_surface")?,
            iceberg_pillar: named("minecraft:iceberg_pillar")?,
            iceberg_pillar_roof: named("minecraft:iceberg_pillar_roof")?,
            iceberg_surface: named("minecraft:iceberg_surface")?,
            clay_bands,
            temperatures,
            temperature_noise: PerlinSimplexNoise::new(&mut LegacyRandom::new(1234), &[0]),
            frozen_temperature_noise: PerlinSimplexNoise::new(
                &mut LegacyRandom::new(3456),
                &[-2, -1, 0],
            ),
            biome_info_noise: PerlinSimplexNoise::new(&mut LegacyRandom::new(2345), &[0]),
            snow_block: world.states.intern("minecraft:snow_block"),
            packed_ice: world.states.intern("minecraft:packed_ice"),
            water: world.states.water,
            default_block: world.states.default_block,
            air: world.states.air,
            sea_level,
            min_y,
            height,
            use_legacy_random: legacy,
        })
    }

    fn surface_depth(&self, x: i32, z: i32) -> i32 {
        let n = self.surface.get_value(x as f64, 0.0, z as f64);
        (n * 2.75 + 3.0 + self.noise_random.at(x, 0, z).next_double() * 0.25) as i32
    }

    fn band(&self, x: i32, y: i32, z: i32) -> BlockId {
        let offset =
            java_round(self.clay_bands_offset.get_value(x as f64, 0.0, z as f64) * 4.0) as i32;
        let len = self.clay_bands.len() as i32;
        self.clay_bands[(y + offset + len).rem_euclid(len) as usize]
    }

    /// `Biome.TemperatureModifier.modifyTemperature` и поправка на высоту.
    fn temperature(&self, biome: &str, x: i32, y: i32, z: i32) -> f32 {
        let t = &self.temperatures[biome];
        let mut adjusted = t.base;
        if t.frozen {
            let large =
                self.frozen_temperature_noise
                    .value(x as f64 * 0.05, z as f64 * 0.05, false)
                    * 7.0;
            let edge = self
                .biome_info_noise
                .value(x as f64 * 0.2, z as f64 * 0.2, false);
            if large + edge < 0.3 {
                let small = self
                    .biome_info_noise
                    .value(x as f64 * 0.09, z as f64 * 0.09, false);
                if small < 0.8 {
                    adjusted = 0.2;
                }
            }
        }
        let snow_level = self.sea_level + 17;
        if y > snow_level {
            let v = (self.temperature_noise.value(
                (x as f32 / 8.0f32) as f64,
                (z as f32 / 8.0f32) as f64,
                false,
            ) * 8.0) as f32;
            adjusted - (v + y as f32 - snow_level as f32) * 0.05f32 / 40.0f32
        } else {
            adjusted
        }
    }

    /// Строит поверхность чанка. `blocks` — результат стадии noise
    /// (индекс `((y - min_y) << 8) | (z << 4) | x`).
    pub fn build_surface(
        &self,
        world: &WorldNoise,
        biomes: &MultiNoiseBiomes,
        chunk_x: i32,
        chunk_z: i32,
        blocks: &mut [BlockId],
    ) {
        let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
        let lookup = BiomeLookup::new(sampler, biomes, &world.biome_store, self.seed);
        let mut run = Run::new(self, world, lookup, chunk_x, chunk_z, blocks);
        run.build();
    }
}

// ---------------------------------------------------------------------------
// Выполнение
// ---------------------------------------------------------------------------

pub(crate) struct Run<'a> {
    sw: &'a SurfaceWorld,
    world: &'a WorldNoise,
    biomes: BiomeLookup<'a>,
    blocks: &'a mut [BlockId],
    /// `getFirstAvailable` карты высот WORLD_SURFACE_WG для каждой колонки.
    heights: [i32; 256],
    chunk_x: i32,
    chunk_z: i32,
    // Контекст правил.
    block_x: i32,
    block_z: i32,
    block_y: i32,
    surface_depth: i32,
    stone_above: i32,
    stone_below: i32,
    water_height: i32,
    surface_secondary: Option<f64>,
    min_surface_level: Option<i32>,
    biome: Option<&'static str>,
    steep: Option<bool>,
    cold: Option<bool>,
    noise_2d: Vec<Option<f64>>,
    noise_3d: Vec<Option<f64>>,
    preliminary: Vec<((i32, i32), i32)>,
    /// Окно ячеек биомов вокруг чанка: номера биомов (255 — ещё не считано) и их объединения
    /// по восьми ячейкам-соседям (0 — ещё не считано).
    cell_ids: Vec<u8>,
    unions: Vec<u128>,
    min_quart: i32,
    cells_y: i32,
}

/// Ширина окна ячеек по горизонтали: от `4·cx − 1` до `4·cx + 4`.
const WINDOW: i32 = 6;

impl<'a> Run<'a> {
    pub(crate) fn new(
        sw: &'a SurfaceWorld,
        world: &'a WorldNoise,
        biomes: BiomeLookup<'a>,
        chunk_x: i32,
        chunk_z: i32,
        blocks: &'a mut [BlockId],
    ) -> Self {
        let (qmin, qmax) = biomes.quart_range();
        let cells_y = qmax - qmin + 1;
        let window = if sw.leaf_ids.is_empty() {
            0
        } else {
            (WINDOW * WINDOW * cells_y) as usize
        };
        let cell_ids = vec![255u8; window];
        let unions = vec![
            0u128;
            if window == 0 {
                0
            } else {
                (WINDOW * WINDOW * (cells_y + 1)) as usize
            }
        ];
        let mut heights = [sw.min_y; 256];
        for z in 0..16usize {
            for x in 0..16usize {
                for y in (0..sw.height).rev() {
                    if blocks[((y as usize) << 8) | (z << 4) | x] != sw.air {
                        heights[(z << 4) | x] = sw.min_y + y + 1;
                        break;
                    }
                }
            }
        }
        Self {
            sw,
            world,
            biomes,
            blocks,
            heights,
            chunk_x,
            chunk_z,
            block_x: 0,
            block_z: 0,
            block_y: 0,
            surface_depth: 0,
            stone_above: 0,
            stone_below: 0,
            water_height: i32::MIN,
            surface_secondary: None,
            min_surface_level: None,
            biome: None,
            steep: None,
            cold: None,
            noise_2d: vec![None; sw.noises.len()],
            noise_3d: vec![None; sw.noises.len()],
            preliminary: Vec::with_capacity(4),
            cell_ids,
            unions,
            min_quart: qmin,
            cells_y,
        }
    }

    fn index(&self, x: i32, y: i32, z: i32) -> usize {
        (((y - self.sw.min_y) as usize) << 8) | (((z & 15) as usize) << 4) | (x & 15) as usize
    }

    fn inside(&self, y: i32) -> bool {
        y >= self.sw.min_y && y < self.sw.min_y + self.sw.height
    }

    pub(crate) fn get_block(&self, x: i32, y: i32, z: i32) -> BlockId {
        if self.inside(y) {
            self.blocks[self.index(x, y, z)]
        } else {
            self.sw.air
        }
    }

    pub(crate) fn is_fluid(&self, id: BlockId) -> bool {
        self.world.states.is_fluid(id)
    }

    /// `Heightmap.update` для WORLD_SURFACE_WG.
    fn update_height(&mut self, x: i32, y: i32, z: i32, state: BlockId) {
        let h = ((z & 15) << 4 | (x & 15)) as usize;
        let first = self.heights[h];
        if y <= first - 2 {
            return;
        }
        if state != self.sw.air {
            if y >= first {
                self.heights[h] = y + 1;
            }
        } else if first - 1 == y {
            for yy in (self.sw.min_y..y).rev() {
                if self.get_block(x, yy, z) != self.sw.air {
                    self.heights[h] = yy + 1;
                    return;
                }
            }
            self.heights[h] = self.sw.min_y;
        }
    }

    pub(crate) fn set_block(&mut self, x: i32, y: i32, z: i32, state: BlockId) {
        if !self.inside(y) {
            return;
        }
        let i = self.index(x, y, z);
        self.blocks[i] = state;
        self.update_height(x, y, z, state);
    }

    pub(crate) fn build(&mut self) {
        let sw = self.sw;
        let min_x = self.chunk_x << 4;
        let min_z = self.chunk_z << 4;
        for x in 0..16 {
            for z in 0..16 {
                let bx = min_x + x;
                let bz = min_z + z;
                let h = ((z << 4) | x) as usize;
                let starting_height = self.heights[h];
                let biome_y = if sw.use_legacy_random {
                    0
                } else {
                    starting_height
                };
                let surface_biome = self.biomes.biome_at(bx, biome_y, bz);
                if surface_biome == "eroded_badlands" {
                    self.eroded_badlands_extension(bx, bz, starting_height);
                }
                let height = self.heights[h];
                self.update_xz(bx, bz);
                let mut stone_above = 0;
                let mut water_height = i32::MIN;
                let mut next_ceiling = i32::MAX;
                let end_y = sw.min_y;
                let mut y = height;
                while y >= end_y {
                    let old = self.get_block(bx, y, bz);
                    if old == sw.air {
                        stone_above = 0;
                        water_height = i32::MIN;
                    } else if self.is_fluid(old) {
                        if water_height == i32::MIN {
                            water_height = y + 1;
                        }
                    } else {
                        if next_ceiling >= y {
                            next_ceiling = -2032; // DimensionType.WAY_BELOW_MIN_Y
                            let mut look = y - 1;
                            while look >= end_y - 1 {
                                let next = self.get_block(bx, look, bz);
                                if next == sw.air || self.is_fluid(next) {
                                    next_ceiling = look + 1;
                                    break;
                                }
                                look -= 1;
                            }
                        }
                        stone_above += 1;
                        let stone_below = y - next_ceiling + 1;
                        self.update_y(stone_above, stone_below, water_height, y);
                        if old == sw.default_block {
                            if let Some(state) = self.apply_rule(&sw.rule) {
                                self.set_block(bx, y, bz, state);
                            }
                        }
                    }
                    y -= 1;
                }
                if surface_biome == "frozen_ocean" || surface_biome == "deep_frozen_ocean" {
                    let min_surface = self.min_surface_level();
                    self.frozen_ocean_extension(
                        min_surface,
                        surface_biome,
                        bx,
                        bz,
                        starting_height,
                    );
                }
            }
        }
    }

    // ---- контекст -------------------------------------------------------------

    fn update_xz(&mut self, x: i32, z: i32) {
        self.block_x = x;
        self.block_z = z;
        self.surface_depth = self.sw.surface_depth(x, z);
        self.surface_secondary = None;
        self.min_surface_level = None;
        self.steep = None;
        self.noise_2d.iter_mut().for_each(|n| *n = None);
    }

    fn update_y(&mut self, above: i32, below: i32, water: i32, y: i32) {
        self.block_y = y;
        self.stone_above = above;
        self.stone_below = below;
        self.water_height = water;
        self.biome = None;
        self.cold = None;
        self.noise_3d.iter_mut().for_each(|n| *n = None);
    }

    fn surface_secondary(&mut self) -> f64 {
        if let Some(v) = self.surface_secondary {
            return v;
        }
        let v = self
            .sw
            .surface_secondary
            .get_value(self.block_x as f64, 0.0, self.block_z as f64);
        self.surface_secondary = Some(v);
        v
    }

    /// Объединение номеров биомов восьми ячеек вокруг блока; 0 — окна нет (проверять точно).
    fn window_union(&mut self) -> u128 {
        if self.unions.is_empty() {
            return 0;
        }
        let (px, py, pz) = (
            (self.block_x - 2) >> 2,
            (self.block_y - 2) >> 2,
            (self.block_z - 2) >> 2,
        );
        let (ox, oz) = ((self.chunk_x << 2) - 1, (self.chunk_z << 2) - 1);
        let (ix, iz, iy) = (px - ox, pz - oz, py - (self.min_quart - 1));
        if ix < 0 || iz < 0 || ix + 1 >= WINDOW || iz + 1 >= WINDOW || iy < 0 || iy > self.cells_y {
            return 0;
        }
        let slot = ((iy * WINDOW + iz) * WINDOW + ix) as usize;
        if self.unions[slot] != 0 {
            return self.unions[slot];
        }
        let max_quart = self.min_quart + self.cells_y - 1;
        let mut u = 0u128;
        for dy in 0..2 {
            for dz in 0..2 {
                for dx in 0..2 {
                    let (qx, qy, qz) = (px + dx, py + dy, pz + dz);
                    // Высота зажимается в границы хранилища, как в `noise_biome`.
                    let qyc = qy.clamp(self.min_quart, max_quart);
                    let cell = (((qyc - self.min_quart) * WINDOW + (qz - oz)) * WINDOW + (qx - ox))
                        as usize;
                    let mut id = self.cell_ids[cell];
                    if id == 255 {
                        let leaf = self.biomes.noise_leaf(qx, qyc, qz);
                        id = self.sw.leaf_ids[leaf];
                        self.cell_ids[cell] = id;
                    }
                    u |= 1u128 << id;
                }
            }
        }
        self.unions[slot] = u;
        u
    }

    fn biome(&mut self) -> &'static str {
        if let Some(b) = self.biome {
            return b;
        }
        let b = self
            .biomes
            .biome_at(self.block_x, self.block_y, self.block_z);
        self.biome = Some(b);
        b
    }

    fn preliminary_level(&mut self, x: i32, z: i32) -> i32 {
        let qx = (x >> 2) << 2;
        let qz = (z >> 2) << 2;
        if let Some(&(_, v)) = self.preliminary.iter().find(|e| e.0 == (qx, qz)) {
            return v;
        }
        let v = floor(self.world.graph.compute(
            &self.world.noises,
            self.world.router.preliminary_surface_level,
            qx,
            0,
            qz,
        ));
        self.preliminary.push(((qx, qz), v));
        v
    }

    fn min_surface_level(&mut self) -> i32 {
        if let Some(v) = self.min_surface_level {
            return v;
        }
        let cx = self.block_x >> 4;
        let cz = self.block_z >> 4;
        let c = [
            self.preliminary_level(cx << 4, cz << 4),
            self.preliminary_level((cx + 1) << 4, cz << 4),
            self.preliminary_level(cx << 4, (cz + 1) << 4),
            self.preliminary_level((cx + 1) << 4, (cz + 1) << 4),
        ];
        let ax = ((self.block_x & 15) as f32 / 16.0f32) as f64;
        let az = ((self.block_z & 15) as f32 / 16.0f32) as f64;
        let level = floor(jmath::lerp(
            az,
            jmath::lerp(ax, c[0] as f64, c[1] as f64),
            jmath::lerp(ax, c[2] as f64, c[3] as f64),
        ));
        let v = level + self.surface_depth - 8;
        self.min_surface_level = Some(v);
        v
    }

    fn steep(&mut self) -> bool {
        if let Some(v) = self.steep {
            return v;
        }
        let cx = (self.block_x & 15) as usize;
        let cz = (self.block_z & 15) as usize;
        let h = |x: usize, z: usize, s: &Self| s.heights[(z << 4) | x] - 1;
        let north = h(cx, cz.saturating_sub(1), self);
        let south = h(cx, (cz + 1).min(15), self);
        let v = if south >= north + 4 {
            true
        } else {
            let west = h(cx.saturating_sub(1), cz, self);
            let east = h((cx + 1).min(15), cz, self);
            west >= east + 4
        };
        self.steep = Some(v);
        v
    }

    // ---- правила --------------------------------------------------------------

    fn apply_rule(&mut self, rule: &Rule) -> Option<BlockId> {
        match rule {
            Rule::Block(id) => Some(*id),
            Rule::Sequence(rules) => rules.iter().find_map(|r| self.apply_rule(r)),
            Rule::Test(cond, then) => {
                if self.test(cond) {
                    self.apply_rule(then)
                } else {
                    None
                }
            }
            Rule::Bandlands => Some(self.sw.band(self.block_x, self.block_y, self.block_z)),
        }
    }

    fn test(&mut self, cond: &Cond) -> bool {
        let sw = self.sw;
        match cond {
            Cond::Biome(names, mask) => {
                if *mask != 0 {
                    // Биом блока — один из биомов восьми ближайших ячеек: если все они внутри
                    // (или все снаружи) списка, зум не нужен.
                    let u = self.window_union();
                    if u != 0 {
                        if u & *mask == 0 {
                            return false;
                        }
                        if u & !*mask == 0 {
                            return true;
                        }
                    }
                }
                let b = self.biome();
                names.iter().any(|n| n == b)
            }
            Cond::Noise {
                index,
                min,
                max,
                is_3d,
            } => {
                let cache = if *is_3d {
                    &self.noise_3d
                } else {
                    &self.noise_2d
                };
                let v = match cache[*index] {
                    Some(v) => v,
                    None => {
                        let y = if *is_3d { self.block_y as f64 } else { 0.0 };
                        let v = sw.noises[*index].get_value(
                            self.block_x as f64,
                            y,
                            self.block_z as f64,
                        );
                        if *is_3d {
                            self.noise_3d[*index] = Some(v);
                        } else {
                            self.noise_2d[*index] = Some(v);
                        }
                        v
                    }
                };
                v >= *min && v <= *max
            }
            Cond::Gradient {
                factory,
                true_at_and_below,
                false_at_and_above,
            } => {
                let y = self.block_y;
                if y <= *true_at_and_below {
                    return true;
                }
                if y >= *false_at_and_above {
                    return false;
                }
                let t = (y as f64 - *true_at_and_below as f64)
                    / (*false_at_and_above as f64 - *true_at_and_below as f64);
                let probability = 1.0 + t * (0.0 - 1.0);
                let mut random = sw.gradients[*factory].at(self.block_x, y, self.block_z);
                (random.next_float() as f64) < probability
            }
            Cond::YAbove {
                anchor,
                multiplier,
                add_stone_depth,
            } => {
                self.block_y
                    + if *add_stone_depth {
                        self.stone_above
                    } else {
                        0
                    }
                    >= anchor + self.surface_depth * multiplier
            }
            Cond::Water {
                offset,
                multiplier,
                add_stone_depth,
            } => {
                self.water_height == i32::MIN
                    || self.block_y
                        + if *add_stone_depth {
                            self.stone_above
                        } else {
                            0
                        }
                        >= self.water_height + offset + self.surface_depth * multiplier
            }
            Cond::StoneDepth {
                offset,
                add_surface_depth,
                secondary_range,
                ceiling,
            } => {
                let stone_depth = if *ceiling {
                    self.stone_below
                } else {
                    self.stone_above
                };
                let surface = if *add_surface_depth {
                    self.surface_depth
                } else {
                    0
                };
                let secondary = if *secondary_range == 0 {
                    0
                } else {
                    let t = (self.surface_secondary() - -1.0) / (1.0 - -1.0);
                    (0.0 + t * (*secondary_range as f64 - 0.0)) as i32
                };
                stone_depth <= 1 + offset + surface + secondary
            }
            Cond::Temperature => {
                if let Some(v) = self.cold {
                    return v;
                }
                let b = self.biome();
                let t = sw.temperature(b, self.block_x, self.block_y, self.block_z);
                #[allow(clippy::neg_cmp_op_on_partial_ord)]
                let v = !(t >= 0.15f32);
                self.cold = Some(v);
                v
            }
            Cond::Steep => self.steep(),
            Cond::Hole => self.surface_depth <= 0,
            Cond::AbovePreliminarySurface => self.block_y >= self.min_surface_level(),
            Cond::Not(c) => !self.test(c),
        }
    }

    // ---- расширения колонны ---------------------------------------------------

    fn eroded_badlands_extension(&mut self, x: i32, z: i32, height: i32) {
        let sw = self.sw;
        let (fx, fz) = (x as f64, z as f64);
        let pillar_buffer = jmath::min_f64(
            (sw.badlands_surface.get_value(fx, 0.0, fz) * 8.25).abs(),
            sw.badlands_pillar.get_value(fx * 0.2, 0.0, fz * 0.2) * 15.0,
        );
        if pillar_buffer <= 0.0 {
            return;
        }
        let pillar_floor =
            (sw.badlands_pillar_roof.get_value(fx * 0.75, 0.0, fz * 0.75) * 1.5).abs();
        let extension_top = 64.0
            + jmath::min_f64(
                pillar_buffer * pillar_buffer * 2.5,
                (pillar_floor * 50.0).ceil() + 24.0,
            );
        let start_y = floor(extension_top);
        if height > start_y {
            return;
        }
        let mut y = start_y;
        while y >= sw.min_y {
            let old = self.get_block(x, y, z);
            if old == sw.default_block {
                break;
            }
            if old == sw.water {
                return;
            }
            y -= 1;
        }
        let mut y = start_y;
        while y >= sw.min_y && self.get_block(x, y, z) == sw.air {
            self.set_block(x, y, z, sw.default_block);
            y -= 1;
        }
    }

    fn frozen_ocean_extension(
        &mut self,
        min_surface_level: i32,
        surface_biome: &str,
        x: i32,
        z: i32,
        height: i32,
    ) {
        let sw = self.sw;
        let (fx, fz) = (x as f64, z as f64);
        let iceberg = jmath::min_f64(
            (sw.iceberg_surface.get_value(fx, 0.0, fz) * 8.25).abs(),
            sw.iceberg_pillar.get_value(fx * 1.28, 0.0, fz * 1.28) * 15.0,
        );
        if iceberg <= 1.8 {
            return;
        }
        let roof = (sw.iceberg_pillar_roof.get_value(fx * 1.17, 0.0, fz * 1.17) * 1.5).abs();
        let mut top = jmath::min_f64(iceberg * iceberg * 1.2, (roof * 40.0).ceil() + 14.0);
        if sw.temperature(surface_biome, x, sw.sea_level, z) > 0.1f32 {
            top -= 2.0;
        }
        let extension_bottom;
        if top > 2.0 {
            extension_bottom = sw.sea_level as f64 - top - 7.0;
            top += sw.sea_level as f64;
        } else {
            top = 0.0;
            extension_bottom = 0.0;
        }
        let extension_top = top;
        let mut random = sw.noise_random.at(x, 0, z);
        let max_snow_depth = 2 + random.next_int_bounded(4);
        let min_snow_height = sw.sea_level + 18 + random.next_int_bounded(10);
        let mut snow_depth = 0;
        let mut y = height.max(extension_top as i32 + 1);
        while y >= min_surface_level {
            let block = self.get_block(x, y, z);
            let place =
                (block == sw.air && y < extension_top as i32 && random.next_double() > 0.01)
                    || (block == sw.water
                        && y > extension_bottom as i32
                        && y < sw.sea_level
                        && extension_bottom != 0.0
                        && random.next_double() > 0.15);
            if place {
                if snow_depth <= max_snow_depth && y > min_snow_height {
                    self.set_block(x, y, z, sw.snow_block);
                    snow_depth += 1;
                } else {
                    self.set_block(x, y, z, sw.packed_ice);
                }
            }
            y -= 1;
        }
    }
}

impl SurfaceWorld {
    /// Источник биомов с зумом для мира (общий для поверхности и карверов).
    pub fn biome_lookup<'a>(
        &self,
        world: &'a WorldNoise,
        biomes: &'a MultiNoiseBiomes,
    ) -> BiomeLookup<'a> {
        let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
        BiomeLookup::new(sampler, biomes, &world.biome_store, self.seed)
    }
}

impl Run<'_> {
    /// `SurfaceSystem.topMaterial`: что поставила бы поверхность на место блока `y`.
    pub(crate) fn top_material(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        under_fluid: bool,
    ) -> Option<BlockId> {
        let sw = self.sw;
        self.update_xz(x, z);
        self.update_y(1, 1, if under_fluid { y + 1 } else { i32::MIN }, y);
        self.apply_rule(&sw.rule)
    }

    /// Биом квартовой ячейки (для списка карверов исходного чанка).
    pub(crate) fn noise_biome(&mut self, qx: i32, qy: i32, qz: i32) -> &'static str {
        self.biomes.noise_biome(qx, qy, qz)
    }
}

/// `VerticalAnchor.resolveY` для якоря из JSON (`absolute`, `above_bottom`, `below_top`).
pub(crate) fn resolve_anchor(v: &Value, min_y: i32, height: i32) -> Result<i32> {
    let get = |k: &str| v.get(k).and_then(Value::as_i64).map(|i| i as i32);
    if let Some(y) = get("absolute") {
        Ok(y)
    } else if let Some(o) = get("above_bottom") {
        Ok(min_y + o)
    } else if let Some(o) = get("below_top") {
        Ok(height - 1 + min_y - o)
    } else {
        Err("неизвестный якорь высоты".into())
    }
}
