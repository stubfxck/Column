//! Свет на синтетических областях со случайными состояниями всего реестра (формы окклюзии, затухание,
//! излучение): эталон это настоящий `LevelLightEngine` ванили (`lightsyn` в `tests/golden/features.txt`).

use column_worldgen::data::DataDir;
use column_worldgen::features::level::BlockData;
use column_worldgen::light::light_chunk;
use column_worldgen::paged::Paged;

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

/// Тот же хеш клетки, что `LightOracle.cell`.
fn cell(c: i64, x: i64, y: i64, z: i64) -> u64 {
    mix((c as u64)
        .wrapping_mul(0x9E3779B97F4A7C15)
        .wrapping_add(((x + 1000) as u64).wrapping_mul(0xBF58476D1CE4E5B9))
        .wrapping_add(((z + 1000) as u64).wrapping_mul(0x94D049BB133111EB))
        .wrapping_add(((y + 100) as u64).wrapping_mul(0xD6E8FEB86659FD93)))
}

/// Параметры случая: как `LightOracle.SYN`.
const SYN: [[u64; 3]; 6] = [
    [300, 30, 150],
    [50, 5, 100],
    [600, 100, 250],
    [200, 1, 50],
    [400, 60, 0],
    [100, 200, 300],
];

fn region(case: usize, stone: u16, count: u64, air: u16) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    for cz in -1..=1i64 {
        for cx in -1..=1i64 {
            let mut blocks = vec![air; 384 * 256];
            for lz in 0..16i64 {
                for lx in 0..16i64 {
                    let (wx, wz) = (cx * 16 + lx, cz * 16 + lz);
                    let top = (cell(case as i64, wx >> 2, -1, wz >> 2) % 90) as i64 - 20;
                    for y in -64..320i64 {
                        let r = cell(case as i64, wx, y, wz);
                        let roll = r % 1000;
                        let s = if y <= top {
                            if roll < SYN[case][0] {
                                (mix(r) % count) as u16
                            } else if roll < SYN[case][0] + SYN[case][2] {
                                continue;
                            } else {
                                stone
                            }
                        } else {
                            if roll >= SYN[case][1] {
                                continue;
                            }
                            (mix(r) % count) as u16
                        };
                        blocks[(((y + 64) as usize) << 8) | ((lz as usize) << 4) | lx as usize] = s;
                    }
                }
            }
            out.push(blocks);
        }
    }
    out
}

#[test]
fn light_matches_vanilla_on_random_states() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let text = std::fs::read_to_string(format!(
        "{}/tests/golden/features.txt",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let blocks = BlockData::load(&data).unwrap();
    let count = blocks.reg.state_count() as u64;
    let mut checked = 0;
    let mut bad = Vec::new();
    for line in text.lines().filter(|l| l.starts_with("lightsyn ")) {
        let (head, vals) = line.split_once(" :").unwrap();
        let case: usize = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        let want: Vec<i64> = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let stone = want[0] as u16;
        let chunks = region(case, stone, count, blocks.air);
        let paged: Vec<Paged<u16>> = chunks.iter().map(|c| Paged::from_slice(c)).collect();
        let refs: Vec<&Paged<u16>> = paged.iter().collect();
        let light = light_chunk(&blocks, &refs, -64, 384);
        let hash = |v: &[u8]| {
            v.iter()
                .fold(0i64, |h, b| h.wrapping_mul(31).wrapping_add(i64::from(*b)))
        };
        let mut got = Vec::new();
        for layer in [&light.sky, &light.block] {
            for s in 0..layer.len() / 4096 {
                got.push(hash(layer.page(s)));
            }
        }
        let diff: Vec<usize> = (0..got.len()).filter(|&i| got[i] != want[1 + i]).collect();
        if !diff.is_empty() {
            bad.push(format!("случай {case}: секции {diff:?}"));
        }
        checked += 1;
    }
    assert!(checked >= 6, "мало случаев: {checked}");
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
