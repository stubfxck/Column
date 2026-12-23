//! Сверка стадии FEATURES с настоящими `PlacedFeature` ванили (`tools/oracle/FeatureOracle`).
//! Для каждой строки золотого файла генерируются 3x3 чанка (шум -> поверхность -> карверы),
//! центральный декорируется, затем сравниваются хеши по полным состояниям блоков, отметки
//! постобработки и тики.

mod common;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::{BlockData, ChunkData, FeatureLevel};
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::{NoiseChunk, WorldNoise};
use column_worldgen::random::java_string_hash;
use column_worldgen::surface::SurfaceWorld;

/// Стадии до FEATURES (шум, поверхность, карверы) с отметками постобработки.
struct Terrain<'a> {
    data: &'a BlockData,
    world: &'a WorldNoise,
    surface: &'a SurfaceWorld,
    carvers: &'a Carvers,
    biomes: &'a MultiNoiseBiomes,
    min_y: i32,
}

impl Terrain<'_> {
    /// Чанки 3x3 вокруг центра: z снаружи, x внутри.
    fn around(&self, cx: i32, cz: i32) -> Vec<ChunkData> {
        let mut chunks = Vec::new();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (x, z) = (cx + dx, cz + dz);
                let mut blocks = vec![0u16; 384 * 256];
                let mut marks = NoiseChunk::new(self.world, x, z).fill(x, z, &mut blocks);
                marks.extend(self.surface.build_surface(
                    self.world,
                    self.biomes,
                    x,
                    z,
                    &mut blocks,
                ));
                marks.extend(self.carvers.carve_chunk(
                    self.world,
                    self.surface,
                    self.biomes,
                    x,
                    z,
                    &mut blocks,
                ));
                let mut chunk = ChunkData::new(x, z, blocks, self.data, self.min_y);
                chunk.mark_cells(&marks);
                chunks.push(chunk);
            }
        }
        chunks
    }
}

fn hashes(data: &BlockData, blocks: &[u16], names: &mut [i64]) -> Vec<i64> {
    let mut out = vec![0i64; blocks.len() >> 12];
    for (idx, &b) in blocks.iter().enumerate() {
        if names[b as usize] == 0 {
            names[b as usize] = java_string_hash(&data.reg.format_state(b)) as i64;
        }
        let term = names[b as usize]
            .wrapping_mul(((idx & 0xFFF) as i64) * 2 + 1)
            .wrapping_mul(0x9E3779B97F4A7C15u64 as i64);
        out[idx >> 12] = out[idx >> 12].wrapping_add(term);
    }
    out
}

