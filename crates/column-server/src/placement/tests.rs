//! Щелчки, ломание и тики блоков против настоящих `BlockItem.place`,
//! `ServerPlayerGameMode.destroyBlock`, `BlockState.tick` и `BlockState.randomTick`
//! `BucketItem.use` (`ORACLE_ONLY=clicks`): та же случайная окрестность и то же действие дают те же
//! изменения блоков и те же поставленные тики. Рост деревьев сверяется с `SaplingBlock.advanceTree`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use column_worldgen::blocks::StateId;
use column_worldgen::data::DataDir;
use column_worldgen::features::FRandom;
use column_worldgen::features::growth::{self, Trees};
use column_worldgen::features::level::{BlockData, BlockView, ChunkData, FeatureLevel, Live};
use column_worldgen::features::providers::Vertical;
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::fluid::{self, Fluid};
use column_worldgen::random::{LegacyRandom, Random, XoroshiroRandom};

use super::{
    Bucket, Click, Eyes, Falling, Pos, Poured, Ticked, at, block_items, bone_meal, dig, fluid_tick,
    grow_tree, ignite, post_process, precipitation, random_tick, shape_rules, tick, use_bucket,
    use_on,
};

const Y: i32 = 64;
/// Сколько падающих блоков дописывает оракул в конец палитры.
const FALLING_KINDS: usize = 9;
const RADIUS: i32 = 2;
/// Место первого блока с тиком в палитре тиков (`ClickOracle.FIRST_TICKING`).
const FIRST_TICKING: usize = 13;
/// Пометка тика жидкости в общем списке: номер это тип из `fluid`, в эталоне имя с `~`.
const FLUID_TICK: u32 = 1 << 31;

/// Мир из отдельных блоков, остальное воздух.
struct Patch<'a> {
    data: &'a BlockData,
    blocks: HashMap<Pos, StateId>,
    /// Поставленные тики блоков и жидкостей по порядку: позиция, блок, задержка.
    ticks: Vec<(Pos, u32, i32)>,
    day_time: i64,
    /// Номер случая, по которому раздается свет; без него мир освещен полностью.
    light: Option<u64>,
    /// Для огня: рядом ли игрок и какой биом вокруг.
    spreads: bool,
    biome: String,
    /// Идет ли дождь.
    rain: bool,
}

impl BlockView for Patch<'_> {
    fn data(&self) -> &BlockData {
        self.data
    }

    fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        self.blocks
            .get(&(x, y, z))
            .copied()
            .unwrap_or(self.data.air)
    }

    fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        if !(-64..320).contains(&y) {
            return false;
        }
        self.blocks.insert((x, y, z), state);
        true
    }

    /// Подменный мир оракула освещен полностью, а в случайных тиках по номеру случая.
    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        self.light
            .map_or((15, 15), |case| case_light(case, x, y, z))
    }

    fn biome(&self, _x: i32, _y: i32, _z: i32) -> &str {
        &self.biome
    }

    fn weather(&self) -> (f32, f32) {
        (if self.rain { 1.0 } else { 0.0 }, 0.0)
    }

    fn fire_spreads(&self, _pos: Pos) -> bool {
        self.spreads
    }

    fn has_block_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        self.ticks
            .iter()
            .any(|&(p, b, _)| p == (x, y, z) && b == block)
    }

    fn schedule_block_tick(&mut self, x: i32, y: i32, z: i32, block: u32, delay: i32) {
        if !self.has_block_tick(x, y, z, block) {
            self.ticks.push(((x, y, z), block, delay));
        }
    }

    fn schedule_fluid_tick(&mut self, x: i32, y: i32, z: i32, fluid: u32, delay: i32) {
        self.schedule_block_tick(x, y, z, FLUID_TICK | fluid, delay);
    }

    fn day_time(&self) -> i64 {
        self.day_time
    }
}

