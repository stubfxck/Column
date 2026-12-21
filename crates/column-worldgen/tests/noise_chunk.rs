//! Сверка стадии noise с ванильным `NoiseChunk` (хэши блоков по секциям, `tools/oracle`).
//! Нужны данные из `reference/vanilla-data`; без них тест пропускается.

use column_worldgen::data::DataDir;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::random::java_string_hash;

fn section_hashes(world: &WorldNoise, blocks: &[u16]) -> Vec<i64> {
    let names: Vec<i64> = (0..=u16::MAX)
        .take(64)
        .map(|i| java_string_hash(world.states.name_or_empty(i)) as i64)
        .collect();
    let mut out = vec![0i64; blocks.len() >> 12];
    for (idx, &b) in blocks.iter().enumerate() {
        let term = names[b as usize]
            .wrapping_mul(((idx & 0xFFF) as i64) * 2 + 1)
            .wrapping_mul(0x9E3779B97F4A7C15u64 as i64);
        out[idx >> 12] = out[idx >> 12].wrapping_add(term);
    }
    out
}

#[test]
fn overworld_noise_stage_matches_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/chunks.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let mut worlds: Vec<(i64, WorldNoise)> = Vec::new();
    let mut bad = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for line in text.lines() {
        let (head, vals) = line.split_once(" :").unwrap();
        let mut it = head
            .split_whitespace()
            .skip(1)
            .map(|v| v.parse::<i64>().unwrap());
        let (seed, cx, cz) = (
            it.next().unwrap(),
            it.next().unwrap() as i32,
            it.next().unwrap() as i32,
        );
        let want: Vec<i64> = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        if worlds.last().map(|w| w.0) != Some(seed) {
            worlds.push((
                seed,
                WorldNoise::new(&data, "minecraft:overworld", seed).unwrap(),
            ));
        }
        let world = &worlds.last().unwrap().1;
        let mut blocks = vec![0u16; 384 * 256];
        NoiseChunk::new(world, cx, cz).fill(cx, cz, &mut blocks);
        for &b in &blocks {
            seen.insert(world.states.name_or_empty(b).to_string());
        }
        let got = section_hashes(world, &blocks);
        let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
        if !diff.is_empty() {
            bad.push(format!("seed {seed} chunk ({cx},{cz}): секции {diff:?}"));
        }
    }
    for need in [
        "minecraft:water",
        "minecraft:lava",
        "minecraft:air",
        "minecraft:stone",
        "minecraft:copper_ore",
        "minecraft:deepslate_iron_ore",
        "minecraft:granite",
        "minecraft:tuff",
    ] {
        assert!(
            seen.contains(need),
            "в эталонных чанках нет {need}: проверка неполная"
        );
    }
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
