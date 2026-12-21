//! Генерация стартов структур (`Structure.generate`, `ChunkGenerator.createStructures`).

use std::cell::RefCell;
use std::collections::BTreeSet;

use serde_json::Value;

use super::bbox::{BoundingBox, Dir};
use super::piece::{Piece, PiecesBuilder};
use super::placement::{StructureSet, biome_set};
use crate::biome_source::{ClimateSampler, MultiNoiseBiomes};
use crate::climate::Searcher;
use crate::data::{DataDir, Result};
use crate::features::level::Heightmap;
use crate::noise_chunk::{NoiseChunk, WorldNoise};
use crate::random::{LegacyRandom, Random, WorldgenRandom};

/// Генератор мира с точки зрения структур: высоты колонок и биомы источника.
pub struct Generator<'a> {
    pub world: &'a WorldNoise,
    pub seed: i64,
    biomes: &'a MultiNoiseBiomes,
    climate: ClimateSampler<'a>,
    searcher: RefCell<Searcher>,
    air: u16,
    water: u16,
    lava: u16,
}

impl<'a> Generator<'a> {
    pub fn new(world: &'a WorldNoise, biomes: &'a MultiNoiseBiomes, seed: i64) -> Self {
        let states = &world.states;
        Self {
            world,
            seed,
            biomes,
            climate: ClimateSampler::new(&world.graph, &world.noises, world.router),
            searcher: RefCell::new(Searcher::new()),
            air: states.intern("minecraft:air"),
            water: states.intern("minecraft:water"),
            lava: states.intern("minecraft:lava"),
        }
    }

    pub fn sea_level(&self) -> i32 {
        self.world.settings.sea_level
    }

    pub fn min_y(&self) -> i32 {
        self.world.settings.min_y
    }

    /// Биом источника в квартовой ячейке (`BiomeSource.getNoiseBiome`).
    pub fn noise_biome(&self, qx: i32, qy: i32, qz: i32) -> &'static str {
        self.biomes
            .biome_at(&self.climate, &mut self.searcher.borrow_mut(), qx, qy, qz)
    }

    /// `ChunkGenerator.getBaseHeight`: первое свободное `y` над самым верхним подходящим блоком.
    pub fn base_height(&self, x: i32, z: i32, map: Heightmap) -> i32 {
        let (air, water, lava) = (self.air, self.water, self.lava);
        let found = match map {
            // `WORLD_SURFACE_WG`: любой блок, кроме воздуха.
            Heightmap::WorldSurfaceWg | Heightmap::WorldSurface => {
                NoiseChunk::column_height(self.world, x, z, &|b| b != air)
            }
            // `OCEAN_FLOOR_WG`: блок, останавливающий движение (не воздух и не жидкость).
            Heightmap::OceanFloorWg | Heightmap::OceanFloor => {
                NoiseChunk::column_height(self.world, x, z, &|b| {
                    b != air && b != water && b != lava
                })
            }
            _ => panic!("карта высот {map:?} не годится для колонки шума"),
        };
        found.unwrap_or(self.min_y())
    }

    /// `ChunkGenerator.getFirstOccupiedHeight`.
    pub fn first_occupied_height(&self, x: i32, z: i32, map: Heightmap) -> i32 {
        self.base_height(x, z, map) - 1
    }
}

/// `Structure.GenerationContext`.
pub struct GenContext<'a> {
    pub generator: &'a Generator<'a>,
    pub random: WorldgenRandom<LegacyRandom>,
    pub chunk_x: i32,
    pub chunk_z: i32,
}

impl<'a> GenContext<'a> {
    pub fn new(generator: &'a Generator<'a>, chunk_x: i32, chunk_z: i32) -> Self {
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(generator.seed, chunk_x, chunk_z);
        Self {
            generator,
            random,
            chunk_x,
            chunk_z,
        }
    }

    pub fn min_block_x(&self) -> i32 {
        self.chunk_x * 16
    }

    pub fn min_block_z(&self) -> i32 {
        self.chunk_z * 16
    }

