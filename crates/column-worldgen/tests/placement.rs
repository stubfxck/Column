//! Сверка размещения структур с настоящим `StructureStart.placeInChunk` ванили (`tools/oracle`,
//! ORACLE_ONLY=placement). Фичи отключены: проверяется только структурная часть `applyBiomeDecoration`.
//! Для каждой строки эталона строится 3x3 чанка (с бородой структур), центральный декорируется,
//! сравниваются хеши блоков, таблицы добычи блоков-сущностей, отметки постобработки и тики, а
//! строки `ents` дают вид, место и поворот каждой поставленной сущности.

mod common;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::{BlockData, ChunkData, flag};
use column_worldgen::features::providers::Vertical;
use column_worldgen::nbt::Tag;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::random::java_string_hash;
use column_worldgen::structure::world::StructureWorld;
use column_worldgen::surface::SurfaceWorld;

/// По пять чисел на сущность (вид, место, поворот) в порядке самих чисел, как у оракула.
fn entity_rows(chunks: &[ChunkData]) -> Vec<i64> {
    let mut rows: Vec<[i64; 5]> = chunks
        .iter()
        .flat_map(|c| &c.spawned)
        .map(|record| {
            let list = |name: &str| record.get(name).and_then(Tag::as_list).unwrap();
            let id = record.get("id").and_then(Tag::as_str).unwrap();
            let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = list("Pos") else {
                panic!("Pos у {id}");
            };
            let Tag::Float(yaw) = list("Rotation")[0] else {
                panic!("Rotation у {id}");
            };
            let bits = |v: &f64| v.to_bits() as i64;
            let kind = i64::from(java_string_hash(id));
            let yaw = i64::from(yaw.to_bits() as i32);
            [kind, bits(x), bits(y), bits(z), yaw]
        })
        .collect();
    rows.sort_unstable();
    rows.concat()
}

fn hashes(data: &BlockData, blocks: &[u16], names: &mut [i64]) -> Vec<i64> {
    let air = data.reg.default_state("minecraft:air").unwrap();
    let mut out = vec![0i64; blocks.len() >> 12];
    for (section, cells) in blocks.chunks(4096).enumerate() {
        // `ProtoChunk.getBlockState` отдает обычный воздух, пока в секции нет ничего кроме воздуха
        let empty = cells.iter().all(|&b| data.has(b, flag::AIR));
        for (idx, &b) in cells.iter().enumerate() {
            let b = if empty { air } else { b };
            if names[b as usize] == 0 {
                names[b as usize] = java_string_hash(&data.reg.format_state(b)) as i64;
            }
            let term = names[b as usize]
                .wrapping_mul((idx as i64) * 2 + 1)
                .wrapping_mul(0x9E3779B97F4A7C15u64 as i64);
            out[section] = out[section].wrapping_add(term);
        }
    }
    out
}

/// Хеш таблиц добычи: то же, что считает оракул.
fn loot_hash(chunk: &ChunkData) -> i64 {
    let mut sum = 0i64;
    for (pos, (table, seed)) in &chunk.loot {
        let th = java_string_hash(table) as i64;
        let h = (pos.0 as i64)
            .wrapping_mul(1000003)
            .wrapping_add(pos.1 as i64)
            .wrapping_mul(1000003)
            .wrapping_add(pos.2 as i64)
            .wrapping_mul(1000003)
            .wrapping_add(th)
            .wrapping_mul(1000003)
            .wrapping_add(*seed);
        sum = sum.wrapping_add(h);
    }
    sum
}

#[test]
fn placement_matches_vanilla() {
    check_placement(
        "minecraft:overworld",
        MultiNoiseBiomes::overworld(),
        Vertical {
            min_y: -64,
            height: 384,
        },
        63,
        "placement",
    );
}

#[test]
fn nether_placement_matches_vanilla() {
    check_placement(
        "minecraft:nether",
        MultiNoiseBiomes::nether(),
        Vertical {
            min_y: 0,
            height: 128,
        },
        32,
        "placement_nether",
    );
}

#[test]
fn the_end_placement_matches_vanilla() {
    check_placement(
        "minecraft:end",
        MultiNoiseBiomes::the_end(),
        Vertical {
            min_y: 0,
            height: 128,
        },
        0,
        "placement_the_end",
    );
}

