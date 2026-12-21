//! Сверка графа density functions с ванильным роутером Overworld (`tools/oracle`).
//! Нужны данные из `reference/vanilla-data`; без них тест пропускается.

use column_worldgen::data::DataDir;
use column_worldgen::density::{Builder, Noises};
use std::collections::BTreeMap;

fn load(file: &str) -> BTreeMap<String, Vec<i64>> {
    let path = format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .map(|line| {
            let (head, vals) = line.split_once(" :").expect("формат строки");
            (
                head.to_string(),
                vals.split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn overworld_router_matches_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = load("density.txt");
    let points: Vec<[i32; 3]> = golden["dfpoints"]
        .chunks(3)
        .map(|c| [c[0] as i32, c[1] as i32, c[2] as i32])
        .collect();

    let settings = data
        .worldgen("noise_settings", "minecraft:overworld")
        .unwrap();
    let mut b = Builder::new(&data);
    let r = b.router(&settings).unwrap();
    let graph = b.finish();

    let roots = [
        ("barrier", r.barrier),
        ("floodedness", r.fluid_level_floodedness),
        ("spread", r.fluid_level_spread),
        ("lava", r.lava),
        ("temperature", r.temperature),
        ("vegetation", r.vegetation),
        ("continents", r.continents),
        ("erosion", r.erosion),
        ("depth", r.depth),
        ("ridges", r.ridges),
        ("surface", r.preliminary_surface_level),
        ("final", r.final_density),
        ("vein_toggle", r.vein_toggle),
        ("vein_ridged", r.vein_ridged),
        ("vein_gap", r.vein_gap),
    ];

    let mut bad = Vec::new();
    for seed in [0i64, 12345, -987654321] {
        let noises = Noises::new(&graph, seed, false).unwrap();
        for (name, id) in roots {
            let want = &golden[&format!("density {seed} {name}")];
            let mut got = vec![
                graph.min_value(id).to_bits() as i64,
                graph.max_value(id).to_bits() as i64,
            ];
            for p in &points {
                got.push(graph.compute(&noises, id, p[0], p[1], p[2]).to_bits() as i64);
            }
            assert_eq!(got.len(), want.len());
            for (i, (g, w)) in got.iter().zip(want).enumerate() {
                if g != w {
                    bad.push(format!(
                        "seed {seed} {name} [{i}]: {} != {} (ожидалось)",
                        f64::from_bits(*g as u64),
                        f64::from_bits(*w as u64)
                    ));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} расхождений, первые:\n{}",
        bad.len(),
        bad[..bad.len().min(15)].join("\n")
    );
}