#[test]
fn features_match_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/features.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let block_data = BlockData::load(&data).unwrap();
    let vert = Vertical {
        min_y: -64,
        height: 384,
    };
    let mut order: Vec<&str> = Vec::new();
    for (_, b) in biomes.list().values() {
        if !order.contains(b) {
            order.push(b);
        }
    }
    let mut decorator = Decorator::new(&data, &block_data, vert, &order).unwrap();
    if check_skip_list(&decorator) {
        return;
    }
    // Отладка: `SKIP_EXTRA=id1,id2` отключает фичи и здесь, и в оракуле (та же переменная окружения),
    // так расхождение сужается до одной фичи.
    if let Ok(extra) = std::env::var("SKIP_EXTRA") {
        for id in extra.split(',') {
            decorator.disable(id);
        }
    }
    let mut names = vec![0i64; block_data.reg.state_count()];
    // Свет центрального чанка после декорации: `light сид cx cz : 26 небесных и 26 блочных хешей`.
    let lights: std::collections::HashMap<String, Vec<i64>> = text
        .lines()
        .filter(|l| l.starts_with("light "))
        .map(|l| {
            let (head, vals) = l.split_once(" :").unwrap();
            (
                head.strip_prefix("light ").unwrap().to_string(),
                vals.split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect(),
            )
        })
        .collect();
    let mut light_checked = 0;
    let mut bad = Vec::new();
    let mut count = 0;
    let mut changed = 0;
    let mut current: Option<(i64, String, WorldNoise, SurfaceWorld, Carvers)> = None;
    for line in text.lines().filter(|l| l.starts_with("features ")) {
        let (head, vals) = line.split_once(" :").unwrap();
        let mut it = head.split_whitespace().skip(1);
        let set = it.next().unwrap().to_string();
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let cx: i32 = it.next().unwrap().parse().unwrap();
        let cz: i32 = it.next().unwrap().parse().unwrap();
        let want: Vec<i64> = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        if current.as_ref().map(|c| (c.0, c.1.as_str())) != Some((seed, set.as_str())) {
            let mut world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
            let surface =
                SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
            let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
            current = Some((seed, set.clone(), world, surface, carvers));
        }
        let (_, _, world, surface, carvers) = current.as_ref().unwrap();
        let terrain = Terrain {
            data: &block_data,
            world,
            surface,
            carvers,
            biomes: &biomes,
            min_y: vert.min_y,
        };
        let chunks = terrain.around(cx, cz);
        let before = hashes(&block_data, &chunks[4].blocks.to_vec(), &mut names);
        let before_blocks = chunks[4].blocks.clone();
        let lookup = surface.biome_lookup(world, &biomes);
        let mut level = FeatureLevel::new(&block_data, vert, seed, 63, (cx, cz), chunks, lookup);
        decorator.decorate(&mut level);
        let chunks = level.into_chunks();
        let after = hashes(&block_data, &chunks[4].blocks.to_vec(), &mut names);
        if std::env::var("DUMP").is_ok_and(|d| d == format!("{seed}:{cx}:{cz}")) {
            let mut out = String::new();
            for (i, (b, a)) in before_blocks
                .iter()
                .zip(chunks[4].blocks.iter())
                .enumerate()
            {
                if b != a {
                    let y = (i >> 8) as i32 + vert.min_y;
                    let (x, z) = (cx * 16 + (i & 15) as i32, cz * 16 + ((i >> 4) & 15) as i32);
                    out.push_str(&format!(
                        "{x} {y} {z} {}\n",
                        block_data.reg.format_state(*a)
                    ));
                }
            }
            std::fs::write(std::env::var("DUMP_OUT").unwrap(), out).unwrap();
        }
        if after != before {
            changed += 1;
        }
        let mut got = Vec::new();
        for c in &chunks {
            got.push(
                hashes(&block_data, &c.blocks.to_vec(), &mut names)
                    .iter()
                    .fold(0i64, |a, h| a.wrapping_add(*h)),
            );
        }
        got.extend(after);
        got.extend(common::meta_hashes(&block_data, &chunks));
        let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
        if !diff.is_empty() {
            bad.push(format!("{set} seed {seed} chunk ({cx},{cz}): {diff:?}"));
        }
        if let Some(want_light) = lights.get(&format!("{seed} {cx} {cz}")) {
            let refs: Vec<_> = chunks.iter().map(|c| &c.blocks).collect();
            let light =
                column_worldgen::light::light_chunk(&block_data, &refs, vert.min_y, vert.height);
            let sections = light.sky.len() / 4096;
            let hash = |v: &[u8]| {
                v.iter()
                    .fold(0i64, |h, b| h.wrapping_mul(31).wrapping_add(i64::from(*b)))
            };
            let mut got_light = Vec::new();
            for layer in [&light.sky, &light.block] {
                for s in 0..sections {
                    got_light.push(hash(layer.page(s)));
                }
            }
            let bad_sections: Vec<usize> = (0..want_light.len())
                .filter(|&i| got_light.get(i) != Some(&want_light[i]))
                .collect();
            if !bad_sections.is_empty() {
                bad.push(format!(
                    "свет seed {seed} chunk ({cx},{cz}): {bad_sections:?}"
                ));
            }
            light_checked += 1;
        }
        count += 1;
    }
    assert!(count >= 30, "мало строк: {count}");
    assert!(light_checked >= 30, "мало проверок света: {light_checked}");
    assert!(
        changed * 2 > count,
        "декорация тронула лишь {changed} из {count}"
    );
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

/// Список пропускаемых фич (`tests/golden/features.skip`) читает и оракул: ванильная сторона
/// пропускает те же фичи. При `UPDATE_SKIP=1` файл переписывается по текущей реализации.
fn check_skip_list(decorator: &Decorator) -> bool {
    let path = format!("{}/tests/golden/features.skip", env!("CARGO_MANIFEST_DIR"));
    let current: String = decorator
        .unsupported()
        .keys()
        .map(|k| format!("{k}\n"))
        .collect();
    if std::env::var("UPDATE_SKIP").is_ok() {
        for (k, e) in decorator.unsupported() {
            eprintln!("{k}: {e}");
        }
        std::fs::write(&path, &current).unwrap();
        return true;
    }
    let saved = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        saved, current,
        "список пропускаемых фич устарел: UPDATE_SKIP=1 и пересъемка эталона оракулом"
    );
    false
}