/// Небесный и блочный свет клетки в случайных тиках (`ClickOracle.light`).
fn case_light(case: u64, x: i32, y: i32, z: i32) -> (u8, u8) {
    let key = (case as i64)
        .wrapping_mul(0x0100_0000_01B3)
        .wrapping_add(i64::from(x) * 0x1_0001)
        .wrapping_add(i64::from(y) * 0x101)
        .wrapping_add(i64::from(z));
    let v = SplitMix(key as u64).next();
    let sky = if v & 1 == 0 { 15 } else { (v >> 8 & 15) as u8 };
    let block = if v & 2 == 0 { 0 } else { (v >> 16 & 15) as u8 };
    (sky, block)
}

/// Тот же генератор, что у оракула (`ClickOracle.SplitMix`).
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

fn neighbourhood(
    data: &BlockData,
    random: &mut SplitMix,
    palette: &[u32],
) -> HashMap<Pos, StateId> {
    let water = data.reg.block_index("minecraft:water").unwrap();
    let stone = data.reg.default_state("minecraft:stone").unwrap();
    let mut blocks = HashMap::new();
    for y in -RADIUS..=RADIUS {
        for z in -RADIUS..=RADIUS {
            for x in -RADIUS..=RADIUS {
                let roll = random.below(100);
                let state = if y < 0 && roll < 45 {
                    stone
                } else if y >= 0 && roll < 60 {
                    continue;
                } else {
                    let block = palette[random.below(palette.len())];
                    let info = data.reg.block(block);
                    let state =
                        info.first_state + random.below(info.state_count as usize) as StateId;
                    if block == water {
                        info.default_state
                    } else {
                        state
                    }
                };
                blocks.insert((x, Y + y, z), state);
            }
        }
    }
    blocks
}

/// Клетки `x y z состояние`, заданные поверх окрестности.
fn overlay(blocks: &mut HashMap<Pos, StateId>, cells: &str) {
    let values: Vec<i32> = cells
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    for c in values.chunks(4) {
        blocks.insert((c[0], c[1], c[2]), c[3] as StateId);
    }
}

/// Строка эталона: начало случая, изменения блоков и поставленные тики.
fn split(line: &str) -> (Vec<&str>, &str, &str) {
    let mut parts = line.split(" |");
    let (Some(head), Some(changes), Some(ticks)) = (parts.next(), parts.next(), parts.next())
    else {
        panic!("строка эталона: {line}");
    };
    (head.split(' ').collect(), changes, ticks)
}

