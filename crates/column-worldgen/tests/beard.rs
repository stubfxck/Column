//! Сверка бороды структур: стадия noise в чанках вокруг стартов с подгонкой рельефа.
//! Эталон: настоящий `Beardifier.forStructuresInChunk` ванили (`tools/oracle`, ORACLE_ONLY=beard).

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::data::DataDir;
use column_worldgen::features::level::BlockData;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::structure::generate::Generator;
use column_worldgen::structure::world::StructureWorld;

mod common;

use common::section_hashes;

#[test]
fn beard_matches_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/beard.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let blocks_data = BlockData::load(&data).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let mut bad = Vec::new();
    let mut checked = 0;
    let mut seeds: Vec<i64> = Vec::new();
    for line in text.lines().filter(|l| l.starts_with("beard ")) {
        let seed: i64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        if !seeds.contains(&seed) {
            seeds.push(seed);
        }
    }
    for seed in seeds {
        let world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
        let structures = StructureWorld::new(&data, &world, &biomes, seed, None).unwrap();
        let generator = Generator::new(&world, &biomes, seed, &data, &blocks_data);
        for line in text.lines().filter(|l| l.starts_with("beard ")) {
            let (head, vals) = line.split_once(" :").unwrap();
            let mut it = head.split_whitespace().skip(1);
            let line_seed: i64 = it.next().unwrap().parse().unwrap();
            if line_seed != seed {
                continue;
            }
            let cx: i32 = it.next().unwrap().parse().unwrap();
            let cz: i32 = it.next().unwrap().parse().unwrap();
            let want: Vec<i64> = vals
                .split_whitespace()
                .map(|v| v.parse().unwrap())
                .collect();
            let beard = structures.beardifier(&generator, cx, cz);
            if beard.is_empty() {
                bad.push(format!("seed {seed} ({cx},{cz}): у нас борода пуста"));
                continue;
            }
            let mut blocks = vec![0u16; 384 * 256];
            NoiseChunk::new(&world, cx, cz)
                .with_beardifier(beard)
                .fill(cx, cz, &mut blocks);
            let got = section_hashes(&world, &blocks);
            let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
            checked += 1;
            if !diff.is_empty() {
                bad.push(format!("seed {seed} chunk ({cx},{cz}): секции {diff:?}"));
            }
        }
    }
    eprintln!("проверено чанков с бородой: {checked}");
    assert!(checked > 0, "в эталоне нет чанков с бородой");
    assert!(
        bad.is_empty(),
        "расхождения ({}):\n{}",
        bad.len(),
        bad[..bad.len().min(20)].join("\n")
    );
}
