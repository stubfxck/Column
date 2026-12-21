//! Генерация стартов структур (`Structure.generate`, `ChunkGenerator.createStructures`).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use serde_json::Value;

use super::bbox::{BoundingBox, Dir};
use super::piece::{Piece, PiecesBuilder, TemplateExtra};
use super::placement::{StructureSet, biome_set};
use crate::biome_source::{ClimateSampler, MultiNoiseBiomes};
use crate::climate::Searcher;
use crate::data::{DataDir, Result};
use crate::features::level::{BlockData, Heightmap};
use crate::features::template::{Mirror, Rotation, Template};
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
    data: &'a DataDir,
    blocks: &'a BlockData,
    templates: RefCell<HashMap<String, Arc<Template>>>,
}

impl<'a> Generator<'a> {
    pub fn new(
        world: &'a WorldNoise,
        biomes: &'a MultiNoiseBiomes,
        seed: i64,
        data: &'a DataDir,
        blocks: &'a BlockData,
    ) -> Self {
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
            data,
            blocks,
            templates: RefCell::new(HashMap::new()),
        }
    }

    /// Шаблон постройки по идентификатору (кэшируется).
    pub fn template(&self, id: &str) -> Arc<Template> {
        if let Some(t) = self.templates.borrow().get(id) {
            return t.clone();
        }
        let t = Template::load(self.data, self.blocks, id)
            .unwrap_or_else(|e| panic!("шаблон {id}: {e}"));
        self.templates
            .borrow_mut()
            .insert(id.to_string(), t.clone());
        t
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

    /// `Structure.getLowestY` от угла чанка.
    pub fn lowest_y(&self, size_x: i32, size_z: i32) -> i32 {
        self.lowest_y_at(self.min_block_x(), self.min_block_z(), size_x, size_z)
    }

    fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.generator
            .first_occupied_height(x, z, Heightmap::WorldSurfaceWg)
    }

    /// `Structure.getMeanFirstOccupiedHeight(context, minX, sizeX, minZ, sizeZ)`.
    pub fn mean_first_occupied_height(
        &self,
        min_x: i32,
        size_x: i32,
        min_z: i32,
        size_z: i32,
    ) -> i32 {
        let h = |x, z| self.surface_height(x, z);
        (h(min_x, min_z)
            + h(min_x, min_z + size_z)
            + h(min_x + size_x, min_z)
            + h(min_x + size_x, min_z + size_z))
            / 4
    }

    /// `Structure.getLowestY(context, minX, minZ, sizeX, sizeZ)`: самый низкий из четырёх углов.
    pub fn lowest_y_at(&self, min_x: i32, min_z: i32, size_x: i32, size_z: i32) -> i32 {
        let h = |x, z| self.surface_height(x, z);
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
    Igloo,
    Shipwreck {
        beached: bool,
    },
    OceanRuin {
        cold: bool,
        large_probability: f32,
        cluster_probability: f32,
    },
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
            "minecraft:igloo" => Kind::Igloo,
            "minecraft:shipwreck" => Kind::Shipwreck {
                beached: json["is_beached"].as_bool().ok_or("is_beached")?,
            },
            "minecraft:ocean_ruin" => Kind::OceanRuin {
                cold: json["biome_temp"].as_str() == Some("cold"),
                large_probability: json["large_probability"]
                    .as_f64()
                    .ok_or("large_probability")? as f32,
                cluster_probability: json["cluster_probability"]
                    .as_f64()
                    .ok_or("cluster_probability")? as f32,
            },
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
            Kind::Igloo => {
                let position = Self::on_top_of_chunk_center(ctx, Heightmap::WorldSurfaceWg);
                Some(Stub {
                    position,
                    build: Box::new(|ctx, builder| {
                        let start = (ctx.min_block_x(), 90, ctx.min_block_z());
                        let rotation = Rotation::random(&mut ctx.random);
                        add_igloo_pieces(ctx, start, rotation, builder);
                    }),
                })
            }
            Kind::Shipwreck { beached } => {
                let beached = *beached;
                let map = if beached {
                    Heightmap::WorldSurfaceWg
                } else {
                    Heightmap::OceanFloorWg
                };
                let position = Self::on_top_of_chunk_center(ctx, map);
                Some(Stub {
                    position,
                    build: Box::new(move |ctx, builder| build_shipwreck(ctx, builder, beached)),
                })
            }
            Kind::OceanRuin {
                cold,
                large_probability,
                cluster_probability,
            } => {
                let (cold, large, cluster) = (*cold, *large_probability, *cluster_probability);
                let position = Self::on_top_of_chunk_center(ctx, Heightmap::OceanFloorWg);
                Some(Stub {
                    position,
                    build: Box::new(move |ctx, builder| {
                        let offset = (ctx.min_block_x(), 90, ctx.min_block_z());
                        let rotation = Rotation::random(&mut ctx.random);
                        add_ocean_ruin_pieces(ctx, offset, rotation, builder, cold, large, cluster);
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

/// `Util.getRandom(array, random)`.
fn pick<'a, T>(items: &'a [T], random: &mut impl Random) -> &'a T {
    &items[random.next_int_bounded(items.len() as i32) as usize]
}

/// `Mth.nextInt(random, min, max)`.
fn next_int_between(random: &mut impl Random, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        random.next_int_bounded(max - min + 1) + min
    }
}

/// `IglooPieces.addPieces`.
fn add_igloo_pieces(
    ctx: &mut GenContext,
    position: (i32, i32, i32),
    rotation: Rotation,
    builder: &mut PiecesBuilder,
) {
    const TOP: &str = "minecraft:igloo/top";
    const MIDDLE: &str = "minecraft:igloo/middle";
    const BOTTOM: &str = "minecraft:igloo/bottom";
    let pivot = |id: &str| match id {
        TOP => (3, 5, 5),
        MIDDLE => (1, 3, 1),
        _ => (3, 6, 7),
    };
    let offset = |id: &str| match id {
        TOP => (0, 0, 0),
        MIDDLE => (2, -3, 4),
        _ => (0, -3, -2),
    };
    let add = |ctx: &GenContext, builder: &mut PiecesBuilder, id: &str, depth: i32| {
        let o = offset(id);
        let at = (position.0 + o.0, position.1 + o.1 - depth, position.2 + o.2);
        let template = ctx.generator.template(id);
        builder.add(Piece::template(
            "iglu",
            0,
            &template,
            id,
            at,
            rotation,
            Mirror::None,
            pivot(id),
            TemplateExtra::Igloo,
        ));
    };
    if ctx.random.next_double() < 0.5 {
        let depth = ctx.random.next_int_bounded(8) + 4;
        add(ctx, builder, BOTTOM, depth * 3);
        for i in 0..depth - 1 {
            add(ctx, builder, MIDDLE, i * 3);
        }
    }
    add(ctx, builder, TOP, 0);
}

const SHIPWRECK_BEACHED: [&str; 11] = [
    "with_mast",
    "sideways_full",
    "sideways_fronthalf",
    "sideways_backhalf",
    "rightsideup_full",
    "rightsideup_fronthalf",
    "rightsideup_backhalf",
    "with_mast_degraded",
    "rightsideup_full_degraded",
    "rightsideup_fronthalf_degraded",
    "rightsideup_backhalf_degraded",
];

const SHIPWRECK_OCEAN: [&str; 20] = [
    "with_mast",
    "upsidedown_full",
    "upsidedown_fronthalf",
    "upsidedown_backhalf",
    "sideways_full",
    "sideways_fronthalf",
    "sideways_backhalf",
    "rightsideup_full",
    "rightsideup_fronthalf",
    "rightsideup_backhalf",
    "with_mast_degraded",
    "upsidedown_full_degraded",
    "upsidedown_fronthalf_degraded",
    "upsidedown_backhalf_degraded",
    "sideways_full_degraded",
    "sideways_fronthalf_degraded",
    "sideways_backhalf_degraded",
    "rightsideup_full_degraded",
    "rightsideup_fronthalf_degraded",
    "rightsideup_backhalf_degraded",
];

/// `ShipwreckStructure.generatePieces`.
fn build_shipwreck(ctx: &mut GenContext, builder: &mut PiecesBuilder, beached: bool) {
    let rotation = Rotation::random(&mut ctx.random);
    let offset = (ctx.min_block_x(), 90, ctx.min_block_z());
    let name = if beached {
        *pick(&SHIPWRECK_BEACHED, &mut ctx.random)
    } else {
        *pick(&SHIPWRECK_OCEAN, &mut ctx.random)
    };
    let id = format!("minecraft:shipwreck/{name}");
    let template = ctx.generator.template(&id);
    let mut piece = Piece::template(
        "shipwreck",
        0,
        &template,
        &id,
        offset,
        rotation,
        Mirror::None,
        (4, 0, 15),
        TemplateExtra::Shipwreck {
            beached,
            height_adjusted: false,
        },
    );
    let size = template.size();
    if size.0 > 32 || size.1 > 32 {
        let bb = piece.bbox;
        let height = if beached {
            // В ванили аргументы переданы в порядке (minX, xSpan, minZ, zSpan) в метод (minX, minZ, sizeX, sizeZ).
            let min_y = ctx.lowest_y_at(bb.min_x, bb.x_span(), bb.min_z, bb.z_span());
            min_y - size.1 / 2 - ctx.random.next_int_bounded(3)
        } else {
            ctx.mean_first_occupied_height(bb.min_x, bb.x_span(), bb.min_z, bb.z_span())
        };
        if let super::piece::PieceData::Template {
            position, extra, ..
        } = &mut piece.data
        {
            position.1 = height;
            if let TemplateExtra::Shipwreck {
                height_adjusted, ..
            } = extra
            {
                *height_adjusted = true;
            }
        }
    }
    builder.add(piece);
}

const WARM_RUINS: [&str; 8] = [
    "warm_1", "warm_2", "warm_3", "warm_4", "warm_5", "warm_6", "warm_7", "warm_8",
];
const BIG_WARM_RUINS: [&str; 4] = ["big_warm_4", "big_warm_5", "big_warm_6", "big_warm_7"];

fn ruin_variants(kind: &str, large: bool) -> Vec<String> {
    if large {
        [1, 2, 3, 8]
            .iter()
            .map(|n| format!("big_{kind}_{n}"))
            .collect()
    } else {
        (1..=8).map(|n| format!("{kind}_{n}")).collect()
    }
}

/// `OceanRuinPieces.addPieces`.
fn add_ocean_ruin_pieces(
    ctx: &mut GenContext,
    position: (i32, i32, i32),
    rotation: Rotation,
    builder: &mut PiecesBuilder,
    cold: bool,
    large_probability: f32,
    cluster_probability: f32,
) {
    let is_large = ctx.random.next_float() <= large_probability;
    let base_integrity = if is_large { 0.9 } else { 0.8 };
    add_ocean_ruin(
        ctx,
        position,
        rotation,
        builder,
        cold,
        is_large,
        base_integrity,
    );
    if is_large && ctx.random.next_float() <= cluster_probability {
        add_cluster_ruins(ctx, rotation, position, builder, cold);
    }
}

fn add_ocean_ruin(
    ctx: &mut GenContext,
    position: (i32, i32, i32),
    rotation: Rotation,
    builder: &mut PiecesBuilder,
    cold: bool,
    is_large: bool,
    base_integrity: f32,
) {
    let add = |ctx: &GenContext, builder: &mut PiecesBuilder, name: &str, integrity: f32| {
        let id = format!("minecraft:underwater_ruin/{name}");
        let template = ctx.generator.template(&id);
        builder.add(Piece::template(
            "orp",
            0,
            &template,
            &id,
            position,
            rotation,
            Mirror::None,
            (0, 0, 0),
            TemplateExtra::OceanRuin {
                integrity,
                cold,
                large: is_large,
            },
        ));
    };
    if !cold {
        let name = if is_large {
            *pick(&BIG_WARM_RUINS, &mut ctx.random)
        } else {
            *pick(&WARM_RUINS, &mut ctx.random)
        };
        add(ctx, builder, name, base_integrity);
    } else {
        let bricks = ruin_variants("brick", is_large);
        let cracked = ruin_variants("cracked", is_large);
        let mossy = ruin_variants("mossy", is_large);
        let idx = ctx.random.next_int_bounded(bricks.len() as i32) as usize;
        add(ctx, builder, &bricks[idx], base_integrity);
        add(ctx, builder, &cracked[idx], 0.7);
        add(ctx, builder, &mossy[idx], 0.5);
    }
}

/// `OceanRuinPieces.addClusterRuins`.
fn add_cluster_ruins(
    ctx: &mut GenContext,
    rotation: Rotation,
    p: (i32, i32, i32),
    builder: &mut PiecesBuilder,
    cold: bool,
) {
    use crate::features::template::transform_pos;
    let parent_pos = (p.0, 90, p.2);
    let corner = transform_pos((15, 0, 15), Mirror::None, rotation, (0, 0, 0));
    let parent_corner = (
        corner.0 + parent_pos.0,
        corner.1 + parent_pos.1,
        corner.2 + parent_pos.2,
    );
    let from_corners =
        |a: (i32, i32, i32), b: (i32, i32, i32)| BoundingBox::new(a.0, a.1, a.2, b.0, b.1, b.2);
    let parent_bb = from_corners(parent_pos, parent_corner);
    let origin = (
        parent_pos.0.min(parent_corner.0),
        parent_pos.1,
        parent_pos.2.min(parent_corner.2),
    );
    let random = &mut ctx.random;
    let mut all = Vec::with_capacity(8);
    let n = |random: &mut WorldgenRandom<LegacyRandom>, a, b| next_int_between(random, a, b);
    let mut push = |x: i32, z: i32| all.push((origin.0 + x, origin.1, origin.2 + z));
    push(-16 + n(random, 1, 8), 16 + n(random, 1, 7));
    push(-16 + n(random, 1, 8), n(random, 1, 7));
    push(-16 + n(random, 1, 8), -16 + n(random, 4, 8));
    push(n(random, 1, 7), 16 + n(random, 1, 7));
    push(n(random, 1, 7), -16 + n(random, 4, 6));
    push(16 + n(random, 1, 7), 16 + n(random, 3, 8));
    push(16 + n(random, 1, 7), n(random, 1, 7));
    push(16 + n(random, 1, 7), -16 + n(random, 4, 8));
    let ruins = next_int_between(random, 4, 8);
    for _ in 0..ruins {
        if all.is_empty() {
            continue;
        }
        let idx = ctx.random.next_int_bounded(all.len() as i32) as usize;
        let pos = all.remove(idx);
        let next_rotation = Rotation::random(&mut ctx.random);
        let c = transform_pos((5, 0, 6), Mirror::None, next_rotation, (0, 0, 0));
        let next_corner = (c.0 + pos.0, c.1 + pos.1, c.2 + pos.2);
        let next_bb = from_corners(pos, next_corner);
        if !next_bb.intersects(&parent_bb) {
            add_ocean_ruin(ctx, pos, next_rotation, builder, cold, false, 0.8);
        }
    }
}