/// Принудительная посадка каждой поддержанной настроенной фичи (деревья, лозы, глыбы, колодец, бамбук,
/// грибы, снег) в пяти точках чанка подряд одним ГСЧ: покрывает то, что обычная декорация в выборке
/// не встретила.
#[test]
fn forced_features_match_vanilla() {
    use column_worldgen::features::level::Heightmap;
    let Some(data) = DataDir::vanilla() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let path = format!("{}/tests/golden/features.txt", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let biomes = MultiNoiseBiomes::overworld();
    let block_data = BlockData::load(&data).unwrap();
    let vert = Vertical {
        min_y: -64,
        height: 384,
    };
    let mut order: Vec<&str> = Vec::new();
    for (_, b) in biomes.list().values() {
        if !order.contains(b) {
            order.push(b);
        }
    }
    let decorator = Decorator::new(&data, &block_data, vert, &order).unwrap();
    let mut names = vec![0i64; block_data.reg.state_count()];
    type Around = ((i32, i32), Vec<ChunkData>);
    let mut cache: Option<Around> = None;
    let mut current: Option<(i64, WorldNoise, SurfaceWorld, Carvers)> = None;
    let mut bad = Vec::new();
    let mut count = 0;
    let mut placed = 0;
    for line in text.lines().filter(|l| l.starts_with("forced ")) {
        let (head, vals) = line.split_once(" :").unwrap();
        let mut it = head.split_whitespace().skip(1);
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let cx: i32 = it.next().unwrap().parse().unwrap();
        let cz: i32 = it.next().unwrap().parse().unwrap();
        let salt: i32 = it.next().unwrap().parse().unwrap();
        let id = it.next().unwrap();
        let want: Vec<i64> = vals
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        if current.as_ref().map(|c| c.0) != Some(seed) {
            let mut world = WorldNoise::new(&data, "minecraft:overworld", seed).unwrap();
            let surface =
                SurfaceWorld::new(&data, "minecraft:overworld", &mut world, seed, &biomes).unwrap();
            let carvers = Carvers::new(&data, &mut world, seed, &biomes).unwrap();
            current = Some((seed, world, surface, carvers));
            cache = None;
        }
        let (_, world, surface, carvers) = current.as_ref().unwrap();
        if cache.as_ref().map(|c| c.0) != Some((cx, cz)) {
            let terrain = Terrain {
                data: &block_data,
                world,
                surface,
                carvers,
                biomes: &biomes,
                min_y: vert.min_y,
            };
            cache = Some(((cx, cz), terrain.around(cx, cz)));
        }
        let chunks = cache.as_ref().unwrap().1.clone();
        let lookup = surface.biome_lookup(world, &biomes);
        let mut level = FeatureLevel::new(&block_data, vert, seed, 63, (cx, cz), chunks, lookup);
        let feature = match decorator.configured(&data, &block_data, id) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("пропущено {id}: {e}");
                continue;
            }
        };
        let mut random = Decorator::forced_random(seed, cx, cz, salt);
        let mut ok = false;
        for (dx, dz) in [(8, 8), (3, 4), (13, 5), (5, 12), (12, 11)] {
            let (x, z) = (cx * 16 + dx, cz * 16 + dz);
            let y = level.height(Heightmap::OceanFloor, x, z);
            ok |= decorator.place_feature(&feature, &mut level, &mut random, (x, y, z));
        }
        if ok {
            placed += 1;
        }
        if std::env::var("DUMPT").is_ok_and(|d| d == format!("{seed}:{cx}:{cz}:{id}")) {
            let before = cache.as_ref().unwrap().1.clone();
            let chunks = level.into_chunks();
            let mut out = String::new();
            for (ci, c) in chunks.iter().enumerate() {
                let (dx, dz) = (ci as i32 % 3 - 1, ci as i32 / 3 - 1);
                for (i, (b, a)) in before[ci].blocks.iter().zip(c.blocks.iter()).enumerate() {
                    if b != a {
                        let y = (i >> 8) as i32 + vert.min_y;
                        let (bx, bz) = (
                            (cx + dx) * 16 + (i & 15) as i32,
                            (cz + dz) * 16 + ((i >> 4) & 15) as i32,
                        );
                        out.push_str(&format!(
                            "{bx} {y} {bz} {}\n",
                            block_data.reg.format_state(*a)
                        ));
                    }
                }
            }
            std::fs::write(std::env::var("DUMP_OUT").unwrap(), out).unwrap();
            continue;
        }
        let chunks = level.into_chunks();
        let mut got: Vec<i64> = chunks
            .iter()
            .map(|c| {
                hashes(&block_data, &c.blocks.to_vec(), &mut names)
                    .iter()
                    .fold(0i64, |a, h| a.wrapping_add(*h))
            })
            .collect();
        got.extend(common::meta_hashes(&block_data, &chunks));
        if got != want {
            let diff: Vec<usize> = (0..want.len()).filter(|&i| got[i] != want[i]).collect();
            bad.push(format!("{id} seed {seed} chunk ({cx},{cz}): {diff:?}"));
        }
        count += 1;
    }
    assert!(count >= 100, "мало строк: {count}");
    assert!(placed * 2 > count, "поставлено лишь {placed} из {count}");
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}