    /// `Structure.getLowestY`: самый низкий из четырёх углов (`WORLD_SURFACE_WG`).
    pub fn lowest_y(&self, size_x: i32, size_z: i32) -> i32 {
        let (min_x, min_z) = (self.min_block_x(), self.min_block_z());
        let h = |x, z| {
            self.generator
                .first_occupied_height(x, z, Heightmap::WorldSurfaceWg)
        };
        h(min_x, min_z)
            .min(h(min_x, min_z + size_z))
            .min(h(min_x + size_x, min_z))
            .min(h(min_x + size_x, min_z + size_z))
    }
}

/// Результат `findGenerationPoint`: точка и отложенная постройка частей.
pub struct Stub {
    pub position: (i32, i32, i32),
    pub build: Box<dyn FnOnce(&mut GenContext, &mut PiecesBuilder)>,
}

/// Вид структуры (тип из `structure_type`).
#[derive(Debug, Clone)]
pub enum Kind {
    BuriedTreasure,
    DesertPyramid,
    JungleTemple,
    SwampHut,
    /// Тип, который ещё не портирован.
    Unsupported(String),
}

#[derive(Debug, Clone)]
pub struct Structure {
    pub id: String,
    pub kind: Kind,
    pub biomes: BTreeSet<String>,
    pub step: String,
    pub terrain_adaptation: String,
}

impl Structure {
    pub fn load(data: &DataDir, id: &str) -> Result<Self> {
        let json = data.worldgen("structure", id)?;
        let kind = match json.get("type").and_then(Value::as_str).ok_or("type")? {
            "minecraft:buried_treasure" => Kind::BuriedTreasure,
            "minecraft:desert_pyramid" => Kind::DesertPyramid,
            "minecraft:jungle_temple" => Kind::JungleTemple,
            "minecraft:swamp_hut" => Kind::SwampHut,
            other => Kind::Unsupported(other.to_string()),
        };
        Ok(Self {
            id: id.to_string(),
            kind,
            biomes: biome_set(data, json.get("biomes").ok_or("biomes")?)?,
            step: json
                .get("step")
                .and_then(Value::as_str)
                .unwrap_or("surface_structures")
                .to_string(),
            terrain_adaptation: json
                .get("terrain_adaptation")
                .and_then(Value::as_str)
                .unwrap_or("none")
                .to_string(),
        })
    }

    pub fn is_supported(&self) -> bool {
        !matches!(self.kind, Kind::Unsupported(_))
    }

    /// `Structure.onTopOfChunkCenter`.
    fn on_top_of_chunk_center(ctx: &GenContext, map: Heightmap) -> (i32, i32, i32) {
        let (x, z) = (ctx.min_block_x() + 8, ctx.min_block_z() + 8);
        (x, ctx.generator.first_occupied_height(x, z, map), z)
    }

    /// `findGenerationPoint`.
    fn find_generation_point(&self, ctx: &mut GenContext) -> Option<Stub> {
        match &self.kind {
            Kind::BuriedTreasure => {
                let position = Self::on_top_of_chunk_center(ctx, Heightmap::OceanFloorWg);
                Some(Stub {
                    position,
                    build: Box::new(|ctx, builder| {
                        let (x, z) = (ctx.min_block_x() + 9, ctx.min_block_z() + 9);
                        builder.add(Piece::plain("btp", 0, BoundingBox::new(x, 90, z, x, 90, z)));
                    }),
                })
            }
            Kind::DesertPyramid => self.single_piece(ctx, 21, 21, |random, x, z| {
                Piece::scattered("tedp", x, 64, z, 21, 15, 21, random_horizontal(random))
            }),
            Kind::JungleTemple => self.single_piece(ctx, 12, 15, |random, x, z| {
                Piece::scattered("tejp", x, 64, z, 12, 10, 15, random_horizontal(random))
            }),
            Kind::SwampHut => {
                let position = Self::on_top_of_chunk_center(ctx, Heightmap::WorldSurfaceWg);
                Some(Stub {
                    position,
                    build: Box::new(|ctx, builder| {
                        let (x, z) = (ctx.min_block_x(), ctx.min_block_z());
                        let direction = random_horizontal(&mut ctx.random);
                        builder.add(Piece::scattered("tesh", x, 64, z, 7, 7, 9, direction));
                    }),
                })
            }
            Kind::Unsupported(t) => panic!("структура типа {t} не портирована"),
        }
    }

