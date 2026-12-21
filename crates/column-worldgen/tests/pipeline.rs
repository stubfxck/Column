//! Параллельный конвейер: результат не зависит от числа потоков и равен последовательному.

use std::time::Instant;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::BlockData;
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::surface::SurfaceWorld;

#[test]
fn parallel_equals_sequential() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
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
    let surface = SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
    let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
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
    };
    // Порядок «по строкам» плюс несколько чанков вразнобой: пересечения областей есть и у соседей,
    // и у чанков через один.
    let mut order = Vec::new();
    for z in 0..4 {
        for x in 0..4 {
            order.push((x, z));
        }
    }
    order.extend([(6, 1), (5, 5), (-2, 2)]);
    let t = Instant::now();
    let want = pipeline.generate_sequential(&order);
    let sequential = t.elapsed();
    for threads in [1, 4, 8] {
        let t = Instant::now();
        let got = pipeline.generate(&order, threads);
        eprintln!(
            "потоков {threads}: {:.2} с (последовательно {:.2} с)",
            t.elapsed().as_secs_f64(),
            sequential.as_secs_f64()
        );
        assert_eq!(got.len(), want.len(), "число чанков, потоков {threads}");
        for (key, chunk) in &want {
            assert!(
                got[key].blocks == chunk.blocks,
                "чанк {key:?} отличается при потоков {threads}"
            );
        }
    }
}
