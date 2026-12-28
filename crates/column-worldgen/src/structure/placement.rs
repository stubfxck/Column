//! Размещение структур: `structure_set` с `random_spread` и `concentric_rings`
//! (`StructurePlacement`, `ChunkGeneratorStructureState`).

use std::collections::{BTreeSet, HashMap};

use serde_json::Value;

use crate::data::{DataDir, Result, full_id};
use crate::random::{LegacyRandom, Random, WorldgenRandom};

/// Способ снижения частоты (`FrequencyReductionMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reduction {
    Default,
    Type1,
    Type2,
    Type3,
}

/// `RandomSpreadType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    Linear,
    Triangular,
}

#[derive(Debug, Clone)]
pub enum Kind {
    RandomSpread {
        spacing: i32,
        separation: i32,
        spread: Spread,
    },
    ConcentricRings {
        distance: i32,
        spread: i32,
        count: i32,
        preferred: BTreeSet<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Placement {
    pub kind: Kind,
    pub locate_offset: (i32, i32, i32),
    pub reduction: Reduction,
    pub frequency: f32,
    pub salt: i32,
    /// Другой набор и радиус в чанках (`ExclusionZone`).
    pub exclusion: Option<(String, i32)>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub structure: String,
    pub weight: i32,
}

#[derive(Debug, Clone)]
pub struct StructureSet {
    pub id: String,
    pub placement: Placement,
    pub structures: Vec<Entry>,
}

fn int(v: &Value, name: &str) -> Result<i32> {
    v.get(name)
        .and_then(Value::as_i64)
        .map(|x| x as i32)
        .ok_or_else(|| format!("нет числа {name}"))
}

/// Множество биомов из поля `biomes`/`preferred_biomes`: тег, один биом или список (без `minecraft:`).
pub fn biome_set(data: &DataDir, v: &Value) -> Result<BTreeSet<String>> {
    let strip = |s: &str| full_id(s).trim_start_matches("minecraft:").to_string();
    let mut out = BTreeSet::new();
    let mut add = |s: &str| -> Result<()> {
        if s.starts_with('#') {
            for b in data.biome_tag(s)? {
                out.insert(strip(&b));
            }
        } else {
            out.insert(strip(s));
        }
        Ok(())
    };
    match v {
        Value::String(s) => add(s)?,
        Value::Array(list) => {
            for e in list {
                add(e.as_str().ok_or("биом не строка")?)?;
            }
        }
        _ => return Err("неизвестный список биомов".into()),
    }
    Ok(out)
}

impl Placement {
    pub fn parse(data: &DataDir, v: &Value) -> Result<Self> {
        let kind = match v.get("type").and_then(Value::as_str) {
            Some("minecraft:random_spread") => Kind::RandomSpread {
                spacing: int(v, "spacing")?,
                separation: int(v, "separation")?,
                spread: match v.get("spread_type").and_then(Value::as_str) {
                    Some("triangular") => Spread::Triangular,
                    _ => Spread::Linear,
                },
            },
            Some("minecraft:concentric_rings") => Kind::ConcentricRings {
                distance: int(v, "distance")?,
                spread: int(v, "spread")?,
                count: int(v, "count")?,
                preferred: biome_set(data, v.get("preferred_biomes").ok_or("preferred_biomes")?)?,
            },
            other => return Err(format!("неизвестное размещение {other:?}")),
        };
        let offset = match v.get("locate_offset").and_then(Value::as_array) {
            Some(a) => (
                a[0].as_i64().unwrap_or(0) as i32,
                a[1].as_i64().unwrap_or(0) as i32,
                a[2].as_i64().unwrap_or(0) as i32,
            ),
            None => (0, 0, 0),
        };
        let reduction = match v.get("frequency_reduction_method").and_then(Value::as_str) {
            None | Some("default") => Reduction::Default,
            Some("legacy_type_1") => Reduction::Type1,
            Some("legacy_type_2") => Reduction::Type2,
            Some("legacy_type_3") => Reduction::Type3,
            Some(other) => return Err(format!("способ снижения частоты {other}")),
        };
        let exclusion = match v.get("exclusion_zone") {
            Some(z) => Some((
                full_id(
                    z.get("other_set")
                        .and_then(Value::as_str)
                        .ok_or("other_set")?,
                ),
                int(z, "chunk_count")?,
            )),
            None => None,
        };
        Ok(Self {
            kind,
            locate_offset: offset,
            reduction,
            frequency: v.get("frequency").and_then(Value::as_f64).unwrap_or(1.0) as f32,
            salt: int(v, "salt")?,
            exclusion,
        })
    }

    /// `RandomSpreadStructurePlacement.getPotentialStructureChunk`.
    fn potential_chunk(
        spacing: i32,
        separation: i32,
        spread: Spread,
        salt: i32,
        seed: i64,
        x: i32,
        z: i32,
    ) -> (i32, i32) {
        let gx = x.div_euclid(spacing);
        let gz = z.div_euclid(spacing);
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_with_salt(seed, gx, gz, salt);
        let limit = spacing - separation;
        let evaluate = |random: &mut WorldgenRandom<LegacyRandom>| match spread {
            Spread::Linear => random.next_int_bounded(limit),
            Spread::Triangular => {
                (random.next_int_bounded(limit) + random.next_int_bounded(limit)) / 2
            }
        };
        let sx = evaluate(&mut random);
        let sz = evaluate(&mut random);
        (gx * spacing + sx, gz * spacing + sz)
    }

    /// `applyAdditionalChunkRestrictions`.
    fn frequency_ok(&self, seed: i64, x: i32, z: i32) -> bool {
        if !(self.frequency < 1.0) {
            return true;
        }
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        let salt = self.salt;
        match self.reduction {
            // Параметры `setLargeFeatureWithSalt(seed, salt, x, z)` переданы в ванили именно так.
            Reduction::Default => {
                random.set_large_feature_with_salt(seed, salt, x, z);
                random.next_float() < self.frequency
            }
            Reduction::Type1 => {
                let (cx, cz) = (x >> 4, z >> 4);
                random.set_seed(((cx ^ (cz << 4)) as i64) ^ seed);
                random.next_int();
                random.next_int_bounded((1.0f32 / self.frequency) as i32) == 0
            }
            Reduction::Type2 => {
                random.set_large_feature_with_salt(seed, x, z, 10387320);
                random.next_float() < self.frequency
            }
            Reduction::Type3 => {
                random.set_large_feature_seed(seed, x, z);
                random.next_double() < f64::from(self.frequency)
            }
        }
    }
}

/// Состояние размещения мира (`ChunkGeneratorStructureState`).
pub struct StructureSets {
    pub level_seed: i64,
    pub sets: Vec<StructureSet>,
    /// Позиции колец по индексу набора.
    rings: HashMap<usize, Vec<(i32, i32)>>,
}

impl StructureSets {
    /// Загружает наборы, у которых хоть одна структура может встретиться в `possible_biomes`.
    pub fn load(
        data: &DataDir,
        level_seed: i64,
        possible_biomes: &BTreeSet<String>,
    ) -> Result<Self> {
        let dir = data.root().join("data/minecraft/worldgen/structure_set");
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter_map(|n| n.strip_suffix(".json").map(str::to_string))
            .collect();
        names.sort();
        let mut sets = Vec::new();
        for name in names {
            let id = format!("minecraft:{name}");
            let json = data.worldgen("structure_set", &id)?;
            let placement = Placement::parse(data, json.get("placement").ok_or("placement")?)?;
            let mut structures = Vec::new();
            let mut possible = false;
            for entry in json
                .get("structures")
                .and_then(Value::as_array)
                .ok_or("structures")?
            {
                let structure = full_id(entry["structure"].as_str().ok_or("structure")?);
                let def = data.worldgen("structure", &structure)?;
                let biomes = biome_set(data, def.get("biomes").ok_or("biomes")?)?;
                possible |= biomes.iter().any(|b| possible_biomes.contains(b));
                structures.push(Entry {
                    structure,
                    weight: entry["weight"].as_i64().ok_or("weight")? as i32,
                });
            }
            if possible {
                sets.push(StructureSet {
                    id,
                    placement,
                    structures,
                });
            }
        }
        Ok(Self {
            level_seed,
            sets,
            rings: HashMap::new(),
        })
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.sets.iter().position(|s| s.id == id)
    }

    /// Позиции колец стронгхолдов (`generateRingPositions`); `biome_at(qx, qy, qz)` дает биом источника.
    /// Независимые поиски идут по кольцам по порядку; `ring_search` вызывается для каждой пары
    /// (центр, генератор) и может исполняться параллельно (результаты собираются по порядку).
    pub fn generate_rings(&mut self, biome_at: &dyn Fn(i32, i32, i32) -> &'static str) {
        for (index, set) in self.sets.iter().enumerate() {
            let Kind::ConcentricRings {
                distance,
                spread,
                count,
                preferred,
            } = &set.placement.kind
            else {
                continue;
            };
            let (distance, mut spread, count) = (*distance, *spread, *count);
            if count == 0 {
                self.rings.insert(index, Vec::new());
                continue;
            }
            let mut random = LegacyRandom::new(self.level_seed);
            let mut angle = random.next_double() * std::f64::consts::PI * 2.0;
            let mut position_in_circle = 0;
            let mut circle = 0;
            let mut jobs = Vec::with_capacity(count as usize);
            for i in 0..count {
                let dist = f64::from(4 * distance + distance * circle * 6)
                    + (random.next_double() - 0.5) * f64::from(distance) * 2.5;
                let initial_x = (angle.cos() * dist).round_ties_even_java();
                let initial_z = (angle.sin() * dist).round_ties_even_java();
                let search = random.fork();
                jobs.push((initial_x, initial_z, search));
                angle += std::f64::consts::PI * 2.0 / f64::from(spread);
                position_in_circle += 1;
                if position_in_circle == spread {
                    circle += 1;
                    position_in_circle = 0;
                    spread += 2 * spread / (circle + 1);
                    spread = spread.min(count - i);
                    angle += random.next_double() * std::f64::consts::PI * 2.0;
                }
            }
            let positions: Vec<(i32, i32)> = jobs
                .into_iter()
                .map(|(x, z, mut search)| {
                    match find_biome_horizontal(
                        (x << 4) + 8,
                        (z << 4) + 8,
                        112,
                        &|b| preferred.contains(b),
                        &mut search,
                        biome_at,
                    ) {
                        Some((bx, bz)) => (bx >> 4, bz >> 4),
                        None => (x, z),
                    }
                })
                .collect();
            self.rings.insert(index, positions);
        }
    }

    /// Чанк-кандидат решетки, в клетку которой попадает `(x, z)` (`getPotentialStructureChunk`).
    pub(super) fn candidate(&self, set: usize, x: i32, z: i32) -> Option<(i32, i32)> {
        let placement = &self.sets[set].placement;
        let Kind::RandomSpread {
            spacing,
            separation,
            spread,
        } = &placement.kind
        else {
            return None;
        };
        Some(Placement::potential_chunk(
            *spacing,
            *separation,
            *spread,
            placement.salt,
            self.level_seed,
            x,
            z,
        ))
    }

    pub fn ring_positions(&self, set: usize) -> Option<&[(i32, i32)]> {
        self.rings.get(&set).map(Vec::as_slice)
    }

    /// `StructurePlacement.isStructureChunk`.
    pub fn is_structure_chunk(&self, set: usize, x: i32, z: i32) -> bool {
        let placement = &self.sets[set].placement;
        let is_placement = match &placement.kind {
            Kind::RandomSpread {
                spacing,
                separation,
                spread,
            } => {
                Placement::potential_chunk(
                    *spacing,
                    *separation,
                    *spread,
                    placement.salt,
                    self.level_seed,
                    x,
                    z,
                ) == (x, z)
            }
            Kind::ConcentricRings { .. } => self
                .rings
                .get(&set)
                .is_some_and(|list| list.contains(&(x, z))),
        };
        is_placement
            && placement.frequency_ok(self.level_seed, x, z)
            && match &placement.exclusion {
                None => true,
                Some((other, range)) => !self.has_structure_chunk_in_range(other, x, z, *range),
            }
    }

    /// `hasStructureChunkInRange`.
    fn has_structure_chunk_in_range(&self, other: &str, x: i32, z: i32, range: i32) -> bool {
        let Some(index) = self.index_of(other) else {
            return false;
        };
        (x - range..=x + range)
            .any(|tx| (z - range..=z + range).any(|tz| self.is_structure_chunk(index, tx, tz)))
    }
}

/// `Math.round(double)` как в Java: `floor(x + 0.5)`.
trait JavaRound {
    fn round_ties_even_java(self) -> i32;
}

impl JavaRound for f64 {
    fn round_ties_even_java(self) -> i32 {
        (self + 0.5).floor() as i32
    }
}

/// `BiomeSource.findBiomeHorizontal` без поиска ближайшего (`findClosest = false`, шаг 1, `y = 0`):
/// случайный выбор среди подходящих ячеек по всему квадрату радиуса поиска.
fn find_biome_horizontal(
    origin_x: i32,
    origin_z: i32,
    search_radius: i32,
    allowed: &dyn Fn(&str) -> bool,
    random: &mut LegacyRandom,
    biome_at: &dyn Fn(i32, i32, i32) -> &'static str,
) -> Option<(i32, i32)> {
    let center_x = origin_x >> 2;
    let center_z = origin_z >> 2;
    let radius = search_radius >> 2;
    let mut result = None;
    let mut found = 0;
    for z in -radius..=radius {
        for x in -radius..=radius {
            let (nx, nz) = (center_x + x, center_z + z);
            if allowed(biome_at(nx, 0, nz)) {
                if result.is_none() || random.next_int_bounded(found + 1) == 0 {
                    result = Some((nx << 2, nz << 2));
                }
                found += 1;
            }
        }
    }
    result
}