/// Чем мир после действия отличается от эталона; пусто, если ничем.
fn difference(
    data: &BlockData,
    start: &HashMap<Pos, StateId>,
    view: &Patch,
    changes: &str,
    ticks: &str,
) -> Option<String> {
    let number = |s: &str| s.parse::<i32>().unwrap();
    let mut got = BTreeMap::new();
    for (&p, &state) in &view.blocks {
        if state != start.get(&p).copied().unwrap_or(data.air) {
            got.insert(p, state);
        }
    }
    let values: Vec<i32> = changes.split_whitespace().map(number).collect();
    let expected: BTreeMap<Pos, StateId> = values
        .chunks(4)
        .map(|c| ((c[0], c[1], c[2]), c[3] as StateId))
        .collect();
    let values: Vec<&str> = ticks.split_whitespace().collect();
    let expected_ticks: Vec<(Pos, u32, i32)> = values
        .chunks(5)
        .map(|c| {
            let pos = (number(c[0]), number(c[1]), number(c[2]));
            let block = match c[3].strip_prefix('~') {
                Some(name) => FLUID_TICK | fluid::from_name(name).unwrap(),
                None => data.reg.block_index(c[3]).unwrap(),
            };
            (pos, block, number(c[4]))
        })
        .collect();
    // очереди раздельные, порядок между ними не важен: в эталоне сначала тики блоков
    let mut got_ticks = view.ticks.clone();
    got_ticks.sort_by_key(|t| t.1 & FLUID_TICK);
    if got == expected && got_ticks == expected_ticks {
        return None;
    }
    let list = |map: &BTreeMap<Pos, StateId>| {
        map.iter()
            .map(|(p, &s)| format!("{p:?} {}", data.reg.format_state(s)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let named = |ticks: &[(Pos, u32, i32)]| {
        ticks
            .iter()
            .map(|&(p, b, d)| format!("{p:?} {} {d}", tick_name(data, b)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    Some(format!(
        "  ваниль: {}\n  сервер: {}\n  тики ванили: {}\n  тики сервера: {}",
        list(&expected),
        list(&got),
        named(&expected_ticks),
        named(&got_ticks),
    ))
}

fn tick_name(data: &BlockData, block: u32) -> String {
    if block & FLUID_TICK != 0 {
        format!("~{}", fluid::name(block & !FLUID_TICK))
    } else {
        data.reg.block(block).name.clone()
    }
}

fn report(checked: usize, failures: &[String]) {
    assert!(checked > 0);
    let shown = failures
        .iter()
        .take(40)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        failures.is_empty(),
        "расхождений {} из {checked}:\n{shown}",
        failures.len()
    );
}

/// Эталон из переменной `env` (например большой прогон оракула) или из `tests/golden`, его палитра и
/// строки случаев.
fn golden(data: &BlockData, env: &str, name: &str) -> (Vec<u32>, String) {
    let path = std::env::var(env)
        .unwrap_or_else(|_| format!("{}/tests/golden/{name}", env!("CARGO_MANIFEST_DIR")));
    let text = std::fs::read_to_string(path).unwrap();
    let (header, cases) = text.split_once('\n').unwrap();
    let palette = header
        .split(' ')
        .skip(1)
        .map(|name| data.reg.block_index(name).unwrap())
        .collect();
    (palette, cases.to_string())
}

fn vanilla_data() -> Option<(DataDir, BlockData)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let dir = DataDir::new(root);
    if !dir.root().join("derived/block_items.txt").is_file() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return None;
    }
    let data = BlockData::load(&dir).unwrap();
    Some((dir, data))
}

#[test]
fn clicks_match_vanilla() {
    let Some((dir, data)) = vanilla_data() else {
        return;
    };
    let names = RefCell::new(Vec::new());
    let items = block_items(&dir, &data, |name| {
        names.borrow_mut().push(name.to_string());
        Ok(names.borrow().len() as i32 - 1)
    })
    .unwrap();
    let by_name: HashMap<String, usize> = names
        .into_inner()
        .into_iter()
        .enumerate()
        .map(|(i, name)| (name, i))
        .collect();

    let (palette, lines) = golden(&data, "CLICKS", "clicks.txt");
    let filter = std::env::var("CLICK_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        let (f, changes, ticks) = split(line);
        let [case, item, x, y, z, face, hx, hy, hz, yaw, pitch, sneaking] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case) {
            continue;
        }
        let number = |s: &str| s.parse::<i32>().unwrap();
        let real = |s: &str| s.parse::<f32>().unwrap();
        let pos = (number(x), number(y), number(z));
        let mut random = SplitMix(case.parse().unwrap());
        let mut start = neighbourhood(&data, &mut random, &palette);
        let stone = data.reg.default_state("minecraft:stone").unwrap();
        if start.get(&pos).is_none_or(|&s| s == data.air) {
            start.insert(pos, stone);
        }
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        let click = Click {
            pos,
            face: DIRECTIONS[number(face) as usize],
            cursor: [real(hx), real(hy), real(hz)],
            yaw: real(yaw),
            pitch: real(pitch),
            sneaking: sneaking == "1",
            holding: true,
        };
        // Случайные числа мира у оракула начинаются с номера случая.
        let mut random = LegacyRandom::new(case.parse().unwrap());
        if item == "dig" {
            dig(&data, &mut view, pos, &mut random);
        } else {
            let held = items.get(&(by_name[item] as i32)).copied();
            use_on(&data, &mut view, held, &click, |_, _| false, &mut random);
        }

        checked += 1;
        if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            let at = data
                .reg
                .format_state(start.get(&pos).copied().unwrap_or(data.air));
            failures.push(format!(
                "случай {case}: {item} по {at} {pos:?} грань {face} yaw {yaw} pitch {pitch} присед {sneaking}\n{wrong}"
            ));
        }
    }
    report(checked, &failures);
}

/// Клетка, которая тикает (`ClickOracle.tickedCell`): случайный блок с тиком из окрестности, иначе
/// новый в центре.
fn ticked_cell(
    data: &BlockData,
    random: &mut SplitMix,
    palette: &[u32],
    blocks: &mut HashMap<Pos, StateId>,
) -> Pos {
    let ticking = &palette[FIRST_TICKING..];
    for _ in 0..40 {
        let p = (
            random.below(5) as i32 - 2,
            Y + random.below(5) as i32 - 2,
            random.below(5) as i32 - 2,
        );
        if blocks
            .get(&p)
            .is_some_and(|&s| ticking.contains(&data.reg.block_index_of(s)))
        {
            return p;
        }
    }
    let info = data.reg.block(ticking[random.below(ticking.len())]);
    let state = info.first_state + random.below(info.state_count as usize) as StateId;
    blocks.insert((0, Y, 0), state);
    (0, Y, 0)
}

#[test]
fn block_ticks_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "TICKS", "block_ticks.txt");
    let filter = std::env::var("TICK_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        let (f, changes, ticks) = split(line);
        let case = f[0];
        if filter.as_deref().is_some_and(|c| c != case) {
            continue;
        }
        let seed: u64 = case.parse().unwrap();
        let mut random = SplitMix(seed);
        let mut start = neighbourhood(&data, &mut random, &palette);
        let pos = ticked_cell(&data, &mut random, &palette, &mut start);
        let expected: Vec<i32> = f[1..].iter().map(|s| s.parse().unwrap()).collect();
        assert_eq!([pos.0, pos.1, pos.2], expected[..], "случай {case}: клетка");
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        let block = data.reg.block_index_of(start[&pos]);
        tick(
            &data,
            &mut view,
            pos,
            block,
            &mut LegacyRandom::new(seed as i64),
        );
        checked += 1;
        if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            let at = data.reg.format_state(start[&pos]);
            failures.push(format!("случай {case}: тик {at} {pos:?}\n{wrong}"));
        }
    }
    report(checked, &failures);
}

