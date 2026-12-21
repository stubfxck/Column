//! Сверка таблиц биомов и поиска с ванилью (`tools/oracle`, файл `golden/biomes.txt`).
//! Поиск с памятью последнего результата зависит от порядка запросов, поэтому они
//! выполняются в том же порядке, что и в оракуле.

use column_worldgen::biome_source::{ClimateSampler, MultiNoiseBiomes};
use column_worldgen::climate::{ParameterPoint, Searcher, TargetPoint};
use column_worldgen::data::DataDir;
use column_worldgen::density::{Builder, Noises};
use column_worldgen::random::java_string_hash;

fn fingerprints(points: &[(ParameterPoint, &str)]) -> Vec<(usize, i64)> {
    let mut fp = 0i64;
    let mut out = Vec::new();
    let mix = |fp: i64, v: i64| fp.wrapping_mul(1000003).wrapping_add(v);
    for (i, (pt, name)) in points.iter().enumerate() {
        fp = mix(fp, java_string_hash(name) as i64);
        for p in [
            pt.temperature,
            pt.humidity,
            pt.continentalness,
            pt.erosion,
            pt.depth,
            pt.weirdness,
        ] {
            fp = mix(fp, p.min);
            fp = mix(fp, p.max);
        }
        fp = mix(fp, pt.offset);
        if (i + 1) % 100 == 0 || i + 1 == points.len() {
            out.push((i + 1, fp));
        }
    }
    out
}

#[test]
fn biome_tables_and_search_match_vanilla() {
    let path = format!("{}/tests/golden/biomes.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let overworld = MultiNoiseBiomes::overworld();
    let nether = MultiNoiseBiomes::nether();

    let mut want_p = Vec::new();
    let mut want_n = Vec::new();
    let mut searcher = Searcher::new();
    let mut bad = Vec::new();
    let data = DataDir::vanilla();
    let mut worlds: Vec<(
        i64,
        column_worldgen::density::Graph,
        Noises,
        column_worldgen::density::Router,
    )> = Vec::new();
    let (mut a_count, mut b_count) = (0, 0);

    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f[0] {
            "p" => want_p.push((f[1].parse::<usize>().unwrap(), f[2].parse::<i64>().unwrap())),
            "n" => want_n.push((f[1].parse::<usize>().unwrap(), f[2].parse::<i64>().unwrap())),
            "a" => {
                let v: Vec<i64> = f[1..7].iter().map(|x| x.parse().unwrap()).collect();
                let t = TargetPoint {
                    temperature: v[0],
                    humidity: v[1],
                    continentalness: v[2],
                    erosion: v[3],
                    depth: v[4],
                    weirdness: v[5],
                };
                let got = overworld.list().find(&t, &mut searcher);
                if *got != f[7] {
                    bad.push(format!("a {v:?}: {got} != {}", f[7]));
                }
                a_count += 1;
            }
            "b" => {
                let Some(data) = &data else { continue };
                let seed: i64 = f[1].parse().unwrap();
                if worlds.last().map(|w| w.0) != Some(seed) {
                    let settings = data
                        .worldgen("noise_settings", "minecraft:overworld")
                        .unwrap();
                    let mut b = Builder::new(data);
                    let router = b.router(&settings).unwrap();
                    let graph = b.finish();
                    let noises = Noises::new(&graph, seed, false).unwrap();
                    worlds.push((seed, graph, noises, router));
                }
                let w = worlds.last().unwrap();
                let sampler = ClimateSampler::new(&w.1, &w.2, w.3);
                let q: Vec<i32> = f[2..5].iter().map(|x| x.parse().unwrap()).collect();
                let got = overworld.biome_at(&sampler, &mut searcher, q[0], q[1], q[2]);
                if got != f[5] {
                    bad.push(format!("b seed {seed} {q:?}: {got} != {}", f[5]));
                }
                b_count += 1;
            }
            other => panic!("неизвестная строка {other}"),
        }
    }
    let got_p = fingerprints(overworld.list().values());
    let got_n = fingerprints(nether.list().values());
    assert_eq!(got_p, want_p, "таблица параметров Overworld");
    assert_eq!(got_n, want_n, "таблица параметров Нижнего мира");
    assert!(a_count > 1000, "мало проверок поиска: {a_count}");
    if data.is_some() {
        assert!(b_count > 1000, "мало проверок сэмплера: {b_count}");
    }
    assert!(
        bad.is_empty(),
        "{} расхождений, первые:\n{}",
        bad.len(),
        bad[..bad.len().min(15)].join("\n")
    );
}
