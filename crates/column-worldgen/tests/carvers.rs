//! Сверка карверов с настоящими `CaveWorldCarver`/`CanyonWorldCarver` (`tools/oracle`).
//! Нужны данные из `reference/vanilla-data`; без них тест пропускается.

mod common;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::jmath::sin_table_hash;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::surface::SurfaceWorld;
use common::section_hashes;

#[test]
fn sine_table_matches_vanilla() {
    let path = format!("{}/tests/golden/sin.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let want: i64 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    assert_eq!(sin_table_hash(), want);
}

#[test]
fn overworld_carvers_match_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/surface.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let mut current: Option<(i64, WorldNoise, SurfaceWorld, Carvers)> = None;
    let mut bad = Vec::new();
    let mut count = 0;
    let mut carved_chunks = 0;
    for line in text.lines().filter(|l| l.starts_with("carved ")) {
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
        if current.as_ref().map(|w| w.0) != Some(seed) {
            let mut world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
            let surface =
                SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
            let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
            current = Some((seed, world, surface, carvers));
        }
        let (_, world, surface, carvers) = current.as_ref().unwrap();
        let mut blocks = vec![0u16; 384 * 256];
        NoiseChunk::new(world, cx, cz).fill(cx, cz, &mut blocks);
        surface.build_surface(world, &biomes, cx, cz, &mut blocks);
        let before = section_hashes(world, &blocks);
        carvers.carve_chunk(world, surface, &biomes, cx, cz, &mut blocks);
        let got = section_hashes(world, &blocks);
        if got != before {
            carved_chunks += 1;
        }
        let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
        if !diff.is_empty() {
            bad.push(format!("seed {seed} chunk ({cx},{cz}): секции {diff:?}"));
        }
        count += 1;
    }
    assert!(count >= 90, "мало чанков: {count}");
    assert!(
        carved_chunks * 2 > count,
        "карверы тронули лишь {carved_chunks} из {count} чанков: проверка неполная"
    );
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