#[test]
fn random_ticks_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "RANDOM", "random_ticks.txt");
    let filter = std::env::var("RANDOM_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        // `случай x y z время зерно | клетки поверх окрестности | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i64> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, x, y, z, day_time, seed] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = neighbourhood(&data, &mut SplitMix(case as u64), &palette);
        overlay(&mut start, cells);
        let pos = (x as i32, y as i32, z as i32);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time,
            light: Some(case as u64),
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        random_tick(&data, &mut view, pos, &mut LegacyRandom::new(seed));
        checked += 1;
        if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            let at = data.reg.format_state(start[&pos]);
            let (sky, block) = case_light(case as u64, pos.0, pos.1, pos.2);
            failures.push(format!(
                "случай {case}: случайный тик {at} {pos:?} время {day_time} свет {sky}/{block}\n{wrong}"
            ));
        }
    }
    report(checked, &failures);
}

#[test]
fn bone_meal_matches_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "BONE", "bone_meal.txt");
    let filter = std::env::var("BONE_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        // `случай x y z зерно принята | клетки поверх окрестности | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i64> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, x, y, z, seed, applied] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = neighbourhood(&data, &mut SplitMix(case as u64), &palette);
        overlay(&mut start, cells);
        let pos = (x as i32, y as i32, z as i32);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        let fed = bone_meal(&data, &mut view, pos, &mut LegacyRandom::new(seed));
        checked += 1;
        let at = data.reg.format_state(start[&pos]);
        if fed.is_some() != (applied == 1) {
            failures.push(format!(
                "случай {case}: мука на {at} {pos:?}: ваниль приняла {}, сервер {}",
                applied == 1,
                fed.is_some()
            ));
        } else if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            failures.push(format!("случай {case}: мука на {at} {pos:?}\n{wrong}"));
        }
    }
    report(checked, &failures);
}

