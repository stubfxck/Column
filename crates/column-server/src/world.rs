//! Неизменяемые данные генерации обычного мира: один набор на все потоки сервера.

use std::sync::Arc;

use column_storage::{ChunkFormat, WorldDir, WorldStore};
use column_worldgen::biome_source::ClimateSampler;
use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::climate::ParameterPoint;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::growth::Trees;
use column_worldgen::features::level::BlockData;
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::spawn;
use column_worldgen::structure::world::StructureWorld;
use column_worldgen::surface::SurfaceWorld;

use crate::Result;
use crate::registries::Registries;

/// Высоты обычного мира.
pub const VERTICAL: Vertical = Vertical {
    min_y: -64,
    height: 384,
};

pub struct World {
    pub data: DataDir,
    pub blocks: Arc<BlockData>,
    pub seed: i64,
    pub sea_level: i32,
    pub biomes: MultiNoiseBiomes,
    decorator: Decorator,
    pub trees: Trees,
    noise: WorldNoise,
    surface: SurfaceWorld,
    carvers: Carvers,
    structures: StructureWorld,
    spawn_targets: Vec<ParameterPoint>,
}

impl World {
    pub fn load(data: DataDir, seed: i64) -> Result<Self> {
        let biomes = MultiNoiseBiomes::overworld();
        let blocks = Arc::new(BlockData::load(&data)?);
        let mut names: Vec<&str> = Vec::new();
        for (_, biome) in biomes.list().values() {
            if !names.contains(biome) {
                names.push(biome);
            }
        }
        let decorator = Decorator::new(&data, &blocks, VERTICAL, &names)?;
        let trees = Trees::load(&data, &blocks, VERTICAL)?;
        let settings = "minecraft:overworld";
        let mut noise = WorldNoise::new(&data, settings, seed)?;
        let surface = SurfaceWorld::new(&data, settings, &mut noise, seed, &biomes)?;
        let carvers = Carvers::new(&data, &mut noise, seed, &biomes)?;
        let structures = StructureWorld::new(&data, &noise, &biomes, seed)?;
        let sea_level = noise.settings.sea_level;
        let spawn_targets = spawn::targets(&data.worldgen("noise_settings", settings)?)?;
        Ok(Self {
            data,
            blocks,
            seed,
            sea_level,
            biomes,
            decorator,
            trees,
            noise,
            surface,
            carvers,
            structures,
            spawn_targets,
        })
    }

    /// Блоковые `x` и `z`, вокруг которых ваниль ищет точку появления.
    pub fn spawn_search(&self) -> (i32, i32) {
        let noise = &self.noise;
        let sampler = ClimateSampler::new(&noise.graph, &noise.noises, noise.router);
        spawn::find(&self.spawn_targets, &sampler)
    }

    /// Хранилище чанков мира из папки `dir`.
    pub fn store(&self, dir: &WorldDir, registries: &Registries) -> Result<WorldStore> {
        // Загруженные чанки держат имена биомов, поэтому они живут всю программу.
        let biomes: Vec<&'static str> = registries
            .entries("worldgen/biome")
            .map(|(name, _)| &*name.trim_start_matches("minecraft:").to_string().leak())
            .collect();
        let format = ChunkFormat::new(
            self.blocks.clone(),
            &self.data,
            VERTICAL.min_y,
            VERTICAL.height,
            biomes,
        )?;
        WorldStore::new(dir.region_dir(), format)
    }

    pub fn pipeline(&self) -> Pipeline<'_> {
        Pipeline {
            world: &self.noise,
            surface: &self.surface,
            carvers: &self.carvers,
            biomes: &self.biomes,
            blocks: &self.blocks,
            decorator: &self.decorator,
            vert: VERTICAL,
            seed: self.seed,
            sea_level: self.sea_level,
            structures: Some((&self.structures, &self.data)),
            timing: Default::default(),
        }
    }
}
