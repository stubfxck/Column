//! Сверка размещения структур с настоящим кодом ванили (`tools/oracle/StructureOracle`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use column_worldgen::biome_source::{ClimateSampler, MultiNoiseBiomes};
use column_worldgen::climate::Searcher;
use column_worldgen::data::DataDir;
use column_worldgen::features::level::BlockData;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::random::java_string_hash;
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

/// Высота по колонке (`iterateNoiseColumn`) совпадает с высотой из полного заполнения чанка.
#[test]
fn column_height_matches_chunk_fill() {
    use column_worldgen::noise_chunk::NoiseChunk;
    let Some(data) = DataDir::vanilla() else {
        return;
    };
    let world = WorldNoise::new(&data, "minecraft:overworld", 12345).unwrap();
    let (cx, cz) = (3, -5);
    let mut blocks = vec![0; 16 * 16 * 384];
    NoiseChunk::new(&world, cx, cz).fill(cx, cz, &mut blocks);
    let min_y = world.settings.min_y;
    for lx in (0..16).step_by(3) {
        for lz in (0..16).step_by(5) {
            let top = (0..384)
                .rev()
                .find(|&y| blocks[(y << 8) | (lz << 4) | lx] != 0)
                .map_or(None, |y| Some(y as i32 + min_y + 1));
            let got =
                NoiseChunk::column_height(&world, cx * 16 + lx as i32, cz * 16 + lz as i32, &|b| {
                    b != 0
                });
            assert_eq!(got, top, "колонка {lx},{lz}");
        }
    }
}

fn piece_hash(start: &column_worldgen::structure::generate::Start) -> i64 {
    let mut hash = 0i64;
    for p in &start.pieces {
        let fields = [
            java_string_hash(&format!("minecraft:{}", p.kind)) as i64,
            p.bbox.min_x as i64,
            p.bbox.min_y as i64,
            p.bbox.min_z as i64,
            p.bbox.max_x as i64,
            p.bbox.max_y as i64,
            p.bbox.max_z as i64,
            p.orientation.map_or(-1, |d| d.ordinal() as i64),
            p.gen_depth as i64,
        ];
        for v in fields {
            hash = hash.wrapping_mul(1_000_003).wrapping_add(v);
        }
    }
    hash
}

/// Старты структур совпадают с `ChunkGenerator.createStructures` ванили (только портированные наборы).
#[test]
fn starts_match_vanilla() {
    check_starts(
        "minecraft:overworld",
        MultiNoiseBiomes::overworld(),
        "structure_starts.txt",
    );
}

#[test]
fn nether_starts_match_vanilla() {
    check_starts(
        "minecraft:nether",
        MultiNoiseBiomes::nether(),
        "structure_starts_nether.txt",
    );
}

#[test]
fn the_end_starts_match_vanilla() {
    check_starts(
        "minecraft:end",
        MultiNoiseBiomes::the_end(),
        "structure_starts_the_end.txt",
    );
}

