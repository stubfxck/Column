//! Неизменяемые данные генерации обычного мира: один набор на все потоки сервера.

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::BlockData;
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::structure::world::StructureWorld;
use column_worldgen::surface::SurfaceWorld;

use crate::Result;

/// Высоты обычного мира.
pub const VERTICAL: Vertical = Vertical {
    min_y: -64,
    height: 384,
};

pub struct World {
    pub data: DataDir,
    pub blocks: BlockData,
    pub seed: i64,
    pub sea_level: i32,
    pub biomes: MultiNoiseBiomes,
    decorator: Decorator,
    noise: WorldNoise,
    surface: SurfaceWorld,
    carvers: Carvers,
    structures: StructureWorld,
}

impl World {
    pub fn load(data: DataDir, seed: i64) -> Result<Self> {
        let biomes = MultiNoiseBiomes::overworld();
        let blocks = BlockData::load(&data)?;
        let mut names: Vec<&str> = Vec::new();
        for (_, biome) in biomes.list().values() {
            if !names.contains(biome) {
                names.push(biome);
            }
        }
        let decorator = Decorator::new(&data, &blocks, VERTICAL, &names)?;
        let settings = "minecraft:overworld";
        let mut noise = WorldNoise::new(&data, settings, seed)?;
        let surface = SurfaceWorld::new(&data, settings, &mut noise, seed, &biomes)?;
        let carvers = Carvers::new(&data, &mut noise, seed, &biomes)?;
        let structures = StructureWorld::new(&data, &noise, &biomes, seed)?;
        let sea_level = noise.settings.sea_level;
        Ok(Self {
            data,
            blocks,
            seed,
            sea_level,
            biomes,
            decorator,
            noise,
            surface,
            carvers,
            structures,
        })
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
