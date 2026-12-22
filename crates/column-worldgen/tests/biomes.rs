//! Сверка таблиц биомов и поиска с ванилью (`tools/oracle`, файл `golden/biomes.txt`).
//! Поиск с памятью последнего результата зависит от порядка запросов, поэтому они
//! выполняются в том же порядке, что и в оракуле.

use column_worldgen::biome_source::{ClimateSampler, MultiNoiseBiomes};
use column_worldgen::climate::{ParameterPoint, Searcher, TargetPoint};
use column_worldgen::data::DataDir;
use column_worldgen::density::{Builder, Noises};
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::random::java_string_hash;
use column_worldgen::spawn;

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

/// Поиск с подсказкой дает тот же лист, расстояние и признак единственности, что и без нее.
#[test]
fn hinted_search_equals_plain() {
    let mut s: u64 = 0x9e3779b97f4a7c15;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        ((s >> 11) as f64 / (1u64 << 53) as f64) as f32
    };
    for list in [MultiNoiseBiomes::overworld(), MultiNoiseBiomes::nether()] {
        let list = list.list();
        let n = list.values().len();
        for i in 0..20000 {
            let mut v = || next() * 4.0 - 2.0;
            let t = if i % 2 == 0 {
                TargetPoint::from_floats(v(), v(), v(), v(), v() * 0.5 + 0.5, v())
            } else {
                // Цель на границах параметров листа: так появляются ничьи.
                let leaf = (next() * n as f32) as usize % n;
                let p = &list.values()[leaf].0;
                let pick = |q: &column_worldgen::climate::Parameter, r: f32| {
                    (if r < 0.5 { q.min } else { q.max }) as f32 / 10000.0
                };
                let (a, b, c, d, e, f) = (next(), next(), next(), next(), next(), next());
                TargetPoint::from_floats(
                    pick(&p.temperature, a),
                    pick(&p.humidity, b),
                    pick(&p.continentalness, c),
                    pick(&p.erosion, d),
                    pick(&p.depth, e),
                    pick(&p.weirdness, f),
                )
            };
            let hint = (i % 3 != 0).then(|| (next() * n as f32) as usize % n);
            let plain = list.tie_info(&t);
            let fast = list.tie_info_hinted(&t, hint);
            assert_eq!(
                (plain.first, plain.distance, plain.unique),
                (fast.first, fast.distance, fast.unique),
                "цель {i}, подсказка {hint:?}"
            );
        }
    }
}

#[test]
fn spawn_search_matches_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        return;
    };
    let path = format!("{}/tests/golden/spawn.txt", env!("CARGO_MANIFEST_DIR"));
    let settings = data
        .worldgen("noise_settings", "minecraft:overworld")
        .unwrap();
    let targets = spawn::targets(&settings).unwrap();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let ["spawn", seed, ":", x, z] = fields[..] else {
            panic!("строка эталона: {line}");
        };
        let world = WorldNoise::new(&data, "minecraft:overworld", seed.parse().unwrap()).unwrap();
        let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
        let found = spawn::find(&targets, &sampler);
        assert_eq!(found, (x.parse().unwrap(), z.parse().unwrap()), "{line}");
    }
}
