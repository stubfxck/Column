//! Обновление света после изменения блоков дает то же, что расчет заново.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use column_worldgen::blocks::StateId;
use column_worldgen::data::DataDir;
use column_worldgen::features::level::BlockData;
use column_worldgen::light::{Change, ChunkLight, Window, light_chunk, update};
use column_worldgen::paged::Paged;

const HEIGHT: i32 = 384;
const SIDE: usize = 5;

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// 5x5 чанков: рельеф с пещерами, навесы и всякая всячина, по-разному пропускающая свет.
fn build(data: &BlockData, rng: &mut Random, palette: &[StateId]) -> Vec<Vec<StateId>> {
    let stone = data.state("minecraft:stone").unwrap();
    (0..SIDE * SIDE)
        .map(|_| {
            let mut blocks = vec![data.air; 16 * 16 * HEIGHT as usize];
            for z in 0..16 {
                for x in 0..16 {
                    let ground = 100 + rng.below(6);
                    for y in 0..ground {
                        blocks[(y << 8) | (z << 4) | x] =
                            if rng.below(12) == 0 { data.air } else { stone };
                    }
                    if rng.below(3) == 0 {
                        blocks[((ground + 4) << 8) | (z << 4) | x] = stone;
                    }
                    for _ in 0..6 {
                        let y = 90 + rng.below(30);
                        blocks[(y << 8) | (z << 4) | x] = palette[rng.below(palette.len())];
                    }
                }
            }
            blocks
        })
        .collect()
}

/// Свет чанка `(cx, cz)` мира 5x5, посчитанный заново.
fn full(data: &BlockData, world: &[Vec<StateId>], cx: usize, cz: usize) -> ChunkLight {
    let paged: Vec<Paged<StateId>> = (0..9)
        .map(|i| Paged::from_slice(&world[(cz + i / 3 - 1) * SIDE + cx + i % 3 - 1]))
        .collect();
    let blocks: Vec<&Paged<StateId>> = paged.iter().collect();
    light_chunk(data, &blocks, -64, HEIGHT)
}

#[test]
fn updated_light_equals_recomputed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/vanilla-data");
    if !dir.join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let data = BlockData::load(&DataDir::new(&dir)).unwrap();
    let palette: Vec<StateId> = [
        "minecraft:air",
        "minecraft:air",
        "minecraft:air",
        "minecraft:stone",
        "minecraft:glass",
        "minecraft:water[level=0]",
        "minecraft:oak_leaves",
        "minecraft:stone_slab[type=bottom]",
        "minecraft:stone_slab[type=top]",
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight]",
        "minecraft:oak_stairs[facing=north,half=top,shape=straight]",
        "minecraft:snow[layers=5]",
        "minecraft:torch",
        "minecraft:glowstone",
        "minecraft:lantern[hanging=false]",
        "minecraft:tinted_glass",
        "minecraft:ice",
    ]
    .iter()
    .map(|s| data.state(s).unwrap())
    .collect();

    let mut rng = Random(0x1234_5678_9ABC_DEF1);
    let mut worst = Duration::ZERO;
    for _ in 0..3 {
        let mut world = build(&data, &mut rng, &palette);
        let mut light: Vec<Arc<ChunkLight>> = (0..9)
            .map(|i| Arc::new(full(&data, &world, 1 + i % 3, 1 + i / 3)))
            .collect();
        for round in 0..60 {
            // Изменения в центральном чанке и вплотную к нему; иногда целый столб или навес.
            let count = if round % 10 == 9 {
                40
            } else {
                1 + rng.below(4)
            };
            let (bx, by, bz) = (15 + rng.below(18), 90 + rng.below(30), 15 + rng.below(18));
            let mut changes: Vec<Change> = Vec::new();
            for i in 0..count {
                let (x, y, z) = match i {
                    0 => (bx, by, bz),
                    _ if count > 4 => (15 + rng.below(18), by, 15 + rng.below(18)),
                    _ => (
                        15 + rng.below(18),
                        90 + rng.below(if round % 3 == 0 { 250 } else { 30 }),
                        15 + rng.below(18),
                    ),
                };
                if changes.iter().any(|c| (c.x, c.y, c.z) == (x, y, z)) {
                    continue;
                }
                // Координаты окна: окно начинается с чанка (1, 1) мира 5x5.
                let (wx, wz) = (x + 16, z + 16);
                let chunk = &mut world[(wz / 16) * SIDE + wx / 16];
                let at = (y << 8) | ((wz % 16) << 4) | (wx % 16);
                let new = palette[rng.below(palette.len())];
                changes.push(Change {
                    x,
                    y,
                    z,
                    old: chunk[at],
                });
                chunk[at] = new;
            }
            let paged: [Paged<StateId>; 9] =
                std::array::from_fn(|i| Paged::from_slice(&world[(1 + i / 3) * SIDE + 1 + i % 3]));
            let blocks: [&Paged<StateId>; 9] = std::array::from_fn(|i| &paged[i]);
            let mut window = Window {
                sky: true,
                blocks,
                light: std::array::from_fn(|i| light[i].clone()),
            };
            let started = Instant::now();
            let changed = update(&data, &mut window, &changes);
            worst = worst.max(started.elapsed());
            for i in 0..9 {
                let fresh = full(&data, &world, 1 + i % 3, 1 + i / 3);
                let now = &window.light[i];
                for (name, got, want, old, mask) in [
                    ("неба", &now.sky, &fresh.sky, &light[i].sky, changed[i].sky),
                    (
                        "блоков",
                        &now.block,
                        &fresh.block,
                        &light[i].block,
                        changed[i].block,
                    ),
                ] {
                    if let Some(at) = got.iter().zip(want.iter()).position(|(a, b)| a != b) {
                        panic!(
                            "раунд {round}, чанк {i}: свет {name} в клетке {at} это {}, а заново {} ({changes:?})",
                            got[at], want[at]
                        );
                    }
                    for s in 0..got.len() / 4096 {
                        assert_eq!(
                            mask >> s & 1 == 1,
                            got.page(s) != old.page(s),
                            "раунд {round}, чанк {i}: маска секции {s} света {name}"
                        );
                    }
                }
            }
            light = window.light.to_vec();
        }
    }
    eprintln!("самое долгое обновление: {worst:?}");
}
