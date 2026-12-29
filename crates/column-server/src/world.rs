//! Неизменяемые данные генерации всех измерений: один набор на все потоки сервера.

use std::sync::Arc;

use column_storage::{ChunkFormat, WorldDir, WorldStore};
use column_worldgen::biome_source::{ClimateSampler, MultiNoiseBiomes};
use column_worldgen::carver::Carvers;
use column_worldgen::climate::ParameterPoint;
use column_worldgen::data::DataDir;
use column_worldgen::dimension::{Dimension, WorldType};
use column_worldgen::features::Decorator;
use column_worldgen::features::growth::Trees;
use column_worldgen::features::level::BlockData;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::spawn;
use column_worldgen::structure::world::StructureWorld;
use column_worldgen::surface::SurfaceWorld;

use crate::Result;
use crate::registries::Registries;

/// Все для генерации одного измерения.
pub struct Generation {
    pub dimension: &'static Dimension,
    pub sea_level: i32,
    pub biomes: MultiNoiseBiomes,
    decorator: Decorator,
    noise: WorldNoise,
    surface: SurfaceWorld,
    carvers: Carvers,
    structures: StructureWorld,
}

impl Generation {
    /// Плоский ли мир: клиент по этому опускает горизонт.
    pub fn flat(&self) -> bool {
        self.noise.flat.is_some()
    }

    fn load(
        data: &DataDir,
        blocks: &BlockData,
        seed: i64,
        dimension: &'static Dimension,
        kind: WorldType,
    ) -> Result<Self> {
        // плоским бывает только Верхний мир, как в пресете ванили
        let flat = match (dimension.id, kind) {
            ("minecraft:overworld", WorldType::Flat(flat)) => Some(flat),
            _ => None,
        };
        let biomes = match (dimension.id, kind) {
            ("minecraft:the_nether", _) => MultiNoiseBiomes::nether(),
            ("minecraft:the_end", _) => MultiNoiseBiomes::the_end(),
            (_, WorldType::SingleBiome(biome)) => MultiNoiseBiomes::fixed(biome),
            ("minecraft:overworld", WorldType::Flat(flat)) => MultiNoiseBiomes::fixed(&flat.biome),
            _ => MultiNoiseBiomes::overworld(),
        };
        let mut names: Vec<&str> = Vec::new();
        for (_, biome) in biomes.list().values() {
            if !names.contains(biome) {
                names.push(biome);
            }
        }
        let mut decorator = Decorator::new(data, blocks, dimension.vert, &names)?;
        decorator.flat = flat;
        let settings = if dimension.index() == Dimension::OVERWORLD.index() {
            kind.noise_settings()
        } else {
            dimension.noise_settings
        };
        let mut noise = WorldNoise::new(data, settings, seed)?;
        let surface = SurfaceWorld::new(data, settings, &mut noise, seed, &biomes)?;
        let carvers = Carvers::new(data, &mut noise, seed, &biomes)?;
        if let Some(flat) = flat {
            let mut layers = Vec::new();
            for (name, height) in &flat.layers {
                let state = noise.states.registry().parse_state(name)?;
                let room = dimension.vert.height as usize - layers.len();
                layers.extend(std::iter::repeat_n(state, (*height as usize).min(room)));
            }
            noise.flat = Some(layers);
            noise.settings.sea_level = -63;
        }
        let only = flat.and_then(|flat| flat.structures.as_deref());
        let structures = StructureWorld::new(data, &noise, &biomes, seed, only)?;
        let sea_level = noise.settings.sea_level;
        Ok(Self {
            dimension,
            sea_level,
            biomes,
            decorator,
            noise,
            surface,
            carvers,
            structures,
        })
    }
}

pub struct World {
    pub data: DataDir,
    pub blocks: Arc<BlockData>,
    pub seed: i64,
    pub trees: Trees,
    /// `generate-structures`: строить ли структуры.
    pub structures: bool,
    /// В порядке [`Dimension::ALL`].
    dimensions: Vec<Generation>,
    spawn_targets: Vec<ParameterPoint>,
}

impl World {
    pub fn load(data: DataDir, seed: i64, kind: WorldType) -> Result<Self> {
        let blocks = Arc::new(BlockData::load(&data)?);
        let trees = Trees::load(&data, &blocks, Dimension::OVERWORLD.vert)?;
        let dimensions = Dimension::ALL
            .into_iter()
            .map(|d| Generation::load(&data, &blocks, seed, d, kind))
            .collect::<Result<Vec<_>>>()?;
        let settings = kind.noise_settings();
        let spawn_targets = spawn::targets(&data.worldgen("noise_settings", settings)?)?;
        Ok(Self {
            data,
            blocks,
            seed,
            trees,
            structures: true,
            dimensions,
            spawn_targets,
        })
    }

    pub fn generation(&self, dimension: &Dimension) -> &Generation {
        &self.dimensions[dimension.index()]
    }

    /// Какие из названных сооружений накрывают точку своими частями
    /// (`StructureManager.getStructureWithPieceAt`).
    pub fn standing_in(&self, dimension: &Dimension, at: [i32; 3], wanted: &[&str]) -> Vec<String> {
        let Some(generator) = self.pipeline(dimension).generator() else {
            return Vec::new();
        };
        let [x, y, z] = at;
        let structures = &self.generation(dimension).structures;
        let starts = structures.all_references(&generator, x >> 4, z >> 4);
        starts
            .iter()
            .filter(|e| wanted.contains(&e.start.structure.as_str()))
            .filter(|e| e.start.pieces.iter().any(|p| p.bbox.is_inside(x, y, z)))
            .map(|e| e.start.structure.clone())
            .collect()
    }

    /// Блоковые `x` и `z`, вокруг которых ваниль ищет точку появления.
    pub fn spawn_search(&self) -> (i32, i32) {
        let overworld = self.generation(&Dimension::OVERWORLD);
        // у плоского мира целей климата нет: ваниль начинает с начала координат
        if overworld.flat() {
            return (0, 0);
        }
        let noise = &overworld.noise;
        let sampler = ClimateSampler::new(&noise.graph, &noise.noises, noise.router);
        spawn::find(&self.spawn_targets, &sampler)
    }

    /// Хранилище чанков измерения из папки `dir`.
    pub fn store(
        &self,
        dir: &WorldDir,
        registries: &Registries,
        dimension: &Dimension,
    ) -> Result<WorldStore> {
        // Загруженные чанки держат имена биомов, поэтому они живут всю программу.
        let biomes: Vec<&'static str> = registries
            .entries("worldgen/biome")
            .map(|(name, _)| &*name.trim_start_matches("minecraft:").to_string().leak())
            .collect();
        let format = ChunkFormat::new(self.blocks.clone(), &self.data, dimension, biomes)?;
        WorldStore::new(dir.region_dir(dimension), format)
    }

    pub fn pipeline(&self, dimension: &Dimension) -> Pipeline<'_> {
        let generation = self.generation(dimension);
        Pipeline {
            world: &generation.noise,
            surface: &generation.surface,
            carvers: &generation.carvers,
            biomes: &generation.biomes,
            blocks: &self.blocks,
            decorator: &generation.decorator,
            vert: generation.dimension.vert,
            seed: self.seed,
            sea_level: generation.sea_level,
            dimension: generation.dimension,
            structures: self
                .structures
                .then_some((&generation.structures, &self.data)),
            timing: Default::default(),
        }
    }
}