fn check_starts(settings_id: &str, biomes: MultiNoiseBiomes, file: &str) {
    use column_worldgen::structure::generate::{Generator, Structures};
    let Some(data) = DataDir::vanilla() else {
        return;
    };
    let path = format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"));
    if !std::path::Path::new(&path).exists() {
        eprintln!("нет эталона {file}, пропуск");
        return;
    }
    let text = std::fs::read_to_string(path).unwrap();
    let radius: i32 = text
        .lines()
        .find(|l| l.starts_with("radius "))
        .and_then(|l| l.split(" : ").nth(1))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let block_data = BlockData::load(&data).unwrap();
    let possible: BTreeSet<String> = biomes
        .list()
        .values()
        .iter()
        .map(|(_, b)| b.to_string())
        .collect();
    let mut seeds: Vec<i64> = Vec::new();
    for line in text.lines().filter(|l| l.starts_with("start ")) {
        let seed: i64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        if !seeds.contains(&seed) {
            seeds.push(seed);
        }
    }
    let mut bad = Vec::new();
    let mut checked = 0;
    for seed in seeds {
        let world = WorldNoise::new(&data, settings_id, seed).unwrap();
        let generator = Generator::new(&world, &biomes, seed, &data, &block_data);
        let mut sets = StructureSets::load(&data, seed, &possible).unwrap();
        {
            let sampler = ClimateSampler::new(&world.graph, &world.noises, world.router);
            let searcher = RefCell::new(Searcher::new());
            sets.generate_rings(&|qx, qy, qz| {
                biomes.biome_at(&sampler, &mut searcher.borrow_mut(), qx, qy, qz)
            });
        }
        let structures = Structures::load(&data, &sets.sets).unwrap();
        // Ожидаемое: (cx, cz, структура) -> значения строки.
        let mut want = std::collections::BTreeMap::new();
        for line in text.lines().filter(|l| l.starts_with("start ")) {
            let (head, vals) = line.split_once(" :").unwrap();
            let mut it = head.split_whitespace().skip(1);
            let line_seed: i64 = it.next().unwrap().parse().unwrap();
            if line_seed != seed {
                continue;
            }
            let cx: i32 = it.next().unwrap().parse().unwrap();
            let cz: i32 = it.next().unwrap().parse().unwrap();
            let id = it.next().unwrap().to_string();
            let v: Vec<i64> = vals
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect();
            want.insert((cx, cz, id), v);
        }
        let mut got = std::collections::BTreeMap::new();
        for (index, set) in sets.sets.iter().enumerate() {
            if !structures.set_supported(set) {
                continue;
            }
            for cx in -radius..=radius {
                for cz in -radius..=radius {
                    if !sets.is_structure_chunk(index, cx, cz) {
                        continue;
                    }
                    if let Some(start) = structures.create_for_set(&generator, set, cx, cz) {
                        let b = start.bounding_box();
                        got.insert(
                            (cx, cz, start.structure.clone()),
                            vec![
                                b.min_x as i64,
                                b.min_y as i64,
                                b.min_z as i64,
                                b.max_x as i64,
                                b.max_y as i64,
                                b.max_z as i64,
                                start.pieces.len() as i64,
                                piece_hash(&start),
                            ],
                        );
                    }
                }
            }
        }
        let supported_ids: BTreeSet<&String> = sets
            .sets
            .iter()
            .filter(|s| structures.set_supported(s))
            .flat_map(|s| s.structures.iter().map(|e| &e.structure))
            .collect();
        for (key, v) in &want {
            if !supported_ids.contains(&key.2) {
                continue;
            }
            checked += 1;
            match got.get(key) {
                None => bad.push(format!("{seed} {key:?}: нет старта у нас")),
                Some(g) if g != v => {
                    bad.push(format!("{seed} {key:?}: ждали {v:?}, получили {g:?}"))
                }
                _ => {}
            }
        }
        for key in got.keys() {
            if !want.contains_key(key) {
                bad.push(format!("{seed} {key:?}: лишний старт"));
            }
        }
    }
    eprintln!("проверено стартов: {checked}");
    assert!(
        bad.is_empty(),
        "расхождения:\n{}",
        bad[..bad.len().min(20)].join("\n")
    );
}

/// Прямой `Structure.generate` по сетке чанков для каждой портированной структуры.
#[test]
fn forced_starts_match_vanilla() {
    check_forced(
        "minecraft:overworld",
        MultiNoiseBiomes::overworld(),
        "structure_starts.txt",
        "structure_forced",
    );
}

#[test]
fn nether_forced_starts_match_vanilla() {
    check_forced(
        "minecraft:nether",
        MultiNoiseBiomes::nether(),
        "structure_starts_nether.txt",
        "structure_forced_nether",
    );
}

#[test]
fn the_end_forced_starts_match_vanilla() {
    check_forced(
        "minecraft:end",
        MultiNoiseBiomes::the_end(),
        "structure_starts_the_end.txt",
        "structure_forced_the_end",
    );
}