#[test]
fn fire_matches_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "FIRE", "fire.txt");
    let filter = std::env::var("FIRE_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        // `случай вид x y z грань игрок выгорание | клетки поверх окрестности | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let (numbers, biome) = head.rsplit_once(' ').unwrap();
        let f: Vec<i32> = numbers.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, kind, x, y, z, face, spreads, _burnout, rain] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = neighbourhood(&data, &mut SplitMix(case as u64), &palette);
        overlay(&mut start, cells);
        let pos = (x, y, z);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: spreads == 1,
            biome: biome.to_string(),
            rain: rain == 1,
        };
        let mut random = LegacyRandom::new(i64::from(case));
        let state = start.get(&pos).copied().unwrap_or(data.air);
        match kind {
            0 => {
                let block = data.reg.block_index_of(state);
                tick(&data, &mut view, pos, block, &mut random);
            }
            1 => {
                random_tick(&data, &mut view, pos, &mut random);
            }
            _ => {
                let face = DIRECTIONS[face as usize];
                // ваниль тратит число на высоту звука, только если поджигает
                let mut trial = Patch {
                    blocks: start.clone(),
                    ticks: Vec::new(),
                    biome: view.biome.clone(),
                    ..view
                };
                if ignite(&data, &mut trial, pos, face, &mut LegacyRandom::new(0)) {
                    random.next_float();
                }
                ignite(&data, &mut view, pos, face, &mut random);
            }
        }
        checked += 1;
        if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            let at = data.reg.format_state(state);
            failures.push(format!("случай {case}: вид {kind}, {at} {pos:?}\n{wrong}"));
        }
    }
    report(checked, &failures);
}

#[test]
fn weather_matches_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "WEATHER", "weather.txt");
    let filter = std::env::var("WEATHER_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        // `случай вид x y z дождь биом | клетки поверх окрестности | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let (numbers, biome) = head.rsplit_once(' ').unwrap();
        let f: Vec<i32> = numbers.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, kind, x, y, z, rain] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = neighbourhood(&data, &mut SplitMix(case as u64), &palette);
        overlay(&mut start, cells);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: true,
            biome: biome.to_string(),
            rain: rain == 1,
        };
        let mut random = LegacyRandom::new(i64::from(case));
        if kind == 0 {
            precipitation(&data, &mut view, (x, z), &mut random);
        } else {
            random_tick(&data, &mut view, (x, y, z), &mut random);
        }
        checked += 1;
        if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            failures.push(format!(
                "случай {case}: вид {kind}, {biome}, дождь {rain}, {:?}\n{wrong}",
                (x, y, z)
            ));
        }
    }
    report(checked, &failures);
}

#[test]
fn falling_blocks_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "FALLING", "falling.txt");
    // в конце палитры сами падающие блоки, окрестности строятся без них
    let supports = &palette[..palette.len() - FALLING_KINDS];
    let filter = std::env::var("FALLING_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        // `случай x y z зерно тиков | клетки поверх окрестности | изменения | тики | высоты`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks, heights] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i64> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, x, y, z, seed, _] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = neighbourhood(&data, &mut SplitMix(case as u64), supports);
        overlay(&mut start, cells);
        let pos = (x as i32, y as i32, z as i32);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        let block = data.reg.block_index_of(start[&pos]);
        let mut random = LegacyRandom::new(seed);
        checked += 1;
        let at = data.reg.format_state(start[&pos]);
        let Some(Ticked::Fall(state)) = tick(&data, &mut view, pos, block, &mut random) else {
            failures.push(format!("случай {case}: {at} {pos:?} не упал"));
            continue;
        };
        let mut falling = Falling::new(&data, pos, state);
        let mut path = Vec::new();
        while path.len() < 700 {
            let mut own = LegacyRandom::new(seed * 1000 + path.len() as i64);
            let done = falling.tick(&data, &mut view, &mut own);
            path.push(falling.position[1]);
            if done {
                break;
            }
        }
        let expected: Vec<f64> = heights
            .split_whitespace()
            .map(|h| h.parse().unwrap())
            .collect();
        if path != expected {
            let step = path.iter().zip(&expected).position(|(a, b)| a != b);
            let step = step.unwrap_or(path.len().min(expected.len()));
            failures.push(format!(
                "случай {case}: {at} {pos:?}: тиков {} против {}, на тике {step} высота {:?}, у ванили {:?}",
                path.len(),
                expected.len(),
                path.get(step),
                expected.get(step)
            ));
        } else if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            failures.push(format!("случай {case}: падал {at} {pos:?}\n{wrong}"));
        }
    }
    report(checked, &failures);
}