fn check_placement(
    settings_id: &str,
    biomes: MultiNoiseBiomes,
    vert: Vertical,
    sea_level: i32,
    prefix: &str,
) {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    // Файлы `<prefix>*.txt`: каждая группа структур сверяется отдельным запуском оракула.
    // У Верхнего мира префикс `placement` общий с файлами других измерений: их исключаем.
    let overworld = prefix == "placement";
    let dir = format!("{}/tests/golden", env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with(prefix)
                    && n.ends_with(".txt")
                    && !(overworld
                        && (n.starts_with("placement_nether")
                            || n.starts_with("placement_the_end")))
            })
        })
        .collect();
    files.sort();
    if files.is_empty() {
        eprintln!("нет эталона {prefix}*.txt, пропуск");
        return;
    }
    let blocks = BlockData::load(&data).unwrap();
    let decorator = Decorator::new(&data, &blocks, vert, &[]).unwrap();
    let mut names = vec![0i64; blocks.reg.state_count()];
    // Оракул каждый файл считает с чистого листа, а части структур помнят уже поставленное
    // (сундук, спавнер), поэтому и здесь на каждый файл свои старты.
    let mut runs: Vec<(String, i64)> = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        for line in text.lines().filter(|l| l.starts_with("place ")) {
            let seed: i64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
            if !runs.iter().any(|(t, s)| *s == seed && *t == text) {
                runs.push((text.clone(), seed));
            }
        }
    }
    let mut bad = Vec::new();
    let mut checked = 0;
    let mut by_structure: std::collections::BTreeMap<String, i32> = Default::default();
    for (text, seed) in &runs {
        let seed = *seed;
        let mut world = WorldNoise::new(&data, settings_id, seed).unwrap();
        let surface = SurfaceWorld::new(&data, settings_id, &mut world, seed, &biomes).unwrap();
        let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
        let structures = StructureWorld::new(&data, &world, &biomes, seed, None).unwrap();
        if seed == 0 {
            // Порядок структур по шагам: от него зависит `index` в `setFeatureSeed`.
            for line in text.lines().filter(|l| l.starts_with("sorder ")) {
                let mut it = line.split_whitespace().skip(1);
                let step: usize = it.next().unwrap().parse().unwrap();
                let index: usize = it.next().unwrap().parse().unwrap();
                let id = it.next().unwrap();
                assert_eq!(
                    structures.step_order().get(step).and_then(|s| s.get(index)),
                    Some(&id.to_string()),
                    "порядок структур: шаг {step}, индекс {index}"
                );
            }
        }
        let pipeline = Pipeline {
            world: &world,
            surface: &surface,
            carvers: &carvers,
            biomes: &biomes,
            blocks: &blocks,
            decorator: &decorator,
            vert,
            seed,
            sea_level,
            dimension: column_worldgen::dimension::Dimension::ALL
                .into_iter()
                .find(|d| d.noise_settings == settings_id)
                .unwrap(),
            structures: Some((&structures, &data)),
            timing: Default::default(),
        };
        let generator = pipeline.generator();
        for line in text.lines().filter(|l| l.starts_with("place ")) {
            let (head, vals) = line.split_once(" :").unwrap();
            let mut it = head.split_whitespace().skip(1);
            let line_seed: i64 = it.next().unwrap().parse().unwrap();
            if line_seed != seed {
                continue;
            }
            let cx: i32 = it.next().unwrap().parse().unwrap();
            let cz: i32 = it.next().unwrap().parse().unwrap();
            let id = it.next().unwrap().to_string();
            let want: Vec<i64> = vals
                .split_whitespace()
                .map(|v| v.parse().unwrap())
                .collect();
            let mut chunks = Vec::new();
            for dz in -1..=1 {
                for dx in -1..=1 {
                    chunks.push(pipeline.pre_features_with(generator.as_ref(), cx + dx, cz + dz));
                }
            }
            let pre: Vec<i64> = chunks
                .iter()
                .map(|c| {
                    hashes(&blocks, &c.blocks.to_vec(), &mut names)
                        .iter()
                        .fold(0i64, |a, h| a.wrapping_add(*h))
                })
                .collect();
            let before = chunks[4].blocks.clone();
            let chunks = pipeline.decorate(generator.as_ref(), (cx, cz), chunks);
            if std::env::var("RCHG").is_ok() {
                for (i, (b, a)) in before.iter().zip(chunks[4].blocks.iter()).enumerate() {
                    if b != a {
                        eprintln!(
                            "rchg {cx} {cz} {} {} {} {}",
                            cx * 16 + (i & 15) as i32,
                            (i >> 8) as i32 + vert.min_y,
                            cz * 16 + ((i >> 4) & 15) as i32,
                            blocks.reg.format_state(*a)
                        );
                    }
                }
            }
            let mut got = Vec::new();
            for c in &chunks {
                got.push(
                    hashes(&blocks, &c.blocks.to_vec(), &mut names)
                        .iter()
                        .fold(0i64, |a, h| a.wrapping_add(*h)),
                );
            }
            got.extend(hashes(&blocks, &chunks[4].blocks.to_vec(), &mut names));
            got.push(
                chunks
                    .iter()
                    .fold(0i64, |a, c| a.wrapping_add(loot_hash(c))),
            );
            got.extend(pre);
            got.extend(common::meta_hashes(&blocks, &chunks));
            let head = format!("ents {seed} {cx} {cz} {id} :");
            let ents: Vec<i64> = text
                .lines()
                .find_map(|l| l.strip_prefix(&head))
                .into_iter()
                .flat_map(str::split_whitespace)
                .map(|v| v.parse().unwrap())
                .collect();
            let placed = entity_rows(&chunks);
            if placed != ents {
                bad.push(format!(
                    "{id} seed {seed} chunk ({cx},{cz}): сущности, ждали {}, получили {}",
                    ents.len() / 5,
                    placed.len() / 5
                ));
            }
            let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
            checked += 1;
            *by_structure.entry(id.clone()).or_default() += 1;
            if !diff.is_empty() {
                bad.push(format!("{id} seed {seed} chunk ({cx},{cz}): {diff:?}"));
            }
        }
    }
    eprintln!("проверено чанков: {checked}; по структурам: {by_structure:?}");
    assert!(checked > 0, "в эталоне нет чанков");
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
