//! Служба генерации: те же блоки и свет, что и последовательная генерация в порядке запуска
//! FEATURES; от числа потоков результат не зависит; отпущенное отменяется; ближнее идет первым.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Instant;

use column_worldgen::biome_source::MultiNoiseBiomes;
use column_worldgen::carver::Carvers;
use column_worldgen::data::DataDir;
use column_worldgen::features::Decorator;
use column_worldgen::features::level::{BlockData, BlockView, Moving};
use column_worldgen::features::providers::Vertical;
use column_worldgen::noise_chunk::WorldNoise;
use column_worldgen::pipeline::Pipeline;
use column_worldgen::service::{ChunkPos, ChunkStore, FullChunk, StoredChunk, serve_together};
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
    blocks: BlockData,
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
        let blocks = BlockData::load(&data).unwrap();
        let mut names: Vec<&str> = Vec::new();
        for (_, b) in biomes.list().values() {
            if !names.contains(b) {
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
}

fn area(x0: i32, z0: i32, side: i32) -> Vec<ChunkPos> {
    (z0..z0 + side)
        .flat_map(|z| (x0..x0 + side).map(move |x| (x, z)))
        .collect()
}

fn by_pos(chunks: Vec<FullChunk>) -> BTreeMap<ChunkPos, FullChunk> {
    chunks.into_iter().map(|c| (c.pos, c)).collect()
}

fn assert_same(a: &FullChunk, b: &FullChunk, what: &str) {
    assert!(
        a.chunk.blocks == b.chunk.blocks,
        "блоки {:?}: {what}",
        a.pos
    );
    assert!(
        a.light.sky == b.light.sky && a.light.block == b.light.block,
        "свет {:?}: {what}",
        a.pos
    );
    assert!(a.chunk.loot == b.chunk.loot, "добыча {:?}: {what}", a.pos);
    assert!(
        a.chunk.block_ticks == b.chunk.block_ticks,
        "тики {:?}: {what}",
        a.pos
    );
    assert!(
        a.chunk.fluid_ticks == b.chunk.fluid_ticks,
        "тики жидкостей {:?}: {what}",
        a.pos
    );
}

#[test]
fn service_equals_sequential_and_ignores_thread_count() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    // Две пересекающиеся области и чанк в стороне, запросы тремя вызовами.
    let batches = [area(0, 0, 3), area(2, 1, 3), vec![(9, -4)]];
    let wanted: std::collections::BTreeSet<ChunkPos> = batches.iter().flatten().copied().collect();
    let run = |threads: usize| {
        pipeline.serve(threads, |service| {
            service.set_focus(&[((1, 1), (1, 1))]);
            for batch in &batches {
                service.request(batch);
            }
            let chunks = service.wait_idle();
            (by_pos(chunks), service.commit_order())
        })
    };
    let (many, order) = run(8);
    assert_eq!(
        many.keys().copied().collect::<Vec<_>>(),
        Vec::from_iter(wanted.clone())
    );
    let sequential = pipeline.generate_sequential(&order);
    for (pos, got) in &many {
        let want = &sequential[pos];
        assert!(got.chunk.blocks == want.blocks, "блоки {pos:?}");
        // Последовательная генерация освещает только центры FEATURES; запрошенные среди них.
        let light = want.light.as_deref().expect("свет эталона");
        assert!(
            got.light.sky == light.sky && got.light.block == light.block,
            "свет {pos:?}"
        );
    }
    let (one, _) = run(1);
    assert_eq!(one.len(), many.len());
    for (pos, a) in &one {
        assert_same(a, &many[pos], "1 и 8 потоков");
    }
}

