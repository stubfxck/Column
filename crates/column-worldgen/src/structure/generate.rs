//! Генерация стартов структур (`Structure.generate`, `ChunkGenerator.createStructures`).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use serde_json::Value;

use super::bbox::{BoundingBox, Dir};
use super::piece::{
    Piece, PieceData, PiecesBuilder, PortalProperties, TemplateExtra, VerticalPlacement,
};
use super::placement::{StructureSet, biome_set};
use crate::biome_source::{ClimateSampler, MultiNoiseBiomes};
use crate::climate::Searcher;
use crate::data::{DataDir, Result};
use crate::features::climate::{Climate, ClimateNoise};
use crate::features::level::{BlockData, Heightmap};
use crate::features::template::{Mirror, Rotation, Template};
use crate::noise_chunk::{NoiseChunk, WorldNoise};
use crate::random::{LegacyRandom, Random, WorldgenRandom};
use crate::simplex::PerlinSimplexNoise;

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
    climate_noise: ClimateNoise,
    biome_info: PerlinSimplexNoise,
    climates: RefCell<HashMap<String, Climate>>,
    pools: super::jigsaw::Pools,
    /// Итоговые списки процессоров элементов пула: ключом служат адрес элемента и `keepJigsaws`.
    processor_cache:
        RefCell<HashMap<(usize, bool), Arc<Vec<crate::features::template::Processor>>>>,
    placed_cache: RefCell<HashMap<String, Arc<crate::features::placement::PlacedFeature>>>,
    mineshaft_blocking: RefCell<Option<Arc<std::collections::HashSet<String>>>>,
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
            climate_noise: ClimateNoise::new(),
            biome_info: PerlinSimplexNoise::new(&mut LegacyRandom::new(2345), &[0]),
            climates: RefCell::new(HashMap::new()),
            pools: super::jigsaw::Pools::default(),
            processor_cache: RefCell::new(HashMap::new()),
            placed_cache: RefCell::new(HashMap::new()),
            mineshaft_blocking: RefCell::new(None),
        }
    }

    /// Шаблон постройки по идентификатору (кэшируется).
    pub fn template(&self, id: &str) -> Arc<Template> {
        if let Some(t) = self.templates.borrow().get(id) {
            return t.clone();
        }
        let shared = &self.world.parts.templates;
        if let Some(t) = shared.lock().expect("шаблоны").get(id) {
            let t = t.clone();
            self.templates.borrow_mut().insert(id.to_string(), t.clone());
            return t;
        }
        // Отсутствующий в данных шаблон ванили равен пустому (`getOrCreate`).
        let t = if self.data.has_structure(id) {
            Template::load(self.data, self.blocks, id)
                .unwrap_or_else(|e| panic!("шаблон {id}: {e}"))
        } else {
            Arc::new(Template::empty())
        };
        let t = shared
            .lock()
            .expect("шаблоны")
            .entry(id.to_string())
            .or_insert(t)
            .clone();
        self.templates
            .borrow_mut()
            .insert(id.to_string(), t.clone());
        t
    }

    /// Размещенная фича по идентификатору (кэшируется).
    pub fn placed_feature(&self, id: &str) -> Arc<crate::features::placement::PlacedFeature> {
        if let Some(p) = self.placed_cache.borrow().get(id) {
            return p.clone();
        }
        let vert = crate::features::providers::Vertical {
            min_y: self.min_y(),
            height: self.height(),
        };
        let loader = crate::features::loader::Loader::new(self.data, self.blocks, vert);
        let placed = loader
            .placed_by_id(id)
            .unwrap_or_else(|e| panic!("размещенная фича {id}: {e}"));
        self.placed_cache
            .borrow_mut()
            .insert(id.to_string(), placed.clone());
        placed
    }

    /// Кэш итоговых списков процессоров элементов пула.
    pub fn element_processors(
        &self,
        key: (usize, bool),
        build: impl FnOnce() -> Vec<crate::features::template::Processor>,
    ) -> Arc<Vec<crate::features::template::Processor>> {
        if let Some(p) = self.processor_cache.borrow().get(&key) {
            return p.clone();
        }
        let list = Arc::new(build());
        self.processor_cache.borrow_mut().insert(key, list.clone());
        list
    }

    pub fn blocks(&self) -> &'a BlockData {
        self.blocks
    }

    /// Биомы тега `minecraft:mineshaft_blocking` (полные идентификаторы).
    pub fn mineshaft_blocking(&self) -> Arc<std::collections::HashSet<String>> {
        let mut cache = self.mineshaft_blocking.borrow_mut();
        cache
            .get_or_insert_with(|| {
                let list = self
                    .data
                    .biome_tag("minecraft:mineshaft_blocking")
                    .expect("тег mineshaft_blocking");
                Arc::new(list.iter().map(|b| crate::data::full_id(b)).collect())
            })
            .clone()
    }

    pub fn data(&self) -> &'a DataDir {
        self.data
    }

    pub fn jigsaw_pools(&self) -> &super::jigsaw::Pools {
        &self.pools
    }

    /// Высота мира (`LevelHeightAccessor.getHeight`).
    pub fn height(&self) -> i32 {
        self.world.settings.height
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

    /// `Biome.coldEnoughToSnow` для биома `id` (полный идентификатор).
    pub fn cold_enough_to_snow(&self, id: &str, pos: (i32, i32, i32)) -> bool {
        let mut cache = self.climates.borrow_mut();
        if !cache.contains_key(id) {
            let json = self
                .data
                .worldgen("biome", id)
                .unwrap_or_else(|e| panic!("биом {id}: {e}"));
            let climate = Climate::parse(&json).unwrap_or_else(|e| panic!("биом {id}: {e}"));
            cache.insert(id.to_string(), climate);
        }
        cache[id].cold_enough_to_snow(&self.climate_noise, &self.biome_info, pos, self.sea_level())
    }

    /// `ChunkGenerator.getBaseColumn`: состояния шумового столбца с `min_y`.
    pub fn base_column(&self, x: i32, z: i32) -> Vec<crate::noise_chunk::BlockId> {
        NoiseChunk::base_column(self.world, x, z)
    }

    /// Идентификаторы воздуха, воды и лавы.
    pub fn fluid_ids(&self) -> (u16, u16, u16) {
        (self.air, self.water, self.lava)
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

    /// `getLowestYIn5by5BoxOffset7Blocks`: начало особняка и города Края. Ниже 60 они не
    /// ставятся.
    pub fn start_on_five_by_five(&self, rotation: Rotation) -> Option<(i32, i32, i32)> {
        let (size_x, size_z) = match rotation {
            Rotation::None => (5, 5),
            Rotation::Clockwise90 => (-5, 5),
            Rotation::Clockwise180 => (-5, -5),
            Rotation::Counterclockwise90 => (5, -5),
        };
        let (x, z) = (self.min_block_x() + 7, self.min_block_z() + 7);
        let y = self.lowest_y_at(x, z, size_x, size_z);
        (y >= 60).then_some((x, y, z))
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

    /// `Structure.getLowestY(context, minX, minZ, sizeX, sizeZ)`: самый низкий из четырех углов.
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

/// `RuinedPortalStructure.Setup`.
#[derive(Debug, Clone)]
pub struct PortalSetup {
    pub placement: VerticalPlacement,
    pub air_pocket_probability: f32,
    pub mossiness: f32,
    pub overgrown: bool,
    pub vines: bool,
    pub can_be_cold: bool,
    pub replace_with_blackstone: bool,
    pub weight: f32,
}

impl PortalSetup {
    fn parse(v: &Value) -> Result<Self> {
        let f = |k: &str| {
            v.get(k)
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .ok_or(format!("setup.{k}"))
        };
        let b = |k: &str| {
            v.get(k)
                .and_then(Value::as_bool)
                .ok_or(format!("setup.{k}"))
        };
        Ok(Self {
            placement: v
                .get("placement")
                .and_then(Value::as_str)
                .and_then(VerticalPlacement::parse)
                .ok_or("setup.placement")?,
            air_pocket_probability: f("air_pocket_probability")?,
            mossiness: f("mossiness")?,
            overgrown: b("overgrown")?,
            vines: b("vines")?,
            can_be_cold: b("can_be_cold")?,
            replace_with_blackstone: b("replace_with_blackstone")?,
            weight: f("weight")?,
        })
    }
}

/// Вид структуры (тип из `structure_type`).
#[derive(Debug, Clone)]
pub enum Kind {
    BuriedTreasure,
    DesertPyramid,
    JungleTemple,
    SwampHut,
    Igloo,
    /// Биомы, допустимые вокруг монумента (`REQUIRED_OCEAN_MONUMENT_SURROUNDING`).
    OceanMonument(BTreeSet<String>),
    Jigsaw(Box<super::jigsaw::Params>),
    WoodlandMansion,
    EndCity,
    Stronghold,
    Mineshaft {
        mesa: bool,
    },
    RuinedPortal {
        setups: Vec<PortalSetup>,
    },
    Shipwreck {
        beached: bool,
    },
    OceanRuin {
        cold: bool,
        large_probability: f32,
        cluster_probability: f32,
    },
    Fortress,
    /// `NetherFossilStructure`: высота старта (провайдер высоты, разбирается при создании старта).
    NetherFossil {
        height: Value,
    },
    /// Тип, который еще не портирован.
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
            "minecraft:woodland_mansion" => Kind::WoodlandMansion,
            "minecraft:end_city" => Kind::EndCity,
            "minecraft:fortress" => Kind::Fortress,
            "minecraft:ocean_monument" => Kind::OceanMonument(biome_set(
                data,
                &Value::String("#minecraft:required_ocean_monument_surrounding".into()),
            )?),
            "minecraft:stronghold" => Kind::Stronghold,
            "minecraft:jigsaw" => Kind::Jigsaw(Box::new(super::jigsaw::Params::parse(&json)?)),
            "minecraft:mineshaft" => Kind::Mineshaft {
                mesa: json["mineshaft_type"].as_str() == Some("mesa"),
            },
            "minecraft:ruined_portal" => {
                let setups = json
                    .get("setups")
                    .and_then(Value::as_array)
                    .ok_or("setups")?
                    .iter()
                    .map(PortalSetup::parse)
                    .collect::<Result<Vec<_>>>()?;
                Kind::RuinedPortal { setups }
            }
            "minecraft:nether_fossil" => Kind::NetherFossil {
                height: json.get("height").cloned().ok_or("height")?,
            },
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
            Kind::OceanMonument(surrounding) => {
                // `getBiomesWithin(x, sea_level, z, 29)`: все кварты в кубе должны быть океаном или рекой.
                let x = ctx.min_block_x() + 9;
                let z = ctx.min_block_z() + 9;
                let sea = ctx.generator.sea_level();
                let (x0, x1) = ((x - 29) >> 2, (x + 29) >> 2);
                let (y0, y1) = ((sea - 29) >> 2, (sea + 29) >> 2);
                let (z0, z1) = ((z - 29) >> 2, (z + 29) >> 2);
                for qz in z0..=z1 {
                    for qx in x0..=x1 {
                        for qy in y0..=y1 {
                            if !surrounding.contains(ctx.generator.noise_biome(qx, qy, qz)) {
                                return None;
                            }
                        }
                    }
                }
                let position = Self::on_top_of_chunk_center(ctx, Heightmap::OceanFloorWg);
                Some(Stub {
                    position,
                    build: Box::new(|ctx, builder| {
                        // `createTopPiece`: часть-здание 58x23x58; комнаты составляют внутренность части.
                        let west = ctx.min_block_x() - 29;
                        let north = ctx.min_block_z() - 29;
                        let direction = random_horizontal(&mut ctx.random);
                        let bbox = Piece::make_bounding_box(west, 39, north, direction, 58, 23, 58);
                        let monument = super::monument::build(&mut ctx.random, bbox, direction);
                        builder.add(Piece {
                            kind: "omb",
                            bbox,
                            orientation: Some(direction),
                            gen_depth: 0,
                            data: PieceData::Monument(Box::new(monument)),
                        });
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
            Kind::RuinedPortal { setups } => find_ruined_portal(ctx, setups),
            Kind::Mineshaft { mesa } => Some(find_mineshaft(ctx, *mesa)),
            Kind::WoodlandMansion => super::mansion::find_generation_point(ctx),
            Kind::EndCity => super::end_city::find_generation_point(ctx),
            Kind::Fortress => Some(Stub {
                position: (ctx.min_block_x(), 64, ctx.min_block_z()),
                build: Box::new(|ctx, out| {
                    let (x, z) = (ctx.min_block_x() + 2, ctx.min_block_z() + 2);
                    out.pieces = super::fortress::generate(&mut ctx.random, x, z).pieces;
                }),
            }),
            Kind::Jigsaw(params) => super::jigsaw::find_generation_point(ctx, params),
            Kind::Stronghold => Some(Stub {
                position: (ctx.min_block_x(), 0, ctx.min_block_z()),
                build: Box::new(build_stronghold),
            }),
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
            Kind::NetherFossil { height } => find_nether_fossil(ctx, height),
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
    /// Подходит ли биом в точке постройки.
    fn fits(&self, generator: &Generator, (x, y, z): (i32, i32, i32)) -> bool {
        self.biomes
            .contains(generator.noise_biome(x >> 2, y >> 2, z >> 2))
    }

    pub fn generate(&self, generator: &Generator, chunk_x: i32, chunk_z: i32) -> Option<Start> {
        let mut ctx = GenContext::new(generator, chunk_x, chunk_z);
        let stub = self.find_generation_point(&mut ctx)?;
        if !self.fits(generator, stub.position) {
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
            inflate: if self.terrain_adaptation == "none" {
                0
            } else {
                12
            },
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
    /// Поправка `Structure.adjustBoundingBox`: 12 блоков при подгонке рельефа.
    pub inflate: i32,
}

impl Start {
    /// `StructureStart.getBoundingBox`: объединение частей, расширенное `adjustBoundingBox`.
    pub fn bounding_box(&self) -> BoundingBox {
        let mut it = self.pieces.iter();
        let mut b = it.next().expect("нет частей").bbox;
        for p in it {
            b.encapsulate(&p.bbox);
        }
        b.inflated_by(self.inflate, self.inflate, self.inflate)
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
    /// Проходит ли структура проверку точки и биома в этом чанке (`findValidGenerationPoint`).
    /// Прошедшей хватает для старта: части у такой постройки всегда найдутся.
    pub(super) fn possible(
        &self,
        generator: &Generator,
        id: &str,
        chunk_x: i32,
        chunk_z: i32,
    ) -> bool {
        let structure = &self.by_id[id];
        let mut ctx = GenContext::new(generator, chunk_x, chunk_z);
        structure
            .find_generation_point(&mut ctx)
            .is_some_and(|stub| structure.fits(generator, stub.position))
    }

    /// Какая структура набора начнется в чанке, без сборки ее частей.
    pub(super) fn pick_for_set<'a>(
        &self,
        generator: &Generator,
        set: &'a StructureSet,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Option<&'a str> {
        weighted(generator.seed, set, chunk_x, chunk_z, |id| {
            self.possible(generator, id, chunk_x, chunk_z)
                .then_some(())
        })
        .map(|(id, ())| id)
    }

    pub fn create_for_set(
        &self,
        generator: &Generator,
        set: &StructureSet,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Option<Start> {
        weighted(generator.seed, set, chunk_x, chunk_z, |id| {
            self.by_id[id].generate(generator, chunk_x, chunk_z)
        })
        .map(|(_, start)| start)
    }
}

/// Выбор структуры набора по весам (`ChunkGenerator.createStructures`): неудавшаяся выбывает, и
/// жребий тянется снова.
fn weighted<T>(
    seed: i64,
    set: &StructureSet,
    chunk_x: i32,
    chunk_z: i32,
    mut attempt: impl FnMut(&str) -> Option<T>,
) -> Option<(&str, T)> {
    if let [only] = set.structures.as_slice() {
        return attempt(&only.structure).map(|done| (only.structure.as_str(), done));
    }
    let mut options: Vec<&super::placement::Entry> = set.structures.iter().collect();
    let mut random = WorldgenRandom::new(LegacyRandom::new(0));
    random.set_large_feature_seed(seed, chunk_x, chunk_z);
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
        if let Some(done) = attempt(&selected.structure) {
            return Some((selected.structure.as_str(), done));
        }
        options.remove(index);
        total -= selected.weight;
    }
    None
}

/// `StrongholdStructure.generatePieces`: попытки повторяются, пока не найдется комната портала.
fn build_stronghold(ctx: &mut GenContext, out: &mut PiecesBuilder) {
    use super::mineshaft::move_below_sea_level;
    use super::stronghold::Layout;
    let mut tries = 0i64;
    loop {
        let seed = ctx.generator.seed.wrapping_add(tries);
        tries += 1;
        ctx.random
            .set_large_feature_seed(seed, ctx.chunk_x, ctx.chunk_z);
        let mut layout = Layout::new(&mut ctx.random, ctx.chunk_x * 16 + 2, ctx.chunk_z * 16 + 2);
        layout.process_pending(&mut ctx.random);
        move_below_sea_level(
            &mut layout.builder,
            ctx.generator.sea_level(),
            ctx.generator.min_y(),
            &mut ctx.random,
            10,
        );
        if !layout.builder.pieces.is_empty() && layout.has_portal_room {
            out.pieces = layout.builder.pieces;
            return;
        }
    }
}

/// `MineshaftStructure.findGenerationPoint`: части строятся сразу, позиция зависит от сдвига.
fn find_mineshaft(ctx: &mut GenContext, mesa: bool) -> Stub {
    use super::mineshaft::{generate_room, move_below_sea_level};
    ctx.random.next_double();
    let start = (ctx.min_block_x() + 8, 50, ctx.min_block_z());
    let mut builder = PiecesBuilder::default();
    generate_room(
        &mut builder,
        &mut ctx.random,
        ctx.chunk_x * 16 + 2,
        ctx.chunk_z * 16 + 2,
        mesa,
    );
    let sea_level = ctx.generator.sea_level();
    let dy = if mesa {
        let center = builder.bounding_box().center();
        let surface = ctx
            .generator
            .base_height(center.0, center.2, Heightmap::WorldSurfaceWg);
        let target = if surface <= sea_level {
            sea_level
        } else {
            next_int_between(&mut ctx.random, sea_level, surface)
        };
        let dy = target - center.1;
        builder.offset_vertically(dy);
        dy
    } else {
        move_below_sea_level(
            &mut builder,
            sea_level,
            ctx.generator.min_y(),
            &mut ctx.random,
            10,
        )
    };
    Stub {
        position: (start.0, start.1 + dy, start.2),
        build: Box::new(move |_, out| out.pieces.extend(builder.pieces)),
    }
}

/// `RuinedPortalStructure.findGenerationPoint`.
fn find_ruined_portal(ctx: &mut GenContext, setups: &[PortalSetup]) -> Option<Stub> {
    const PORTALS: [&str; 10] = [
        "portal_1",
        "portal_2",
        "portal_3",
        "portal_4",
        "portal_5",
        "portal_6",
        "portal_7",
        "portal_8",
        "portal_9",
        "portal_10",
    ];
    const GIANT: [&str; 3] = ["giant_portal_1", "giant_portal_2", "giant_portal_3"];
    let chosen = if setups.len() > 1 {
        let total: f32 = setups.iter().map(|s| s.weight).sum();
        let mut pick = ctx.random.next_float();
        let mut chosen = None;
        for s in setups {
            pick -= s.weight / total;
            if pick < 0.0 {
                chosen = Some(s);
                break;
            }
        }
        chosen.expect("ruined_portal: сумма весов")
    } else {
        &setups[0]
    };
    let setup = chosen.clone();
    let sample = |random: &mut WorldgenRandom<LegacyRandom>, limit: f32| {
        if limit == 0.0 {
            false
        } else if limit == 1.0 {
            true
        } else {
            random.next_float() < limit
        }
    };
    let air_pocket = sample(&mut ctx.random, setup.air_pocket_probability);
    let name = if ctx.random.next_float() < 0.05 {
        GIANT[ctx.random.next_int_bounded(GIANT.len() as i32) as usize]
    } else {
        PORTALS[ctx.random.next_int_bounded(PORTALS.len() as i32) as usize]
    };
    let id = format!("minecraft:ruined_portal/{name}");
    let template = ctx.generator.template(&id);
    let rotation = Rotation::random(&mut ctx.random);
    let mirror = if ctx.random.next_float() < 0.5 {
        Mirror::None
    } else {
        Mirror::FrontBack
    };
    let size = template.size();
    let pivot = (size.0 / 2, 0, size.2 / 2);
    let base = (ctx.chunk_x * 16, 0, ctx.chunk_z * 16);
    let b = template.bounding_box_with(base, rotation, pivot, mirror);
    let bb = BoundingBox::new(b.min.0, b.min.1, b.min.2, b.max.0, b.max.1, b.max.2);
    let center = bb.center();
    let map = if setup.placement == VerticalPlacement::OnOceanFloor {
        Heightmap::OceanFloorWg
    } else {
        Heightmap::WorldSurfaceWg
    };
    let surface_y = ctx.generator.base_height(center.0, center.2, map) - 1;
    let projected_y = find_suitable_y(
        ctx,
        setup.placement,
        air_pocket,
        surface_y,
        bb.y_span(),
        &bb,
        map,
    );
    let origin = (base.0, projected_y, base.2);
    Some(Stub {
        position: origin,
        build: Box::new(move |ctx, builder| {
            let biome = ctx
                .generator
                .noise_biome(origin.0 >> 2, origin.1 >> 2, origin.2 >> 2);
            let cold = setup.can_be_cold && ctx.generator.cold_enough_to_snow(biome, origin);
            let properties = PortalProperties {
                cold,
                mossiness: setup.mossiness,
                air_pocket,
                overgrown: setup.overgrown,
                vines: setup.vines,
                replace_with_blackstone: setup.replace_with_blackstone,
            };
            builder.add(Piece::template(
                "rupo",
                0,
                &template,
                &id,
                origin,
                rotation,
                mirror,
                pivot,
                TemplateExtra::RuinedPortal {
                    placement: setup.placement,
                    properties,
                },
            ));
        }),
    })
}

/// `NetherFossilStructure.findGenerationPoint`.
fn find_nether_fossil(ctx: &mut GenContext, height: &Value) -> Option<Stub> {
    use crate::features::level::flag;
    use crate::features::providers::{HeightProvider, Vertical};
    const FOSSILS: [&str; 14] = [
        "fossil_1",
        "fossil_2",
        "fossil_3",
        "fossil_4",
        "fossil_5",
        "fossil_6",
        "fossil_7",
        "fossil_8",
        "fossil_9",
        "fossil_10",
        "fossil_11",
        "fossil_12",
        "fossil_13",
        "fossil_14",
    ];
    let block_x = ctx.min_block_x() + ctx.random.next_int_bounded(16);
    let block_z = ctx.min_block_z() + ctx.random.next_int_bounded(16);
    let sea_level = ctx.generator.sea_level();
    let min_y = ctx.generator.min_y();
    let vert = Vertical {
        min_y,
        height: ctx.generator.height(),
    };
    let provider = HeightProvider::parse(height, vert).expect("высота окаменелости");
    let mut y = provider.sample(&mut ctx.random);
    let column = ctx.generator.base_column(block_x, block_z);
    let blocks = ctx.generator.blocks();
    let air = ctx.generator.fluid_ids().0;
    // `NoiseColumn.getBlock`: вне столбца воздух.
    let at = |y: i32| -> u16 {
        let i = y - min_y;
        if i >= 0 && (i as usize) < column.len() {
            column[i as usize]
        } else {
            air
        }
    };
    while y > sea_level {
        let current = at(y);
        y -= 1;
        let below = at(y);
        if blocks.has(current, flag::AIR)
            && (blocks.reg.name(below) == "minecraft:soul_sand"
                || blocks.has(below, flag::STURDY_UP))
        {
            break;
        }
    }
    if y <= sea_level {
        return None;
    }
    let position = (block_x, y, block_z);
    Some(Stub {
        position,
        build: Box::new(move |ctx, builder| {
            let rotation = Rotation::random(&mut ctx.random);
            let name = *pick(&FOSSILS, &mut ctx.random);
            let id = format!("minecraft:nether_fossils/{name}");
            let template = ctx.generator.template(&id);
            builder.add(Piece::template(
                "nefos",
                0,
                &template,
                &id,
                position,
                rotation,
                Mirror::None,
                (0, 0, 0),
                TemplateExtra::NetherFossil,
            ));
        }),
    })
}

/// `RuinedPortalStructure.findSuitableY`.
fn find_suitable_y(
    ctx: &mut GenContext,
    placement: VerticalPlacement,
    _air_pocket: bool,
    surface_y: i32,
    y_span: i32,
    bb: &BoundingBox,
    map: Heightmap,
) -> i32 {
    let min_y = ctx.generator.min_y() + 15;
    let within = |random: &mut WorldgenRandom<LegacyRandom>, min_preferred: i32, max: i32| {
        if min_preferred < max {
            next_int_between(random, min_preferred, max)
        } else {
            max
        }
    };
    let new_y = match placement {
        VerticalPlacement::InMountain => within(&mut ctx.random, 70, surface_y - y_span),
        VerticalPlacement::Underground => within(&mut ctx.random, min_y, surface_y - y_span),
        VerticalPlacement::PartlyBuried => {
            surface_y - y_span + next_int_between(&mut ctx.random, 2, 8)
        }
        VerticalPlacement::InNether => {
            if _air_pocket {
                next_int_between(&mut ctx.random, 32, 100)
            } else if ctx.random.next_float() < 0.5 {
                next_int_between(&mut ctx.random, 27, 29)
            } else {
                next_int_between(&mut ctx.random, 29, 100)
            }
        }
        _ => surface_y,
    };
    let corners = [
        (bb.min_x, bb.min_z),
        (bb.max_x, bb.min_z),
        (bb.min_x, bb.max_z),
        (bb.max_x, bb.max_z),
    ];
    let columns: Vec<Vec<u16>> = corners
        .iter()
        .map(|&(x, z)| ctx.generator.base_column(x, z))
        .collect();
    let (air, water, lava) = ctx.generator.fluid_ids();
    let opaque = |state: u16| match map {
        Heightmap::OceanFloorWg => state != air && state != water && state != lava,
        _ => state != air,
    };
    let base_y = ctx.generator.min_y();
    let mut projected_y = new_y;
    while projected_y > min_y {
        let mut solid = 0;
        for column in &columns {
            let idx = projected_y - base_y;
            let state = if idx >= 0 && (idx as usize) < column.len() {
                column[idx as usize]
            } else {
                air
            };
            if opaque(state) {
                solid += 1;
                if solid == 3 {
                    return projected_y;
                }
            }
        }
        projected_y -= 1;
    }
    projected_y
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