fn check_forced(settings_id: &str, biomes: MultiNoiseBiomes, main: &str, prefix: &str) {
    use column_worldgen::structure::generate::{Generator, Structure};
    let Some(data) = DataDir::vanilla() else {
        return;
    };
    // Основной файл и дополнительные файлы группы (по группам структур).
    let golden = format!("{}/tests/golden", env!("CARGO_MANIFEST_DIR"));
    let Ok(mut text) = std::fs::read_to_string(format!("{golden}/{main}")) else {
        eprintln!("нет эталона {main}, пропуск");
        return;
    };
    // Файлы других измерений делят префикс `structure_forced`: берем лишь свои.
    let others = ["_nether", "_the_end"];
    let mut extra: Vec<_> = std::fs::read_dir(&golden)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with(prefix) && n.ends_with(".txt"))
        .filter(|n| {
            prefix.ends_with("_nether")
                || prefix.ends_with("_the_end")
                || !others
                    .iter()
                    .any(|o| n.starts_with(&format!("structure_forced{o}")))
        })
        .collect();
    extra.sort();
    for name in extra {
        text.push('\n');
        text.push_str(&std::fs::read_to_string(format!("{golden}/{name}")).unwrap());
    }
    let block_data = BlockData::load(&data).unwrap();
    let mut seeds: Vec<i64> = Vec::new();
    // Сетка по структуре: `fgrid <зерно> <id> : радиус шаг`.
    let mut grids = std::collections::HashMap::new();
    for line in text.lines().filter(|l| l.starts_with("fgrid ")) {
        let (head, vals) = line.split_once(" :").unwrap();
        let mut it = head.split_whitespace().skip(1);
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let id = it.next().unwrap().to_string();
        let v: Vec<i32> = vals
            .split_whitespace()
            .map(|x| x.parse().unwrap())
            .collect();
        grids.insert((seed, id), (v[0], v[1]));
    }
    for line in text.lines().filter(|l| l.starts_with("fgrid ")) {
        let seed: i64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        if !seeds.contains(&seed) {
            seeds.push(seed);
        }
    }
    let dir = data.root().join("data/minecraft/worldgen/structure");
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| {
            e.ok()?
                .file_name()
                .to_str()?
                .strip_suffix(".json")
                .map(|n| format!("minecraft:{n}"))
        })
        .collect();
    ids.sort();
    let structures: Vec<Structure> = ids
        .iter()
        .map(|id| Structure::load(&data, id).unwrap())
        .filter(Structure::is_supported)
        .collect();
    let mut bad = Vec::new();
    let mut checked = 0;
    for seed in seeds {
        let world = WorldNoise::new(&data, settings_id, seed).unwrap();
        let generator = Generator::new(&world, &biomes, seed, &data, &block_data);
        let mut want = std::collections::BTreeMap::new();
        for line in text.lines().filter(|l| l.starts_with("fstart ")) {
            let (head, vals) = line.split_once(" :").unwrap();
            let mut it = head.split_whitespace().skip(1);
            if it.next().unwrap().parse::<i64>().unwrap() != seed {
                continue;
            }
            let cx: i32 = it.next().unwrap().parse().unwrap();
            let cz: i32 = it.next().unwrap().parse().unwrap();
            let id = it.next().unwrap().to_string();
            let v: Vec<i64> = vals
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect();
            want.insert((cx, cz, id), v);
        }
        for structure in &structures {
            let Some(&(radius, step)) = grids.get(&(seed, structure.id.clone())) else {
                continue;
            };
            let mut cx = -radius;
            while cx <= radius {
                let mut cz = -radius;
                while cz <= radius {
                    let key = (cx, cz, structure.id.clone());
                    let got = structure.generate(&generator, cx, cz).map(|start| {
                        let b = start.bounding_box();
                        vec![
                            b.min_x as i64,
                            b.min_y as i64,
                            b.min_z as i64,
                            b.max_x as i64,
                            b.max_y as i64,
                            b.max_z as i64,
                            start.pieces.len() as i64,
                            piece_hash(&start),
                        ]
                    });
                    checked += 1;
                    if got.as_ref() != want.get(&key) {
                        bad.push(format!(
                            "{seed} {key:?}: ждали {:?}, получили {got:?}",
                            want.get(&key)
                        ));
                    }
                    cz += step;
                }
                cx += step;
            }
        }
    }
    eprintln!("проверено позиций: {checked}");
    // Структуры без единого эталонного старта проверены только на "ничего не получилось".
    let empty: Vec<&str> = structures
        .iter()
        .filter(|st| {
            !text
                .lines()
                .any(|l| l.starts_with("fstart ") && l.contains(&format!(" {} :", st.id)))
        })
        .map(|st| st.id.as_str())
        .collect();
    if !empty.is_empty() {
        eprintln!("нет эталонных стартов: {}", empty.join(", "));
    }
    // По три примера на каждую структуру: общий список легко забивается одной структурой.
    let mut per_id: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    for line in &bad {
        let id = line.split('"').nth(1).unwrap_or("?").to_string();
        let entry = per_id.entry(id).or_default();
        entry.0 += 1;
        if entry.1.len() < 3 {
            entry.1.push(line.clone());
        }
    }
    let report: Vec<String> = per_id
        .iter()
        .map(|(id, (n, ex))| format!("{id}: {n}\n  {}", ex.join("\n  ")))
        .collect();
    assert!(
        bad.is_empty(),
        "расхождения ({}):\n{}",
        bad.len(),
        report.join("\n")
    );
}

/// Отладка: `DUMP=зерно,cx,cz,id` печатает части старта (сравнивать с `FORCED_AT` оракула).
#[test]
#[ignore]
fn dump_start() {
    use column_worldgen::structure::generate::{Generator, Structure};
    use column_worldgen::structure::piece::PieceData;
    let Ok(spec) = std::env::var("DUMP") else {
        return;
    };
    let f: Vec<&str> = spec.split(',').collect();
    let seed: i64 = f[0].parse().unwrap();
    let (cx, cz): (i32, i32) = (f[1].parse().unwrap(), f[2].parse().unwrap());
    let data = DataDir::vanilla().unwrap();
    let block_data = BlockData::load(&data).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
    let generator = Generator::new(&world, &biomes, seed, &data, &block_data);
    let structure = Structure::load(&data, f[3]).unwrap();
    let Some(start) = structure.generate(&generator, cx, cz) else {
        println!("нет старта");
        return;
    };
    for (i, p) in start.pieces.iter().enumerate() {
        let b = p.bbox;
        let extra = match &p.data {
            PieceData::Jigsaw(j) => format!("{:?} {:?} {:?}", j.rotation, j.position, j.element),
            _ => String::new(),
        };
        println!(
            "PIECE {i} [{},{},{} .. {},{},{}] {extra}",
            b.min_x, b.min_y, b.min_z, b.max_x, b.max_y, b.max_z
        );
    }
}
