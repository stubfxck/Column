//! Измерения кроме Overworld: стадии одного чанка против настоящего кода ванили
//! (`tools/oracle/DimensionOracle`, эталон `tests/golden/dim_<измерение>.txt`).
//! Для каждого чанка сверяются по порядку: биомы, шум, поверхность, карверы, декорация.
//! Первое расхождение указывает на стадию, где надо копать.

use std::collections::BTreeMap;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::{BlockData, ChunkData, FeatureLevel};
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::random::java_string_hash;
use column_worldgen::surface::SurfaceWorld;

const K: i64 = 0x9E3779B97F4A7C15u64 as i64;

fn state_hashes(data: &BlockData, blocks: &[u16], names: &mut [i64]) -> Vec<i64> {
    let mut out = vec![0i64; blocks.len() >> 12];
    for (idx, &b) in blocks.iter().enumerate() {
        if names[b as usize] == 0 {
            names[b as usize] = java_string_hash(&data.reg.format_state(b)) as i64;
        }
        let term = names[b as usize]
            .wrapping_mul(((idx & 0xFFF) as i64) * 2 + 1)
            .wrapping_mul(K);
        out[idx >> 12] = out[idx >> 12].wrapping_add(term);
    }
    out
}

/// Строка эталона: стадия, сид, чанк.
type Key = (String, i64, i32, i32);

fn parse(text: &str, dim: &str) -> BTreeMap<Key, Vec<i64>> {
    let mut out = BTreeMap::new();
    for line in text.lines().filter(|l| l.starts_with("dim ")) {
        let (head, vals) = line.split_once(" :").unwrap();
        let mut it = head.split_whitespace().skip(1);
        if it.next().unwrap() != dim {
            continue;
        }
        let stage = it.next().unwrap().to_string();
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let cx: i32 = it.next().unwrap().parse().unwrap();
        let cz: i32 = it.next().unwrap().parse().unwrap();
        let vals = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        out.insert((stage, seed, cx, cz), vals);
    }
    out
}

/// Список пропускаемых фич `tests/golden/<измерение>.skip`; при `UPDATE_SKIP=1` переписывается.
fn check_skip_list(dim: &str, decorator: &Decorator) -> bool {
    let path = format!("{}/tests/golden/{dim}.skip", env!("CARGO_MANIFEST_DIR"));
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
        "список пропускаемых фич устарел: UPDATE_SKIP=1 и пересъемка эталона оракулом"
    );
    false
}

