//! Сверка стадии noise с ванильным `NoiseChunk` (хэши блоков по секциям, `tools/oracle`).
//! Нужны данные из `reference/vanilla-data`; без них тест пропускается.

use column_worldgen::data::DataDir;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};

mod common;

use common::section_hashes;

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

#[test]
fn large_biomes_and_amplified_match_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/worldtypes.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let mut world: Option<(String, i64, WorldNoise)> = None;
    let mut bad = Vec::new();
    for line in text.lines() {
        let (head, vals) = line.split_once(" :").unwrap();
        let parts: Vec<&str> = head.split_whitespace().collect();
        let (kind, seed) = (parts[0], parts[1].parse::<i64>().unwrap());
        let (cx, cz) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
        if world
            .as_ref()
            .is_none_or(|w| (w.0.as_str(), w.1) != (kind, seed))
        {
            let settings = format!("minecraft:{kind}");
            let noise = WorldNoise::new(&data, &settings, seed).unwrap();
            world = Some((kind.to_string(), seed, noise));
        }
        let noise = &world.as_ref().unwrap().2;
        let mut blocks = vec![0u16; 384 * 256];
        NoiseChunk::new(noise, cx, cz).fill(cx, cz, &mut blocks);
        let want: Vec<i64> = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let got = section_hashes(noise, &blocks);
        let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
        if !diff.is_empty() {
            bad.push(format!("{kind} {seed} ({cx},{cz}): секции {diff:?}"));
        }
    }
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

/// Пропуск ячеек с ясным знаком плотности не меняет ни одного блока: чанки разных измерений и зерен
/// сравниваются с расчетом каждого блока.
#[test]
fn cell_skip_matches_full_evaluation() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    for settings in [
        "minecraft:overworld",
        "minecraft:large_biomes",
        "minecraft:amplified",
        "minecraft:nether",
        "minecraft:end",
        "minecraft:caves",
        "minecraft:floating_islands",
    ] {
        for seed in [1i64, -4_172_144_997_902_289_642] {
            let world = WorldNoise::new(&data, settings, seed).unwrap();
            let s = &world.settings;
            let len = s.height as usize * 256;
            let (mut fast, mut full) = (vec![0u16; len], vec![0u16; len]);
            for i in 0..12 {
                let (cx, cz) = (i * 37 - 200, i * i * 11 - 90);
                NoiseChunk::new(&world, cx, cz).fill(cx, cz, &mut fast);
                NoiseChunk::new(&world, cx, cz)
                    .without_cell_skip()
                    .fill(cx, cz, &mut full);
                assert!(
                    fast == full,
                    "{settings}, зерно {seed}, чанк ({cx},{cz}): блоки расходятся"
                );
            }
        }
    }
}