#[test]
fn fluid_ticks_match_vanilla() {
    check_cells(
        ["FLUIDS", "fluid_ticks.txt", "FLUID_CASE"],
        "тик жидкости",
        |data, view, pos, random| {
            let kind = Fluid::of(data, at(view, pos)).unwrap().kind();
            fluid_tick(data, view, pos, kind, random);
        },
    );
}

#[test]
fn post_processing_matches_vanilla() {
    check_cells(
        ["POSTS", "post_process.txt", "POST_CASE"],
        "постобработка",
        |data, view, pos, random| post_process(data, view, pos, random),
    );
}

/// Действие над одной клеткой случайной окрестности. Строки эталона
/// `случай x y z | клетки поверх окрестности | изменения | тики`.
fn check_cells(
    [env, file, case_env]: [&str; 3],
    what: &str,
    act: impl Fn(&BlockData, &mut Patch, Pos, &mut LegacyRandom),
) {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, env, file);
    let filter = std::env::var(case_env).ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i64> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, x, y, z] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = neighbourhood(&data, &mut SplitMix(case as u64), &palette);
        overlay(&mut start, cells);
        let pos = (x as i32, y as i32, z as i32);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        act(&data, &mut view, pos, &mut LegacyRandom::new(case));
        checked += 1;
        if let Some(wrong) = difference(&data, &start, &view, changes, ticks) {
            let at = data.reg.format_state(start[&pos]);
            failures.push(format!("случай {case}: {what} {at} {pos:?}\n{wrong}"));
        }
    }
    report(checked, &failures);
}

/// Щелчки ведром. Строки эталона `случай предмет x y z yaw pitch присед набранное | клетки поверх
/// окрестности | изменения | тики`.
#[test]
fn buckets_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, lines) = golden(&data, "BUCKETS", "bucket.txt");
    let filter = std::env::var("BUCKET_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines.lines() {
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let head: Vec<&str> = head.split(' ').collect();
        let [case, item, x, y, z, yaw, pitch, sneaking, given] = head[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case) {
            continue;
        }
        let case: u64 = case.parse().unwrap();
        let (_, bucket) = *Bucket::ITEMS
            .iter()
            .find(|(name, _)| *name == item)
            .unwrap();
        let eyes = Eyes {
            position: [x, y, z].map(|v| v.parse().unwrap()),
            yaw: yaw.parse().unwrap(),
            pitch: pitch.parse().unwrap(),
            sneaking: sneaking == "1",
        };
        let mut start = neighbourhood(&data, &mut SplitMix(case), &palette);
        overlay(&mut start, cells);
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        let mut random = LegacyRandom::new(case as i64);
        let got = match use_bucket(&data, &mut view, bucket, &eyes, &mut random) {
            Some(Poured::Filled(name)) => name,
            _ => "-",
        };
        checked += 1;
        let wrong = difference(&data, &start, &view, changes, ticks);
        if got != given || wrong.is_some() {
            failures.push(format!(
                "случай {case}: {item}, ваниль набрала {given}, сервер {got}\n{}",
                wrong.unwrap_or_default()
            ));
        }
    }
    report(checked, &failures);
}

/// Оракул не считает время суток, поэтому пробуждение сердца проверяется здесь.
#[test]
fn creaking_heart_wakes_at_night() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let heart = data.reg.default_state("minecraft:creaking_heart").unwrap();
    let log = data.reg.default_state("minecraft:pale_oak_log").unwrap();
    for (day_time, state) in [(1000, "dormant"), (13000, "awake"), (23500, "dormant")] {
        let mut view = Patch {
            data: &data,
            blocks: HashMap::from([((0, 63, 0), log), ((0, 64, 0), heart), ((0, 65, 0), log)]),
            ticks: Vec::new(),
            day_time,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
        };
        let block = data.reg.block_index_of(heart);
        tick(
            &data,
            &mut view,
            (0, 64, 0),
            block,
            &mut LegacyRandom::new(0),
        );
        assert_eq!(
            data.reg.format_state(view.get(0, 64, 0)),
            format!("minecraft:creaking_heart[axis=y,creaking_heart_state={state},natural=false]")
        );
    }
}

