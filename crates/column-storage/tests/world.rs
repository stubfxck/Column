//! Мир на диске: выгрузка чанков и перезапуск не меняют того, что строит генератор.
//!
//! `WORLD_KEEP=<каталог>` оставляет построенный мир и список хешей готовых чанков для проверки
//! ванилью (`ORACLE_ONLY=world`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;

use column_storage::{
    ChunkFormat, ClockData, LevelInfo, RuleValue, WeatherData, WorldDir, WorldStore,
};
use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::{BlockData, BlockView, ChunkData, Heightmap};
use column_worldgen::features::providers::Vertical;
use column_worldgen::nbt::Tag;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::service::{ChunkPos, ChunkStore, FullChunk, StoredChunk};
use column_worldgen::structure::world::StructureWorld;
use column_worldgen::surface::SurfaceWorld;

const SEED: i64 = 12345;
const VERT: Vertical = Vertical {
    min_y: -64,
    height: 384,
};

struct Fixture {
    data: DataDir,
    biomes: MultiNoiseBiomes,
    names: Vec<&'static str>,
    blocks: Arc<BlockData>,
    decorator: Decorator,
    world: WorldNoise,
    surface: SurfaceWorld,
    carvers: Carvers,
    structures: StructureWorld,
}

impl Fixture {
    fn new() -> Option<Self> {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return None;
        };
        let biomes = MultiNoiseBiomes::overworld();
        let blocks = Arc::new(BlockData::load(&data).unwrap());
        let mut names: Vec<&'static str> = Vec::new();
        for &(_, b) in biomes.list().values() {
            if !names.contains(&b) {
                names.push(b);
            }
        }
        let decorator = Decorator::new(&data, &blocks, VERT, &names).unwrap();
        let mut world = WorldNoise::new(&data, "minecraft:overworld", SEED).unwrap();
        let surface =
            SurfaceWorld::new(&data, "minecraft:overworld", &mut world, SEED, &biomes).unwrap();
        let carvers = Carvers::new(&data, &mut world, SEED, &biomes).unwrap();
        let structures = StructureWorld::new(&data, &world, &biomes, SEED, None).unwrap();
        Some(Self {
            data,
            biomes,
            names,
            blocks,
            decorator,
            world,
            surface,
            carvers,
            structures,
        })
    }

    fn pipeline(&self) -> Pipeline<'_> {
        Pipeline {
            world: &self.world,
            surface: &self.surface,
            carvers: &self.carvers,
            biomes: &self.biomes,
            blocks: &self.blocks,
            decorator: &self.decorator,
            vert: VERT,
            seed: SEED,
            sea_level: 63,
            dimension: &column_worldgen::dimension::Dimension::OVERWORLD,
            structures: Some((&self.structures, &self.data)),
            timing: Default::default(),
        }
    }

    fn store(&self, world: &WorldDir) -> WorldStore {
        // `plains` нужен формату всегда, даже если его нет среди биомов генератора.
        let names = self.names.iter().copied().chain(["plains"]);
        let format = ChunkFormat::new(
            self.blocks.clone(),
            &self.data,
            &Dimension::OVERWORLD,
            names,
        )
        .unwrap();
        WorldStore::new(world.region_dir(&Dimension::OVERWORLD), format).unwrap()
    }
}

