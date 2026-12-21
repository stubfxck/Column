//! Фичи на шаблонах построек: `template` и `fossil`.

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::level::{FeatureLevel, Heightmap};
use super::loader::Loader;
use super::template::{Processor, Rotation, Template, load_processors};
use super::tree::Bounds;
use crate::data::Result;
use crate::random::Random;

type Pos = (i32, i32, i32);

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

/// Запись `TemplateFeatureConfiguration.TemplateEntry` с весом.
#[derive(Debug)]
struct Entry {
    template: Arc<Template>,
    rotations: Vec<Rotation>,
    weight: i32,
}

/// `TemplateFeature`: случайный шаблон со случайным поворотом.
#[derive(Debug)]
pub struct TemplateFeature {
    entries: Vec<Entry>,
    total_weight: i32,
}

impl TemplateFeature {
    pub fn parse(loader: &Loader, config: &Value) -> Result<Self> {
        let mut entries = Vec::new();
        for e in field(config, "templates")?
            .as_array()
            .ok_or("templates: ожидался список")?
        {
            let data = field(e, "data")?;
            let id = field(data, "id")?.as_str().ok_or("id")?;
            let rotations = match data.get("rotations").and_then(Value::as_array) {
                Some(list) => list
                    .iter()
                    .map(|r| Rotation::parse(r.as_str().ok_or("rotations")?))
                    .collect::<Result<Vec<_>>>()?,
                None => Rotation::ALL.to_vec(),
            };
            entries.push(Entry {
                template: Template::load(loader.data, loader.blocks, id)?,
                rotations,
                weight: e.get("weight").and_then(Value::as_i64).unwrap_or(1) as i32,
            });
        }
        let total_weight = entries.iter().map(|e| e.weight).sum();
        if total_weight == 0 {
            return Err("templates: нулевой общий вес".into());
        }
        Ok(Self {
            entries,
            total_weight,
        })
    }

    /// `TemplateFeature.place`.
    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let mut selection = random.next_int_bounded(self.total_weight);
        let entry = self
            .entries
            .iter()
            .find(|e| {
                selection -= e.weight;
                selection < 0
            })
            .expect("вес выбран внутри суммы");
        let rotation =
            entry.rotations[random.next_int_bounded(entry.rotations.len() as i32) as usize];
        let size = entry.template.size();
        // Смещение: повёрнутые «запад» по X и «север» по Z, умноженные на половину размера.
        let (wx, wz) = rotation.rotate_xz((-1, 0));
        let (nx, nz) = rotation.rotate_xz((0, -1));
        let (half_x, half_z) = (size.0 / 2, size.2 / 2);
        let pos = (
            origin.0 + wx * half_x + nx * half_z,
            origin.1,
            origin.2 + wz * half_x + nz * half_z,
        );
        entry
            .template
            .place_in_world(level, pos, rotation, None, &[], random, 3)
    }
}

/// `FossilFeature`: окаменелость глубоко под землёй с наложением руды.
#[derive(Debug)]
pub struct Fossil {
    structures: Vec<Arc<Template>>,
    overlays: Vec<Arc<Template>>,
    fossil_processors: Vec<Processor>,
    overlay_processors: Vec<Processor>,
    max_empty_corners: i32,
}

impl Fossil {
    pub fn parse(loader: &Loader, config: &Value) -> Result<Self> {
        let load_all = |key: &str| -> Result<Vec<Arc<Template>>> {
            field(config, key)?
                .as_array()
                .ok_or_else(|| format!("{key}: ожидался список"))?
                .iter()
                .map(|id| {
                    Template::load(loader.data, loader.blocks, id.as_str().ok_or("id шаблона")?)
                })
                .collect()
        };
        let structures = load_all("fossil_structures")?;
        let overlays = load_all("overlay_structures")?;
        if structures.is_empty() || overlays.len() != structures.len() {
            return Err("fossil: списки структур не совпадают".into());
        }
        Ok(Self {
            structures,
            overlays,
            fossil_processors: load_processors(
                loader.data,
                loader.blocks,
                field(config, "fossil_processors")?,
            )?,
            overlay_processors: load_processors(
                loader.data,
                loader.blocks,
                field(config, "overlay_processors")?,
            )?,
            max_empty_corners: field(config, "max_empty_corners_allowed")?
                .as_i64()
                .ok_or("max_empty_corners_allowed")? as i32,
        })
    }

    /// `FossilFeature.place`.
    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, origin: Pos) -> bool {
        let rotation = Rotation::random(random);
        let index = random.next_int_bounded(self.structures.len() as i32) as usize;
        let base = &self.structures[index];
        let overlay = &self.overlays[index];
        let (cx, cz) = (origin.0 >> 4, origin.2 >> 4);
        let bounds = Bounds {
            min: (cx * 16 - 16, level.min_y(), cz * 16 - 16),
            max: (cx * 16 + 15 + 16, level.max_y(), cz * 16 + 15 + 16),
        };
        let size = base.size_rotated(rotation);
        let low = (origin.0 - size.0 / 2, origin.1, origin.2 - size.2 / 2);
        let mut lowest = origin.1;
        for dx in 0..size.0 {
            for dz in 0..size.2 {
                lowest = lowest.min(level.height(Heightmap::OceanFloorWg, low.0 + dx, low.2 + dz));
            }
        }
        let target_y = (lowest - 15 - random.next_int_bounded(10)).max(level.min_y() + 10);
        let target = base.zero_position_with_transform((low.0, target_y, low.2), rotation);
        let corners = base.bounding_box(target, rotation);
        if self.count_empty_corners(level, &corners) > self.max_empty_corners {
            return false;
        }
        base.place_in_world(
            level,
            target,
            rotation,
            Some(&bounds),
            &self.fossil_processors,
            random,
            260,
        );
        overlay.place_in_world(
            level,
            target,
            rotation,
            Some(&bounds),
            &self.overlay_processors,
            random,
            260,
        );
        true
    }

    /// Углы объёма, занятые воздухом, лавой или водой.
    fn count_empty_corners(&self, level: &FeatureLevel, b: &Bounds) -> i32 {
        let data = level.data;
        let mut count = 0;
        for x in [b.max.0, b.min.0] {
            for y in [b.max.1, b.min.1] {
                for z in [b.max.2, b.min.2] {
                    let state = level.get(x, y, z);
                    let block = data.reg.block_of(state).name.as_str();
                    if data.has(state, super::level::flag::AIR)
                        || block == "minecraft:lava"
                        || block == "minecraft:water"
                    {
                        count += 1;
                    }
                }
            }
        }
        count
    }
}