#[test]
fn trees_grow_like_vanilla() {
    let Some((dir, data)) = vanilla_data() else {
        return;
    };
    let path = std::env::var("TREES")
        .unwrap_or_else(|_| format!("{}/tests/golden/grow_trees.txt", env!("CARGO_MANIFEST_DIR")));
    let text = std::fs::read_to_string(path).unwrap();
    let vert = Vertical {
        min_y: -64,
        height: 384,
    };
    let trees = Trees::load(&dir, &data, vert).unwrap();
    let filter = std::env::var("TREE_CASE").ok();
    let numbers = |text: &str| -> Vec<i32> {
        text.split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect()
    };
    let (mut checked, mut failures) = (0, Vec::new());
    for line in text.lines() {
        // `случай земля x y z зерно | клетки поверх земли и воздуха | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i64> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, ground, x, y, z, seed] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let at = (x as i32, y as i32, z as i32);
        let center = (at.0 >> 4, at.2 >> 4);
        let chunks = (-1..=1)
            .flat_map(|dz| (-1..=1).map(move |dx| (center.0 + dx, center.1 + dz)))
            .map(|(cx, cz)| ChunkData::new(cx, cz, vec![data.air; 384 * 256], &data, vert.min_y))
            .collect();
        let live = Live {
            rules: shape_rules(),
            light: Vec::new(),
            day_time: 0,
        };
        let mut level = FeatureLevel::live(&data, vert, center, chunks, live);
        for gx in -8..=8 {
            for gz in -8..=8 {
                for gy in 61..64 {
                    level.set(gx, gy, gz, ground as StateId);
                }
            }
        }
        for c in numbers(cells).chunks(4) {
            level.set(c[0], c[1], c[2], c[3] as StateId);
        }
        let before = level.chunks().to_vec();
        let mut random = FRandom::new(XoroshiroRandom::new(seed));
        grow_tree(&data, &trees, &mut level, at, &mut random);
        let before: Vec<&ChunkData> = before.iter().collect();
        let mut blocks = growth::changes(&level, &before);
        blocks.sort_by_key(|&((x, y, z), _)| (y, z, x));
        let got: Vec<i32> = blocks
            .iter()
            .flat_map(|&((x, y, z), state)| [x, y, z, state as i32])
            .collect();
        let fluids = level.live_fluid_ticks().iter();
        let got_ticks: Vec<String> = level
            .live_ticks()
            .iter()
            .copied()
            .chain(fluids.map(|&(pos, fluid, delay)| (pos, FLUID_TICK | fluid, delay)))
            .map(|((x, y, z), block, delay)| {
                format!("{x} {y} {z} {} {delay}", tick_name(&data, block))
            })
            .collect();
        let words: Vec<&str> = ticks.split_whitespace().collect();
        let want_ticks: Vec<String> = words.chunks(5).map(|t| t.join(" ")).collect();
        checked += 1;
        if got != numbers(changes) || got_ticks != want_ticks {
            let want = numbers(changes);
            let first = got
                .chunks(4)
                .zip(want.chunks(4))
                .find(|(a, b)| a != b)
                .map(|(a, b)| (a.to_vec(), b.to_vec()));
            failures.push(format!(
                "случай {case}: блоков {} против {}, первое отличие {first:?}, тиков {} против {}",
                got.len() / 4,
                want.len() / 4,
                got_ticks.len(),
                want_ticks.len(),
            ));
        }
    }
    assert!(checked > 0);
    assert!(
        failures.is_empty(),
        "расхождений {} из {checked}:\n{}",
        failures.len(),
        failures[..failures.len().min(12)].join("\n")
    );
}