fn scratch(name: &str) -> PathBuf {
    let path =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

fn area(x0: i32, z0: i32, side: i32) -> Vec<ChunkPos> {
    (z0..z0 + side)
        .flat_map(|z| (x0..x0 + side).map(move |x| (x, z)))
        .collect()
}

fn by_pos(chunks: Vec<FullChunk>) -> BTreeMap<ChunkPos, FullChunk> {
    chunks.into_iter().map(|c| (c.pos, c)).collect()
}

/// FNV-1a.
fn hash(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Данные блоков-сущностей без того, что формат кладет отдельно.
fn entity_data(chunk: &ChunkData) -> BTreeMap<(i32, i32, i32), Vec<(String, Tag)>> {
    let separate = [
        "id",
        "x",
        "y",
        "z",
        "keepPacked",
        "LootTable",
        "LootTableSeed",
    ];
    chunk
        .block_entity_nbt
        .iter()
        .filter_map(|(&pos, tag)| {
            let Tag::Compound(fields) = &**tag else {
                return None;
            };
            let rest: Vec<_> = fields
                .iter()
                .filter(|(name, _)| !separate.contains(&name.as_str()))
                .cloned()
                .collect();
            (!rest.is_empty()).then_some((pos, rest))
        })
        .collect()
}

/// Все, что нужно, чтобы генератор и игра продолжили с чанком так же.
fn assert_state(blocks: &BlockData, want: &StoredChunk, got: &StoredChunk) {
    let (a, b) = (&want.chunk, &got.chunk);
    let pos = (a.x, a.z);
    assert_eq!(pos, (b.x, b.z));
    assert_eq!(want.decorated, got.decorated, "стадия {pos:?}");
    assert!(a.blocks == b.blocks, "блоки {pos:?}");
    assert!(a.biomes == b.biomes, "биомы {pos:?}");
    assert!(a.post_process == b.post_process, "постобработка {pos:?}");
    assert!(a.block_ticks == b.block_ticks, "тики {pos:?}");
    assert!(a.fluid_ticks == b.fluid_ticks, "тики жидкостей {pos:?}");
    assert!(a.loot == b.loot, "добыча {pos:?}");
    assert!(a.spawned == b.spawned, "сущности построек {pos:?}");
    assert_eq!(entity_data(a), entity_data(b), "блоки-сущности {pos:?}");
    for map in [
        Heightmap::WorldSurface,
        Heightmap::OceanFloor,
        Heightmap::MotionBlocking,
        Heightmap::MotionBlockingNoLeaves,
    ] {
        assert!(
            a.packed_heights(map, blocks, VERT.min_y) == b.packed_heights(map, blocks, VERT.min_y),
            "карта {map:?} {pos:?}"
        );
    }
    match (&want.light, &got.light) {
        (Some(a), Some(b)) => assert!(a.sky == b.sky && a.block == b.block, "свет {pos:?}"),
        // Недостроенный чанк: генератору нужны его карты высот как есть.
        (None, None) => assert!(a.saved_heights() == b.saved_heights(), "высоты {pos:?}"),
        _ => panic!("свет {pos:?} пропал или появился"),
    }
}

#[test]
fn scheduled_ticks_survive_unload() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    let path = scratch("ticks");
    let world = WorldDir::open(&path).unwrap();
    let block = f.blocks.reg.block_index("minecraft:stone").unwrap();
    let mine = ((20, 100, 20), block);

    let first = f.store(&world);
    pipeline.serve_stored(4, Some(&first), |service| {
        service.set_time(100);
        service.request(&area(0, 0, 3));
        service.wait_idle();
        let edited = service.edit((1, 1), |view| {
            view.schedule_block_tick(20, 100, 20, block, 5);
            assert!(view.has_block_tick(20, 100, 20, block));
        });
        assert!(edited.is_some());
        service.set_time(102);
        assert!(!service.due_ticks(1000, |_| true).contains(&mine));
        service.release(&area(0, 0, 3));
        service.unload(0, usize::MAX);
    });
    assert_eq!(first.close(), 0);

    // оставалось три тика; отсчет начинается, когда чанк снова начал тикать
    let second = f.store(&world);
    pipeline.serve_stored(4, Some(&second), |service| {
        service.set_time(200);
        service.request(&area(0, 0, 3));
        service.wait_idle();
        assert!(!service.due_ticks(1000, |_| true).contains(&mine));
        service.set_time(201);
        assert!(!service.due_ticks(1000, |_| true).contains(&mine));
        service.set_time(202);
        assert!(service.due_ticks(1000, |_| true).contains(&mine));
        service.close();
    });
    assert_eq!(second.close(), 0);
    std::fs::remove_dir_all(&path).unwrap();
}

#[test]
fn unloading_and_restart_keep_the_world() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    let keep = std::env::var_os("WORLD_KEEP").map(PathBuf::from);
    let path = keep.clone().unwrap_or_else(|| scratch("restart"));
    let world = WorldDir::open(&path).unwrap();

    let first = f.store(&world);
    let (run1, order1) = pipeline.serve_stored(8, Some(&first), |service| {
        service.request(&area(0, 0, 3));
        let mut got = by_pos(service.wait_idle());
        service.release(&area(0, 0, 3));
        // Чистые стадии нужны на 3 чанка вокруг области: всего квадрат 9x9.
        assert_eq!(
            service.unload(0, usize::MAX),
            81,
            "после отпускания все выгружается"
        );
        // Соседняя область: часть нужного читается обратно, один чанк уже готов.
        service.request(&area(2, 2, 3));
        got.extend(by_pos(service.wait_idle()));
        service.close();
        (got, service.commit_order())
    });
    assert_eq!(first.close(), 0);
    assert_eq!(run1.len(), 17);

    let second = f.store(&world);
    let wanted: BTreeSet<ChunkPos> = [area(0, 0, 3), area(2, 2, 3), area(4, 0, 3)]
        .concat()
        .into_iter()
        .collect();
    let (run2, order2) = pipeline.serve_stored(8, Some(&second), |service| {
        service.request(&Vec::from_iter(wanted.clone()));
        let got = by_pos(service.wait_idle());
        service.close();
        (got, service.commit_order())
    });
    assert_eq!(second.close(), 0);
    let info = LevelInfo {
        seed: SEED,
        spawn: Some((8, 70, 8)),
        spawn_angle: (0.0, 0.0),
        game_time: 100,
        clocks: [ClockData::at(200), ClockData::at(7)],
        weather: Default::default(),
        difficulty: 2,
    };
    world.save_level(&info).unwrap();
    // порталы в файлах POI, их тоже читает проверка кодом ванили
    let portals = BTreeSet::from([(1, 64, 1), (1, 65, 1), (-17, -3, 40)]);
    let chunks = portals.iter().map(|p| (p.0 >> 4, p.2 >> 4)).collect();
    let poi = world.poi_dir(&Dimension::OVERWORLD);
    column_storage::save_points(&poi, &chunks, column_storage::NETHER_PORTAL, &portals).unwrap();
    let listed: String = portals
        .iter()
        .map(|(x, y, z)| format!("{x} {y} {z}\n"))
        .collect();
    std::fs::write(path.join("column-portals.txt"), listed).unwrap();
    assert_eq!(run2.len(), wanted.len());
    assert!(
        order2.iter().all(|p| !order1.contains(p)),
        "FEATURES выполнены повторно"
    );

    let order: Vec<ChunkPos> = order1.iter().chain(&order2).copied().collect();
    let expected = pipeline.generate_sequential(&order);
    let mut hashes = String::new();
    for (pos, got) in run1.iter().chain(&run2) {
        let want = &expected[pos];
        assert!(got.chunk.blocks == want.blocks, "блоки {pos:?}");
        assert!(got.chunk.biomes == want.biomes, "биомы {pos:?}");
        assert!(got.chunk.loot == want.loot, "добыча {pos:?}");
        assert!(
            got.chunk.spawned == want.spawned,
            "сущности построек {pos:?}"
        );
        assert!(got.chunk.block_ticks == want.block_ticks, "тики {pos:?}");
        assert!(
            got.chunk.fluid_ticks == want.fluid_ticks,
            "тики жидкостей {pos:?}"
        );
        let light = want.light.as_deref().expect("свет эталона");
        assert!(
            got.light.sky == light.sky && got.light.block == light.block,
            "свет {pos:?}"
        );
        let blocks = hash(got.chunk.blocks.iter().flat_map(|s| s.to_le_bytes()));
        let biomes = hash(
            got.chunk
                .biomes
                .iter()
                .flat_map(|b| b.bytes().chain(*b"\n")),
        );
        writeln!(hashes, "{} {} {blocks:016x} {biomes:016x}", pos.0, pos.1).unwrap();
    }
    match keep {
        Some(path) => std::fs::write(path.join("column-check.txt"), hashes).unwrap(),
        None => std::fs::remove_dir_all(&path).unwrap(),
    }

    // Каждый чанк эталона, включая недостроенные, переживает запись и чтение целиком.
    let path = scratch("state");
    let world = WorldDir::open(&path).unwrap();
    let chunks: Vec<StoredChunk> = expected
        .into_iter()
        .map(|(pos, mut chunk)| StoredChunk {
            light: chunk.light.take().map(|l| *l),
            decorated: order.contains(&pos),
            chunk,
        })
        .collect();
    let writer = f.store(&world);
    for chunk in &chunks {
        writer.save(chunk.clone());
    }
    assert_eq!(writer.close(), 0);
    let reader = f.store(&world);
    let partial = chunks.iter().filter(|c| c.light.is_none()).count();
    assert!(
        partial > 20,
        "в эталоне мало недостроенных чанков: {partial}"
    );
    for chunk in &chunks {
        let back = reader.load((chunk.chunk.x, chunk.chunk.z));
        assert_state(&f.blocks, chunk, &back.expect("чанк записан"));
    }
    drop(reader);
    std::fs::remove_dir_all(&path).unwrap();
}