#[test]
fn release_cancels_and_rerequest_stays_consistent() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    pipeline.serve(4, |service| {
        // Большую область отпускаем сразу: дальше начатого она строиться не должна.
        let far = area(100, 100, 12);
        service.request(&far);
        service.release(&far);
        service.request(&[(0, 0)]);
        let got = service.wait_idle();
        assert_eq!(got.iter().map(|c| c.pos).collect::<Vec<_>>(), [(0, 0)]);
        let done = service.commit_order();
        assert!(
            done.len() < 60,
            "после отмены выполнено {} FEATURES",
            done.len()
        );

        // Отпустить на ходу часть запроса и запросить снова вперемешку с соседним.
        let first = area(2, 0, 3);
        service.request(&first);
        let mut got = service.wait();
        service.release(&first[3..]);
        service.request(&area(3, 1, 3));
        service.request(&first[3..]);
        got.extend(service.wait_idle());
        let got = by_pos(got);
        for p in first.iter().chain(&area(3, 1, 3)) {
            assert!(got.contains_key(p), "нет чанка {p:?}");
        }

        // Уже готовый чанк по повторному запросу выдается сразу.
        service.request(&[(0, 0)]);
        let again = service.poll();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].pos, (0, 0));

        let order = service.commit_order();
        let sequential = pipeline.generate_sequential(&order);
        for (pos, c) in &got {
            assert!(c.chunk.blocks == sequential[pos].blocks, "блоки {pos:?}");
        }
    });
}

#[test]
fn chunks_near_players_come_first() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    pipeline.serve(1, |service| {
        service.set_focus(&[((50, 50), (50, 50))]);
        service.request(&[(0, 0), (50, 50)]);
        let first = service.wait();
        assert_eq!(first[0].pos, (50, 50));
        let rest = service.wait_idle();
        assert!(rest.iter().any(|c| c.pos == (0, 0)));
    });
}

#[test]
fn services_sharing_threads_do_not_mix() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    let wanted = [area(0, 0, 3), area(40, -30, 2)];
    for threads in [1, 8] {
        let lanes = [(&pipeline, None), (&pipeline, None)];
        serve_together(threads, lanes, |services| {
            for (service, chunks) in services.iter().zip(&wanted) {
                service.request(chunks);
            }
            for (service, chunks) in services.iter().zip(&wanted) {
                let got = by_pos(service.wait_idle());
                assert_eq!(got.len(), chunks.len());
                let sequential = pipeline.generate_sequential(&service.commit_order());
                for (pos, c) in &got {
                    assert!(c.chunk.blocks == sequential[pos].blocks, "блоки {pos:?}");
                }
            }
        });
    }
}

#[test]
fn edits_reach_into_neighbour_chunks_and_light_them() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    let glowstone = f.blocks.reg.default_state("minecraft:glowstone").unwrap();
    let air = f.blocks.air;
    pipeline.serve(8, |service| {
        service.request(&area(-2, -2, 6));
        service.wait_idle();
        // высоко над землей свет расходится без помех; клетка в соседнем чанке, свет доходит
        // еще на чанк дальше
        let (x, y, z) = (28, 200, 8);
        for (state, near, far) in [(glowstone, 15, 5), (air, 0, 0)] {
            let (written, edited) = service
                .edit((0, 0), |view| view.set(x, y, z, state))
                .unwrap();
            assert!(written);
            let chunks = by_pos(edited.chunks);
            let height = y - VERT.min_y;
            let own = chunks[&(1, 0)].light.at(height, x, z).unwrap();
            let next = chunks[&(2, 0)].light.at(height, x + 10, z).unwrap();
            assert_eq!((own.1, next.1), (near, far));
        }
    });
}

/// Хранилище в памяти.
#[derive(Default)]
struct Memory(Mutex<HashMap<ChunkPos, StoredChunk>>);

impl ChunkStore for Memory {
    fn load(&self, pos: ChunkPos) -> Option<StoredChunk> {
        self.0.lock().unwrap().get(&pos).cloned()
    }

    fn save(&self, chunk: StoredChunk) {
        self.0
            .lock()
            .unwrap()
            .insert((chunk.chunk.x, chunk.chunk.z), chunk);
    }
}

/// Сущности постройки приезжают вместе с чанком и забираются из службы один раз.
#[test]
fn structure_entities_are_handed_out_once() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    pipeline.serve(4, |service| {
        // пост разбойников с железным големом в клетке (сид 12345, по эталону размещения)
        let pos = (18, -61);
        service.request(&[pos]);
        let got = by_pos(service.wait_idle());
        let waiting = got[&pos].chunk.spawned.clone();
        assert!(!waiting.is_empty(), "в чанке нет сущностей");
        assert!(service.take_spawned(pos) == waiting);
        assert!(service.take_spawned(pos).is_empty());
        // повторный запрос отдает уже пустой чанк
        service.request(&[pos]);
        let again = service.poll();
        assert!(again[0].chunk.spawned.is_empty());
    });
}

