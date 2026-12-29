//! Параллельный конвейер: результат не зависит от числа потоков и равен последовательному.

use std::time::Instant;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::BlockData;
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::pipeline::Pipeline;
use column_worldgen::structure::world::StructureWorld;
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
    // Область рядом с постройкой: берем чанк из эталона бороды (деревня или аванпост).
    let golden = std::fs::read_to_string(format!(
        "{}/tests/golden/beard.txt",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let (bx, bz) = golden
        .lines()
        .filter(|l| l.starts_with("beard 12345 "))
        .map(|l| {
            let mut it = l.split_whitespace().skip(2);
            (
                it.next().unwrap().parse::<i32>().unwrap(),
                it.next().unwrap().parse::<i32>().unwrap(),
            )
        })
        .next()
        .unwrap();
    // Порядок "по строкам" плюс несколько чанков вразнобой: пересечения областей есть и у соседей,
    // и у чанков через один.
    let mut order = Vec::new();
    for z in 0..4 {
        for x in 0..4 {
            order.push((bx + x, bz + z));
        }
    }
    order.extend([(bx + 6, bz + 1), (bx + 5, bz + 5), (bx - 2, bz + 2)]);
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
            let (a, b) = (got[key].light.as_deref(), chunk.light.as_deref());
            assert_eq!(a.is_some(), b.is_some(), "свет {key:?}, потоков {threads}");
            if let (Some(a), Some(b)) = (a, b) {
                assert!(
                    a.sky == b.sky && a.block == b.block,
                    "свет чанка {key:?} отличается при потоков {threads}"
                );
            }
        }
    }
}

/// Масштабирование по потокам на области 24x24 центров (`cargo test --release --test pipeline -- --ignored --nocapture`).
#[test]
#[ignore]
fn scaling() {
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
        structures: None,
        timing: Default::default(),
    };

    let side: i32 = std::env::var("SIDE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(24);
    let order: Vec<(i32, i32)> = (0..side)
        .flat_map(|z| (0..side).map(move |x| (x, z)))
        .collect();
    // Только чистые стадии: простая очередь без зависимостей, это предел масштабирования самих стадий.
    let mut base = 0.0;
    for threads in [1, 2, 4, 8, 12] {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let t = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= 400 {
                            break;
                        }
                        let c = pipeline.pre_features((i % 20) as i32, (i / 20) as i32);
                        std::hint::black_box(&c);
                    }
                });
            }
        });
        let secs = t.elapsed().as_secs_f64();
        if threads == 1 {
            base = secs;
        }
        eprintln!(
            "чистые стадии, потоков {threads:2}: {secs:6.2} с, {:6.1} чанков/с, ускорение {:.2}x",
            400.0 / secs,
            base / secs
        );
    }
    pipeline
        .timing
        .pre_features
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let mut base = 0.0;
    for threads in [1, 2, 4, 8, 12] {
        let t = Instant::now();
        let got = pipeline.generate(&order, threads);
        let secs = t.elapsed().as_secs_f64();
        if threads == 1 {
            base = secs;
        }
        let ms = |c: &std::sync::atomic::AtomicU64| {
            c.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1e6
        };
        eprintln!(
            "  чистые стадии {:.0} мс, декорация {:.0} мс, свет {:.0} мс (сумма по потокам)",
            ms(&pipeline.timing.pre_features),
            ms(&pipeline.timing.decorate),
            ms(&pipeline.timing.light)
        );
        eprintln!(
            "потоков {threads:2}: {secs:7.2} с, {:6.1} чанков/с (охват {}), ускорение {:.2}x",
            order.len() as f64 / secs,
            got.len(),
            base / secs
        );
    }
}

/// Время подстадий на одном потоке после прогрева.
#[test]
#[ignore]
fn stage_profile() {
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
        structures: None,
        timing: Default::default(),
    };

    let mut t = [0f64; 4];
    for i in 0..60 {
        let (x, z) = (i % 10 + 100, i / 10 + 100);
        let started = Instant::now();
        let mut cells = vec![0u16; 384 * 256];
        NoiseChunk::new(&world, x, z).fill(x, z, &mut cells);
        let a = started.elapsed().as_secs_f64();
        surface.build_surface(&world, &biomes, x, z, &mut cells);
        let b = started.elapsed().as_secs_f64();
        carvers.carve_chunk(&world, &surface, &biomes, x, z, &mut cells);
        let c = started.elapsed().as_secs_f64();
        let chunk =
            column_worldgen::features::level::ChunkData::new(x, z, cells, &blocks, vert.min_y);
        std::hint::black_box(&chunk);
        let d = started.elapsed().as_secs_f64();
        if i >= 10 {
            t[0] += a;
            t[1] += b - a;
            t[2] += c - b;
            t[3] += d - c;
        }
    }
    let _ = (&decorator, &pipeline);
    eprintln!(
        "на чанк, мс: шум {:.1}, поверхность {:.1}, карверы {:.1}, ChunkData {:.1}",
        t[0] / 50.0 * 1e3,
        t[1] / 50.0 * 1e3,
        t[2] / 50.0 * 1e3,
        t[3] / 50.0 * 1e3
    );
}