/// Нечитаемый чанк строится заново, но то, что лежит на диске, не трогается.
#[test]
fn a_chunk_that_cannot_be_read_is_not_overwritten() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let path = scratch("broken");
    let world = WorldDir::open(&path).unwrap();
    let stored = || StoredChunk {
        chunk: f.pipeline().pre_features(0, 0),
        decorated: false,
        light: None,
    };
    let first = f.store(&world);
    first.save(stored());
    // Пока чанк в очереди, читается он из нее, после записи из файла.
    assert!(first.load((0, 0)).is_some());
    assert_eq!(first.close(), 0);
    let back = f.store(&world).load((0, 0)).expect("чанк записан");
    assert!(back.chunk.blocks == stored().chunk.blocks);
    assert!(!back.decorated && back.light.is_none());

    let region = world.region_dir(&Dimension::OVERWORLD).join("r.0.0.mca");
    let mut bytes = std::fs::read(&region).unwrap();
    bytes[2 * 4096 + 5..2 * 4096 + 40].fill(0xAB);
    std::fs::write(&region, &bytes).unwrap();
    let second = f.store(&world);
    assert!(second.load((0, 0)).is_none());
    second.save(stored());
    assert_eq!(second.pending(), 0);
    assert_eq!(second.close(), 0);
    assert_eq!(std::fs::read(&region).unwrap(), bytes);
    std::fs::remove_dir_all(&path).unwrap();
}

