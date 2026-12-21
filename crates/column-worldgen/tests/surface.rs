//! Сверка стадии surface с настоящим `SurfaceSystem` на `ProtoChunk` (`tools/oracle`).
//! Нужны данные из `reference/vanilla-data`; без них тест пропускается.

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::data::DataDir;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::surface::SurfaceWorld;

mod common;

use common::section_hashes;

#[test]
fn overworld_surface_matches_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/surface.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let mut worlds: Vec<(i64, WorldNoise, SurfaceWorld)> = Vec::new();
    let mut bad = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut count = 0;
    for line in text.lines().filter(|l| l.starts_with("surface ")) {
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
            let mut world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
            let surface =
                SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
            worlds.push((seed, world, surface));
        }
        let (_, world, surface) = worlds.last().unwrap();
        let mut blocks = vec![0u16; 384 * 256];
        NoiseChunk::new(world, cx, cz).fill(cx, cz, &mut blocks);
        surface.build_surface(world, &biomes, cx, cz, &mut blocks);
        for &b in &blocks {
            seen.insert(world.states.name_or_empty(b).to_string());
        }
        let got = section_hashes(world, &blocks);
        let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
        if !diff.is_empty() {
            bad.push(format!("seed {seed} chunk ({cx},{cz}): секции {diff:?}"));
        }
        count += 1;
    }
    for need in [
        "minecraft:grass_block",
        "minecraft:dirt",
        "minecraft:sand",
        "minecraft:sandstone",
        "minecraft:red_sand",
        "minecraft:terracotta",
        "minecraft:bedrock",
        "minecraft:deepslate",
        "minecraft:snow_block",
        "minecraft:packed_ice",
        "minecraft:gravel",
        "minecraft:mycelium",
        "minecraft:mud",
        "minecraft:powder_snow",
    ] {
        assert!(
            seen.contains(need),
            "в эталонных чанках нет {need}: проверка неполная"
        );
    }
    assert!(count >= 90, "мало чанков: {count}");
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