fn check_dimension(dim: &str, settings_id: &str, biomes: MultiNoiseBiomes, vert: Vertical) {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let block_data = BlockData::load(&data).unwrap();
    let mut order: Vec<&str> = Vec::new();
    for (_, b) in biomes.list().values() {
        if !order.contains(b) {
            order.push(b);
        }
    }
    let decorator = Decorator::new(&data, &block_data, vert, &order).unwrap();
    if check_skip_list(dim, &decorator) {
        return;
    }
    let path = format!("{}/tests/golden/dim_{dim}.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let want = parse(&text, dim);
    assert!(!want.is_empty(), "нет эталона {path}");
    let mut names = vec![0i64; block_data.reg.state_count()];
    let mut bad = Vec::new();
    let mut checked = 0;
    let mut current: Option<(i64, WorldNoise, SurfaceWorld, Carvers)> = None;
    let chunks_wanted: Vec<(i64, i32, i32)> = want
        .keys()
        .filter(|k| k.0 == "features")
        .map(|k| (k.1, k.2, k.3))
        .collect();
    for (seed, cx, cz) in chunks_wanted {
        if current.as_ref().map(|c| c.0) != Some(seed) {
            let mut world = WorldNoise::new(&data, settings_id, seed).unwrap();
            let surface = SurfaceWorld::new(&data, settings_id, &mut world, seed, &biomes).unwrap();
            let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
            current = Some((seed, world, surface, carvers));
        }
        let (_, world, surface, carvers) = current.as_ref().unwrap();
        let get = |stage: &str| &want[&(stage.to_string(), seed, cx, cz)];
        let mut report = |stage: &str, got: &[i64]| {
            let want = get(stage);
            let diff: Vec<usize> = (0..want.len())
                .filter(|&i| got.get(i) != Some(&want[i]))
                .collect();
            if !diff.is_empty() {
                bad.push(format!("{stage} сид {seed} чанк ({cx},{cz}): {diff:?}"));
            }
            checked += 1;
            diff.is_empty()
        };
        // Биомы.
        {
            let mut lookup = surface.biome_lookup(world, &biomes);
            let min_q = vert.min_y >> 2;
            let dump = std::env::var("DUMP").is_ok_and(|d| d == format!("{seed}:{cx}:{cz}"));
            let mut text = String::new();
            let mut got = vec![0i64; (vert.height >> 4) as usize];
            for qy in 0..(vert.height >> 2) {
                for qz in 0..4 {
                    for qx in 0..4 {
                        let name = lookup.noise_biome(cx * 4 + qx, min_q + qy, cz * 4 + qz);
                        if dump {
                            text.push_str(&format!(
                                "{} {} {} {name}\n",
                                cx * 4 + qx,
                                min_q + qy,
                                cz * 4 + qz
                            ));
                        }
                        let h = java_string_hash(&format!("minecraft:{name}")) as i64;
                        let idx = ((qy & 3) << 4 | qz << 2 | qx) as i64;
                        got[(qy >> 2) as usize] = got[(qy >> 2) as usize]
                            .wrapping_add(h.wrapping_mul(idx * 2 + 1).wrapping_mul(K));
                    }
                }
            }
            if dump {
                std::fs::write(std::env::var("DUMP_OUT_RUST").unwrap(), text).unwrap();
            }
            if !report("biome", &got) {
                continue;
            }
        }
        // Шум, поверхность, карверы для чанков 3x3.
        let mut chunks = Vec::new();
        let mut stage_ok = true;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (x, z) = (cx + dx, cz + dz);
                let mut blocks = vec![0u16; (vert.height as usize) * 256];
                NoiseChunk::new(world, x, z).fill(x, z, &mut blocks);
                let center = dx == 0 && dz == 0;
                if center {
                    let got = state_hashes(&block_data, &blocks, &mut names);
                    stage_ok &= report("noise", &got);
                }
                surface.build_surface(world, &biomes, x, z, &mut blocks);
                if center {
                    let got = state_hashes(&block_data, &blocks, &mut names);
                    stage_ok &= report("surface", &got);
                }
                carvers.carve_chunk(world, surface, &biomes, x, z, &mut blocks);
                if center {
                    let got = state_hashes(&block_data, &blocks, &mut names);
                    stage_ok &= report("carved", &got);
                }
                chunks.push(ChunkData::new(x, z, blocks, &block_data, vert.min_y));
            }
        }
        if !stage_ok {
            continue;
        }
        let before: Vec<Vec<u16>> = chunks.iter().map(|c| c.blocks.to_vec()).collect();
        let lookup = surface.biome_lookup(world, &biomes);
        let mut level = FeatureLevel::new(
            &block_data,
            vert,
            seed,
            world.settings.sea_level,
            (cx, cz),
            chunks,
            lookup,
        );
        decorator.decorate(&mut level);
        let chunks = level.into_chunks();
        if std::env::var("DUMP").is_ok_and(|d| d == format!("{seed}:{cx}:{cz}")) {
            let mut out = String::new();
            for (n, chunk) in chunks.iter().enumerate() {
                let (gx, gz) = (cx - 1 + (n % 3) as i32, cz - 1 + (n / 3) as i32);
                for (i, a) in chunk.blocks.iter().enumerate() {
                    if *a != before[n][i] {
                        let y = (i >> 8) as i32 + vert.min_y;
                        let (x, z) = (gx * 16 + (i & 15) as i32, gz * 16 + ((i >> 4) & 15) as i32);
                        out.push_str(&format!(
                            "{x} {y} {z} {}\n",
                            block_data.reg.format_state(*a)
                        ));
                    }
                }
            }
            std::fs::write(std::env::var("DUMP_OUT_RUST").unwrap() + ".blocks", out).unwrap();
        }
        let mut got = Vec::new();
        for c in &chunks {
            got.push(
                state_hashes(&block_data, &c.blocks.to_vec(), &mut names)
                    .iter()
                    .fold(0i64, |a, h| a.wrapping_add(*h)),
            );
        }
        got.extend(state_hashes(
            &block_data,
            &chunks[4].blocks.to_vec(),
            &mut names,
        ));
        report("features", &got);
    }
    assert!(checked > 0, "ничего не проверено");
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

#[test]
fn nether_matches_vanilla() {
    check_dimension(
        "nether",
        "minecraft:nether",
        MultiNoiseBiomes::nether(),
        Vertical {
            min_y: 0,
            height: 128,
        },
    );
}

#[test]
fn the_end_matches_vanilla() {
    check_dimension(
        "the_end",
        "minecraft:end",
        MultiNoiseBiomes::the_end(),
        Vertical {
            min_y: 0,
            height: 128,
        },
    );
}
