//! Сверка размещения структур с настоящим кодом ванили (`tools/oracle/StructureOracle`).

use std::cell::RefCell;
use std::collections::BTreeSet;

use column_worldgen::biome_source::{ClimateSampler, MultiNoiseBiomes};
use column_worldgen::climate::Searcher;
use column_worldgen::data::DataDir;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::structure::placement::{Kind, StructureSets};

#[test]
fn placement_matches_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/structures.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let possible: BTreeSet<String> = biomes
        .list()
        .values()
        .iter()
        .map(|(_, b)| b.to_string())
        .collect();
    let mut seeds: Vec<i64> = Vec::new();
    for line in text.lines() {
        let seed: i64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        if !seeds.contains(&seed) {
            seeds.push(seed);
        }
    }
    let mut bad = Vec::new();
    for seed in seeds {
        let world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
        let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
        let searcher = RefCell::new(Searcher::new());
        let biome_at = |qx: i32, qy: i32, qz: i32| {
            biomes.biome_at(&sampler, &mut searcher.borrow_mut(), qx, qy, qz)
        };
        let mut sets = StructureSets::load(&data, seed, &possible).unwrap();
        sets.generate_rings(&biome_at);
        for line in text.lines() {
            let (head, vals) = line.split_once(" :").unwrap();
            let mut it = head.split_whitespace();
            let (tag, line_seed, id) = (
                it.next().unwrap(),
                it.next().unwrap().parse::<i64>().unwrap(),
                it.next().unwrap(),
            );
            if line_seed != seed {
                continue;
            }
            let want: Vec<i32> = vals
                .split_whitespace()
                .map(|v| v.parse().unwrap())
                .collect();
            let index = sets
                .index_of(id)
                .unwrap_or_else(|| panic!("нет набора {id}"));
            let got: Vec<i32> = if tag == "rings" {
                assert!(matches!(
                    sets.sets[index].placement.kind,
                    Kind::ConcentricRings { .. }
                ));
                sets.ring_positions(index)
                    .unwrap()
                    .iter()
                    .flat_map(|&(x, z)| [x, z])
                    .collect()
            } else {
                let mut out = Vec::new();
                for cx in -64..=64 {
                    for cz in -64..=64 {
                        if sets.is_structure_chunk(index, cx, cz) {
                            out.extend([cx, cz]);
                        }
                    }
                }
                out
            };
            if got != want {
                bad.push(format!(
                    "{tag} {seed} {id}: ждали {} значений, получили {}",
                    want.len(),
                    got.len()
                ));
            }
        }
    }
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