#[test]
fn level_info_survives_and_world_is_locked() {
    let path = scratch("level");
    let world = WorldDir::open(&path).unwrap();
    assert_eq!(world.level().unwrap(), None);
    let mut info = LevelInfo {
        seed: -42,
        spawn: Some((8, 70, 8)),
        spawn_angle: (90.0, -15.0),
        game_time: 1234,
        clocks: [
            ClockData::at(6000),
            ClockData {
                total_ticks: 12,
                partial_tick: 0.25,
                rate: 2.5,
                paused: true,
            },
        ],
        weather: WeatherData {
            clear_weather_time: 0,
            rain_time: 12000,
            thunder_time: 3600,
            raining: true,
            thundering: false,
        },
        difficulty: 1,
    };
    world.save_level(&info).unwrap();
    assert!(WorldDir::open(&path).is_err(), "мир открыт дважды");
    drop(world);
    let world = WorldDir::open(&path).unwrap();
    assert_eq!(world.level().unwrap(), Some(info));
    info.game_time = 9999;
    world.save_level(&info).unwrap();
    assert_eq!(world.level().unwrap(), Some(info));

    assert_eq!(world.game_rules().unwrap(), Vec::new());
    let keep = ("minecraft:keep_inventory", RuleValue::Flag(true));
    let speed = ("minecraft:random_tick_speed", RuleValue::Number(7));
    world.save_game_rules([keep]).unwrap();
    // то, чего нет в новом списке, остается в файле
    world.save_game_rules([speed]).unwrap();
    let owned = |(name, value): (&str, RuleValue)| (name.to_string(), value);
    assert_eq!(world.game_rules().unwrap(), vec![owned(keep), owned(speed)]);
    std::fs::remove_dir_all(&path).unwrap();
}
