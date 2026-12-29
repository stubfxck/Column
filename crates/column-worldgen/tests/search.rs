//! Поиск `/locate`: в несколько потоков находит ровно то же, что в один.

use std::sync::atomic::AtomicBool;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::BlockData;
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::search::Effort;
use column_worldgen::structure::world::StructureWorld;
use column_worldgen::surface::SurfaceWorld;

#[test]
fn any_number_of_threads_finds_the_same() {
    let Some(data) = DataDir::vanilla() else {
        return;
    };
    let seed = 12345;
    let biomes = MultiNoiseBiomes::overworld();
    let blocks = BlockData::load(&data).unwrap();
    let vert = Vertical {
        min_y: -64,
        height: 384,
    };
    let mut names: Vec<&str> = Vec::new();
    for (_, b) in biomes.list().values() {
        if !names.contains(b) {
            names.push(b);
        }
    }
    let decorator = Decorator::new(&data, &blocks, vert, &names).unwrap();
    let mut world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
    let surface =
        SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
    let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
    let structures = StructureWorld::new(&data, &world, &biomes, seed, None).unwrap();
    let pipeline = Pipeline {
        world: &world,
        surface: &surface,
        carvers: &carvers,
        biomes: &biomes,
        blocks: &blocks,
        decorator: &decorator,
        vert,
        seed,
        sea_level: 63,
        dimension: &column_worldgen::dimension::Dimension::OVERWORLD,
        structures: Some((&structures, &data)),
        timing: Default::default(),
    };
    let cancel = AtomicBool::new(false);
    let run = |threads| Effort {
        threads,
        cancel: &cancel,
    };
    let origins = [(0, 64, 0), (-7000, 70, 3100), (25000, 40, -18000)];
    // один набор, несколько наборов разом и кольца крепостей
    let wanted: [&[&str]; 4] = [
        &["minecraft:village_plains", "minecraft:village_desert"],
        &["minecraft:shipwreck", "minecraft:ocean_ruin_cold"],
        &["minecraft:stronghold"],
        &["minecraft:mansion"],
    ];
    for from in origins {
        for names in wanted {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            let alone = pipeline.find_structure(&names, from, 100, run(1));
            assert!(alone.is_some(), "{names:?} {from:?}");
            let crowd = pipeline.find_structure(&names, from, 100, run(8));
            assert_eq!(alone, crowd, "{names:?} {from:?}");
        }
        for biome in ["mushroom_fields", "desert", "deep_dark"] {
            let alone = pipeline.find_biome(&[biome], from, 6400, run(1));
            let crowd = pipeline.find_biome(&[biome], from, 6400, run(8));
            assert_eq!(alone, crowd, "{biome} {from:?}");
        }
    }
}