#[test]
fn moving_blocks_survive_unloading() {
    let Some(f) = Fixture::new() else {
        return;
    };
    let pipeline = f.pipeline();
    let state = |name: &str| f.blocks.reg.default_state(name).unwrap();
    let ghost = state("minecraft:moving_piston");
    let moving = Moving {
        state: state("minecraft:stone"),
        facing: 5,
        progress: 0.5,
        previous: 0.5,
        extending: true,
        source: false,
        ticked: 0,
        number: 0,
    };
    let store = Memory::default();
    let chunks = area(-2, -2, 5);
    let sources = [(&pipeline, Some(&store as &dyn ChunkStore))];
    serve_together(8, sources, |[service]| {
        service.request(&chunks);
        service.wait_idle();
        service.edit((0, 0), |view| {
            view.set(8, 200, 8, ghost);
            view.set_moving(8, 200, 8, Some(moving));
        });
        service.release(&chunks);
        // первый проход только начинает отсчет простоя
        while service.unload(0, usize::MAX) > 0 {}
        service.unload(0, usize::MAX);
        assert!(service.moving_blocks().is_empty());
        service.request(&chunks);
        service.wait_idle();
        let woken = service.moving_blocks();
        assert_eq!(woken.iter().map(|w| w.0).collect::<Vec<_>>(), [(8, 200, 8)]);
        let (found, _) = service.edit((0, 0), |view| view.moving(8, 200, 8)).unwrap();
        let number = woken[0].1;
        assert_eq!(found, Some(Moving { number, ..moving }));
    });
}

/// Пропускная способность и задержка службы на квадрате `SIDE^2` чанков вокруг игрока
/// (`cargo test --release --test service throughput -- --ignored --nocapture`).
#[test]
#[ignore]
fn throughput() {
    let side: i32 = std::env::var("SIDE").map_or(24, |v| v.parse().unwrap());
    let centre = (side / 2, side / 2);
    for threads in [1, 2, 4, 8, 12] {
        // свое состояние на каждый прогон: кеши стартов и биомов не должны переходить дальше
        let Some(f) = Fixture::new() else {
            return;
        };
        let pipeline = f.pipeline();
        let busy = || {
            let t = &pipeline.timing;
            [&t.pre_features, &t.decorate, &t.light].map(|v| v.load(Ordering::Relaxed))
        };
        let before = busy();
        let started = Instant::now();
        let (mut first, mut near, mut total) = (None, None, 0);
        pipeline.serve(threads, |service| {
            service.set_focus(&[(centre, centre)]);
            service.request(&area(0, 0, side));
            let mut close = 0;
            loop {
                let chunks = service.wait();
                if chunks.is_empty() {
                    break;
                }
                let now = started.elapsed().as_secs_f64();
                first.get_or_insert(now);
                total += chunks.len();
                close += chunks
                    .iter()
                    .filter(|c| c.pos.0.abs_diff(centre.0) <= 2 && c.pos.1.abs_diff(centre.1) <= 2)
                    .count();
                if close == 25 {
                    near.get_or_insert(now);
                }
            }
        });
        let all = started.elapsed().as_secs_f64();
        assert_eq!(total, (side * side) as usize);
        eprintln!(
            "потоков {threads:2}: {total} чанков за {all:5.2} с ({:6.1}/с), первый через {:.2} с, 5x5 у игрока через {:.2} с",
            total as f64 / all,
            first.unwrap(),
            near.unwrap(),
        );
        let after = busy();
        let [pre, decor, light] = [0, 1, 2].map(|i| (after[i] - before[i]) as f64 / 1e9);
        eprintln!(
            "    по потокам, с: чистые стадии {pre:.1}, FEATURES {decor:.1}, свет {light:.1}; потоки заняты {:.0}%",
            (pre + decor + light) / (all * threads as f64) * 100.0
        );
    }
}
