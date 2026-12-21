//! Сверка стадии FEATURES с настоящими `PlacedFeature` ванили (`tools/oracle/FeatureOracle`).
//! Для каждой строки золотого файла генерируются 3×3 чанка (шум → поверхность → карверы),
//! центральный декорируется, затем сравниваются хеши по полным состояниям блоков.

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::{BlockData, ChunkData, FeatureLevel};
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::random::java_string_hash;
use column_worldgen::surface::SurfaceWorld;

fn hashes(data: &BlockData, blocks: &[u16], names: &mut [i64]) -> Vec<i64> {
    let mut out = vec![0i64; blocks.len() >> 12];
    for (idx, &b) in blocks.iter().enumerate() {
        if names[b as usize] == 0 {
            names[b as usize] = java_string_hash(&data.reg.format_state(b)) as i64;
        }
        let term = names[b as usize]
            .wrapping_mul(((idx & 0xFFF) as i64) * 2 + 1)
            .wrapping_mul(0x9E3779B97F4A7C15u64 as i64);
        out[idx >> 12] = out[idx >> 12].wrapping_add(term);
    }
    out
}

#[test]
fn features_match_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/features.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let block_data = BlockData::load(&data).unwrap();
    let vert = Vertical {
        min_y: -64,
        height: 384,
    };
    let mut order: Vec<&str> = Vec::new();
    for (_, b) in biomes.list().values() {
        if !order.contains(b) {
            order.push(b);
        }
    }
    let mut decorator = Decorator::new(&data, &block_data, vert, &order).unwrap();
    if check_skip_list(&decorator) {
        return;
    }
    // Отладка: `SKIP_EXTRA=id1,id2` отключает фичи и здесь, и в оракуле (тот же переменной окружения) —
    // так расхождение сужается до одной фичи.
    if let Ok(extra) = std::env::var("SKIP_EXTRA") {
        for id in extra.split(',') {
            decorator.disable(id);
        }
    }
    let mut names = vec![0i64; block_data.reg.state_count()];
    let mut bad = Vec::new();
    let mut count = 0;
    let mut changed = 0;
    let mut current: Option<(i64, String, WorldNoise, SurfaceWorld, Carvers)> = None;
    for line in text.lines().filter(|l| l.starts_with("features ")) {
        let (head, vals) = line.split_once(" :").unwrap();
        let mut it = head.split_whitespace().skip(1);
        let set = it.next().unwrap().to_string();
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let cx: i32 = it.next().unwrap().parse().unwrap();
        let cz: i32 = it.next().unwrap().parse().unwrap();
        let want: Vec<i64> = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        if current.as_ref().map(|c| (c.0, c.1.as_str())) != Some((seed, set.as_str())) {
            let mut world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
            let surface =
                SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
            let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
            current = Some((seed, set.clone(), world, surface, carvers));
        }
        let (_, _, world, surface, carvers) = current.as_ref().unwrap();
        let mut chunks = Vec::new();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (x, z) = (cx + dx, cz + dz);
                let mut blocks = vec![0u16; 384 * 256];
                NoiseChunk::new(world, x, z).fill(x, z, &mut blocks);
                surface.build_surface(world, &biomes, x, z, &mut blocks);
                carvers.carve_chunk(world, surface, &biomes, x, z, &mut blocks);
                chunks.push(ChunkData::new(x, z, blocks, &block_data, vert.min_y));
            }
        }
        let before = hashes(&block_data, &chunks[4].blocks, &mut names);
        let lookup = surface.biome_lookup(world, &biomes);
        let mut level = FeatureLevel::new(&block_data, vert, seed, 63, (cx, cz), chunks, lookup);
        decorator.decorate(&mut level);
        let chunks = level.into_chunks();
        let after = hashes(&block_data, &chunks[4].blocks, &mut names);
        if after != before {
            changed += 1;
        }
        let mut got = Vec::new();
        for c in &chunks {
            got.push(
                hashes(&block_data, &c.blocks, &mut names)
                    .iter()
                    .fold(0i64, |a, h| a.wrapping_add(*h)),
            );
        }
        got.extend(after);
        let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
        if !diff.is_empty() {
            bad.push(format!("{set} seed {seed} chunk ({cx},{cz}): {diff:?}"));
        }
        count += 1;
    }
    assert!(count >= 30, "мало строк: {count}");
    assert!(
        changed * 2 > count,
        "декорация тронула лишь {changed} из {count}"
    );
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

/// Список пропускаемых фич (`tests/golden/features.skip`) читает и оракул: ванильная сторона
/// пропускает те же фичи. При `UPDATE_SKIP=1` файл переписывается по текущей реализации.
fn check_skip_list(decorator: &Decorator) -> bool {
    let path = format!("{}/tests/golden/features.skip", env!("CARGO_MANIFEST_DIR"));
    let current: String = decorator
        .unsupported()
        .keys()
        .map(|k| format!("{k}\n"))
        .collect();
    if std::env::var("UPDATE_SKIP").is_ok() {
        for (k, e) in decorator.unsupported() {
            eprintln!("{k}: {e}");
        }
        std::fs::write(&path, &current).unwrap();
        return true;
    }
    let saved = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        saved, current,
        "список пропускаемых фич устарел: UPDATE_SKIP=1 и пересъёмка эталона оракулом"
    );
    false
}