    /// `SinglePieceStructure.findGenerationPoint`.
    fn single_piece(
        &self,
        ctx: &mut GenContext,
        width: i32,
        depth: i32,
        constructor: fn(&mut WorldgenRandom<LegacyRandom>, i32, i32) -> Piece,
    ) -> Option<Stub> {
        if ctx.lowest_y(width, depth) < ctx.generator.sea_level() {
            return None;
        }
        let position = Self::on_top_of_chunk_center(ctx, Heightmap::WorldSurfaceWg);
        Some(Stub {
            position,
            build: Box::new(move |ctx, builder| {
                let (x, z) = (ctx.min_block_x(), ctx.min_block_z());
                builder.add(constructor(&mut ctx.random, x, z));
            }),
        })
    }

    /// `Structure.generate`: старт или `None` (недопустимый старт).
    pub fn generate(&self, generator: &Generator, chunk_x: i32, chunk_z: i32) -> Option<Start> {
        let mut ctx = GenContext::new(generator, chunk_x, chunk_z);
        let stub = self.find_generation_point(&mut ctx)?;
        let (x, y, z) = stub.position;
        let biome = generator.noise_biome(x >> 2, y >> 2, z >> 2);
        if !self.biomes.contains(biome) {
            return None;
        }
        let mut builder = PiecesBuilder::default();
        (stub.build)(&mut ctx, &mut builder);
        if builder.pieces.is_empty() {
            return None;
        }
        Some(Start {
            structure: self.id.clone(),
            chunk: (chunk_x, chunk_z),
            pieces: builder.pieces,
        })
    }
}

/// `Direction.Plane.HORIZONTAL.getRandomDirection`.
pub fn random_horizontal(random: &mut impl Random) -> Dir {
    Dir::HORIZONTAL[random.next_int_bounded(4) as usize]
}

/// `StructureStart`.
#[derive(Debug, Clone)]
pub struct Start {
    pub structure: String,
    pub chunk: (i32, i32),
    pub pieces: Vec<Piece>,
}

impl Start {
    /// `StructureStart.getBoundingBox` (без поправок `adjustBoundingBox`).
    pub fn bounding_box(&self) -> BoundingBox {
        let mut it = self.pieces.iter();
        let mut b = it.next().expect("нет частей").bbox;
        for p in it {
            b.encapsulate(&p.bbox);
        }
        b
    }
}

/// Все структуры мира и их стартовые чанки.
pub struct Structures {
    pub by_id: std::collections::HashMap<String, Structure>,
}

impl Structures {
    pub fn load(data: &DataDir, sets: &[StructureSet]) -> Result<Self> {
        let mut by_id = std::collections::HashMap::new();
        for set in sets {
            for e in &set.structures {
                if !by_id.contains_key(&e.structure) {
                    by_id.insert(e.structure.clone(), Structure::load(data, &e.structure)?);
                }
            }
        }
        Ok(Self { by_id })
    }

    /// `createStructures` для набора: все ли его структуры портированы.
    pub fn set_supported(&self, set: &StructureSet) -> bool {
        set.structures
            .iter()
            .all(|e| self.by_id[&e.structure].is_supported())
    }

    /// `ChunkGenerator.createStructures` для одного набора и структурного чанка.
    pub fn create_for_set(
        &self,
        generator: &Generator,
        set: &StructureSet,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Option<Start> {
        let try_generate = |entry: &super::placement::Entry| {
            self.by_id[&entry.structure].generate(generator, chunk_x, chunk_z)
        };
        if set.structures.len() == 1 {
            return try_generate(&set.structures[0]);
        }
        let mut options: Vec<&super::placement::Entry> = set.structures.iter().collect();
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(generator.seed, chunk_x, chunk_z);
        let mut total: i32 = options.iter().map(|o| o.weight).sum();
        while !options.is_empty() {
            let mut choice = random.next_int_bounded(total);
            let mut index = 0;
            for option in &options {
                choice -= option.weight;
                if choice < 0 {
                    break;
                }
                index += 1;
            }
            let selected = options[index];
            if let Some(start) = try_generate(selected) {
                return Some(start);
            }
            options.remove(index);
            total -= selected.weight;
        }
        None
    }
}
