//! Щелчки, ломание и тики блоков против настоящих `BlockItem.place`,
//! `ServerPlayerGameMode.destroyBlock`, `BlockState.tick` и `BlockState.randomTick`
//! `BucketItem.use` (`ORACLE_ONLY=clicks`): та же случайная окрестность и то же действие дают те же
//! изменения блоков и те же поставленные тики. Рост деревьев сверяется с `SaplingBlock.advanceTree`.

mod circuits;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use column_worldgen::blocks::StateId;
use column_worldgen::data::DataDir;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::FRandom;
use column_worldgen::features::growth::{self, Trees};
use column_worldgen::features::level::{
    BlockData, BlockView, ChunkData, FeatureLevel, Heightmap, Live, Primed, Sound, Updates,
};
use column_worldgen::features::providers::Vertical;
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::fluid::{self, Fluid};
use column_worldgen::random::{LegacyRandom, Random, XoroshiroRandom};

use super::explosion::{blow_up, exploded, seen_percent, set_fire};
use super::{
    Bucket, Click, Eyes, Falling, NORTH, Pos, Poured, Ticked, at, block_items, bone_meal, dig,
    end_platform, fluid_tick, grow_tree, ignite, insert_eye, post_process, precipitation,
    random_tick, shape_rules, tick, use_bucket, use_on,
};
use super::{anchor_stand_up, bed_stand_up, look_yaw};
use super::{build_portal, destroy, find_spot, offset, opposite, rectangle, relative, update};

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
    /// Высота и свойства Нижнего мира.
    nether: bool,
    /// Динамит, взведенный за случай.
    primed: Vec<Primed>,
    /// Прозвучавшее, строками эталона.
    heard: Vec<String>,
    updates: Updates,
}

/// Звук так, как его пишет эталон: имя, клетка, категория, громкость, высота и свой ли он.
fn described(sound: &Sound) -> String {
    let (x, y, z) = sound.pos;
    format!(
        "{} {x} {y} {z} {} {} {} {}",
        sound.name,
        sound.source,
        sound.volume.to_bits(),
        sound.pitch.to_bits(),
        u8::from(sound.own)
    )
}

impl BlockView for Patch<'_> {
    fn updates(&mut self) -> &mut Updates {
        &mut self.updates
    }

    fn sound(&mut self, sound: Sound) {
        self.heard.push(described(&sound));
    }

    fn data(&self) -> &BlockData {
        self.data
    }

    fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        self.blocks
            .get(&(x, y, z))
            .copied()
            .unwrap_or(self.data.air)
    }

    fn dimension(&self) -> &'static Dimension {
        if self.nether {
            &Dimension::NETHER
        } else {
            &Dimension::OVERWORLD
        }
    }

    fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        let vert = self.dimension().vert;
        if !(vert.min_y..vert.min_y + vert.height).contains(&y) {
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

    fn prime_tnt(&mut self, primed: Primed) {
        self.primed.push(primed);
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
        };
        let click = Click {
            pos,
            face: DIRECTIONS[number(face) as usize],
            inside: false,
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
        let sounds = line.split(" |").nth(3).unwrap().trim();
        let mut wrong = difference(&data, &start, &view, changes, ticks);
        if wrong.is_none() && view.heard.join(" ") != sounds {
            wrong = Some(format!(
                "  звуки ванили: {sounds}\n  звуки сервера: {}",
                view.heard.join(" ")
            ));
        }
        if let Some(wrong) = wrong {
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time,
            light: Some(case as u64),
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
        let [head, cells, changes, ticks, sounds] = parts[..] else {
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: spreads == 1,
            biome: biome.to_string(),
            rain: rain == 1,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
                // каждый восьмой случай поджигает огненным шаром
                let striker = case % 8 != 7;
                ignite(&data, &mut view, pos, face, NORTH, striker, &mut random);
            }
        }
        checked += 1;
        let wrong = difference(&data, &start, &view, changes, ticks).or_else(|| {
            (view.heard.join(" ") != sounds.trim()).then(|| {
                format!(
                    "  звуки ванили: {sounds}\n  звуки сервера: {}",
                    view.heard.join(" ")
                )
            })
        });
        if let Some(wrong) = wrong {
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: true,
            biome: biome.to_string(),
            rain: rain == 1,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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
        let [head, cells, changes, ticks, sounds] = parts[..] else {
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
            reach: 5.0,
            stands: {
                let at = |v: &str| v.parse::<f64>().unwrap().floor() as i32;
                (at(x), at(y), at(z))
            },
        };
        let mut start = neighbourhood(&data, &mut SplitMix(case), &palette);
        overlay(&mut start, cells);
        let mut view = Patch {
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
        };
        let mut random = LegacyRandom::new(case as i64);
        let got = match use_bucket(&data, &mut view, bucket, &eyes, &mut random) {
            Some(Poured::Filled(name)) => name,
            _ => "-",
        };
        checked += 1;
        let mut wrong = difference(&data, &start, &view, changes, ticks);
        if wrong.is_none() && view.heard.join(" ") != sounds.trim() {
            wrong = Some(format!(
                "  звуки ванили: {sounds}\n  звуки сервера: {}",
                view.heard.join(" ")
            ));
        }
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
            updates: Default::default(),
            data: &data,
            blocks: HashMap::from([((0, 63, 0), log), ((0, 64, 0), heart), ((0, 65, 0), log)]),
            ticks: Vec::new(),
            day_time,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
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

/// Рельеф для выходного портала (`ClickOracle.terrain`).
fn terrain(
    data: &BlockData,
    random: &mut SplitMix,
    floor: i32,
    style: usize,
) -> HashMap<Pos, StateId> {
    let state = |name: &str| data.reg.default_state(name).unwrap();
    let stone = state("minecraft:stone");
    let water = state("minecraft:water");
    let mut blocks = HashMap::new();
    for z in -19..=19 {
        for x in -19..=19 {
            let roll = random.below(100);
            let mut top = floor;
            let mut ground = true;
            match style {
                0 => {
                    if roll < 12 {
                        top += random.below(3) as i32 - 1;
                    }
                }
                1 => top += random.below(5) as i32 - 2,
                2 => {
                    ground = roll < 30;
                    top += random.below(2) as i32;
                }
                4 => ground = roll < 3,
                _ => top -= 1,
            }
            if ground {
                for y in top - 3..=top {
                    blocks.insert((x, y, z), stone);
                }
            }
            if style == 3 && roll < 70 {
                blocks.insert((x, top + 1, z), water);
            }
            let extra = random.below(200);
            let above = top + 1;
            let mut put = |y: i32, block: StateId| {
                blocks.insert((x, y, z), block);
            };
            match extra {
                0..6 => put(above, state("minecraft:short_grass")),
                6..9 => {
                    put(above, water);
                    put(above + 1, water);
                }
                9 => put(above, state("minecraft:lava")),
                10..16 => put(above + 1 + random.below(6) as i32, stone),
                16..18 => put(
                    above + random.below(3) as i32,
                    state("minecraft:oak_leaves"),
                ),
                18..20 => put(above, state("minecraft:torch")),
                20..22 => put(above, state("minecraft:smooth_stone_slab")),
                22 => put(above + 2, state("minecraft:sand")),
                23 => put(above, state("minecraft:fire")),
                24..30 => {
                    put(above + 7, stone);
                    put(above + 8, stone);
                }
                _ => {}
            }
        }
    }
    blocks
}

/// Прямоугольник портала вокруг клетки и место игрока в нем: `ось x y z поза | клетки | угол и
/// размеры | позиция и доли`.
fn wrong_rectangle(f: &[i32], cells: &str, found: &str, place: &str) -> Option<String> {
    let numbers =
        |s: &str| -> Vec<i32> { s.split_whitespace().map(|v| v.parse().unwrap()).collect() };
    let x_axis = f[2] == 1;
    let inside: std::collections::HashSet<Pos> = numbers(cells)
        .chunks(3)
        .map(|c| (c[0], c[1], c[2]))
        .collect();
    let got = rectangle(|p| inside.contains(&p), (f[3], f[4], f[5]), x_axis);
    let got_list = [
        got.corner.0,
        got.corner.1,
        got.corner.2,
        got.width,
        got.height,
    ];
    let expected = numbers(found);
    if got_list[..] != expected[..] {
        return Some(format!(
            "  прямоугольник ванили {expected:?}, сервера {got_list:?}"
        ));
    }
    let place: Vec<f64> = place
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    // размеры игрока в ванили одинарной точности
    let body = if f[6] == 0 { 1.8f32 } else { 1.5 };
    let size = (f64::from(0.6f32), f64::from(body));
    let offset = relative(got, x_axis, [place[0], place[1], place[2]], size);
    let close = offset
        .iter()
        .zip(&place[3..])
        .all(|(a, b)| (a - b).abs() < 1e-9);
    (!close).then(|| format!("  место ванили {:?}, сервера {offset:?}", &place[3..]))
}

/// Рамка портала, огниво, поломка и постройка выходного портала.
#[test]
fn portals_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (_, lines) = golden(&data, "PORTALS", "portal.txt");
    let filter = std::env::var("PORTAL_CASE").ok();
    let (mut checked, mut floating, mut failures) = (0, 0, Vec::new());
    for line in lines.lines() {
        // `случай вид ... | клетки или угол | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i32> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let (case, kind) = (f[0], f[1]);
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        if kind == 3 {
            checked += 1;
            if let Some(wrong) = wrong_rectangle(&f, cells, changes, ticks) {
                failures.push(format!("случай {case}: вид 3\n{wrong}"));
            }
            continue;
        }
        let mut start = HashMap::new();
        let mut nether = false;
        if kind == 2 {
            let mut shared = SplitMix(case as u64);
            // те же броски, что у оракула перед рельефом
            nether = shared.below(3) == 0;
            let floor = if nether {
                if shared.below(4) == 0 {
                    112 + shared.below(16) as i32
                } else {
                    30 + shared.below(60) as i32
                }
            } else if shared.below(6) == 0 {
                -61 + shared.below(6) as i32
            } else if shared.below(8) == 0 {
                300 + shared.below(18) as i32
            } else {
                55 + shared.below(30) as i32
            };
            let style = shared.below(5);
            start = terrain(&data, &mut shared, floor, style);
        } else {
            overlay(&mut start, cells);
        }
        let mut view = Patch {
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: true,
            biome: "minecraft:plains".to_string(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether,
        };
        let mut random = LegacyRandom::new(i64::from(case));
        let wrong = match kind {
            0 => {
                let pos = (f[2], f[3], f[4]);
                let face = DIRECTIONS[f[5] as usize];
                let facing = DIRECTIONS[f[6] as usize];
                ignite(&data, &mut view, pos, face, facing, true, &mut random);
                None
            }
            1 => {
                let pos = (f[2], f[3], f[4]);
                if f[5] < 0 {
                    destroy(&data, &mut view, pos, &mut random);
                } else {
                    update::replace(&data, &mut view, pos, f[5] as StateId, &mut random);
                }
                None
            }
            _ => {
                let origin = (f[2], f[3], f[4]);
                let x_axis = f[5] == 1;
                let vert = view.dimension().vert;
                let height = |x: i32, z: i32| {
                    (vert.min_y..vert.min_y + vert.height)
                        .rev()
                        .find(|&y| Heightmap::MotionBlocking.matches(view.get(x, y, z), &data))
                        .map_or(vert.min_y, |y| y + 1)
                };
                let spot = find_spot(
                    &data,
                    view.dimension(),
                    |p| at(&view, p),
                    height,
                    origin,
                    x_axis,
                );
                let corner: Vec<i32> = cells
                    .split_whitespace()
                    .map(|s| s.parse().unwrap())
                    .collect();
                let got = spot.map(|s| vec![s.corner.0, s.corner.1, s.corner.2]);
                let expected = (!corner.is_empty()).then_some(corner);
                floating += usize::from(spot.is_some_and(|s| s.floating));
                if let Some(spot) = spot {
                    build_portal(&data, &mut view, spot, &mut random);
                }
                (got != expected).then(|| format!("  угол ванили {expected:?}, сервера {got:?}"))
            }
        };
        checked += 1;
        if let Some(wrong) = wrong.or_else(|| difference(&data, &start, &view, changes, ticks)) {
            failures.push(format!("случай {case}: вид {kind}\n{wrong}"));
        }
    }
    eprintln!("порталов в пустоте: {floating}");
    report(checked, &failures);
}

/// Глаз Края в рамку и обсидиановая площадка.
#[test]
fn end_portals_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (_, lines) = golden(&data, "END_PORTALS", "end_portal.txt");
    let filter = std::env::var("END_CASE").ok();
    let (mut checked, mut opened, mut failures) = (0, 0, Vec::new());
    for line in lines.lines() {
        // `случай вид место [середина портала] | клетки | изменения | тики`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let f: Vec<i32> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let (case, kind) = (f[0], f[1]);
        if filter.as_deref().is_some_and(|c| c != case.to_string()) {
            continue;
        }
        let mut start = HashMap::new();
        overlay(&mut start, cells);
        let mut view = Patch {
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: Some(case as u64),
            spreads: true,
            biome: "minecraft:plains".to_string(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
        };
        let mut random = LegacyRandom::new(i64::from(case));
        let pos = (f[2], f[3], f[4]);
        let mut wrong = None;
        if kind == 0 {
            let expected = (f.len() > 5).then(|| (f[5], f[6], f[7]));
            let got = insert_eye(&data, &mut view, pos, &mut random).flatten();
            opened += usize::from(got.is_some());
            if got != expected {
                wrong = Some(format!("  портал ванили {expected:?}, сервера {got:?}"));
            }
        } else {
            end_platform(&data, &mut view, pos, &mut random);
        }
        checked += 1;
        if let Some(wrong) = wrong.or_else(|| difference(&data, &start, &view, changes, ticks)) {
            failures.push(format!("случай {case}: вид {kind}\n{wrong}"));
        }
    }
    eprintln!("открыто порталов: {opened}");
    report(checked, &failures);
}

/// Место подъема у кровати и якоря сверяется с `stand_up.txt`: окрестность строится из номера
/// случая тем же генератором, что в `StandOracle`.
#[test]
fn stand_up_places_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let (palette, cases) = golden(&data, "STAND", "stand_up.txt");
    let facings = [(0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
    let at = (0, 64, 0);
    let bed = data.reg.default_state("minecraft:red_bed").unwrap();
    let anchor = data.reg.default_state("minecraft:respawn_anchor").unwrap();
    let lay = |blocks: &mut HashMap<Pos, StateId>, head: Pos, facing: Pos| {
        let name = ["north", "south", "west", "east"];
        let side = facings.iter().position(|&f| f == facing).unwrap();
        let state = data.reg.with_property(bed, "facing", name[side]).unwrap();
        let part = |part| data.reg.with_property(state, "part", part).unwrap();
        blocks.insert(head, part("head"));
        blocks.insert(offset(head, opposite(facing)), part("foot"));
    };
    let mut failures = 0;
    for (n, want) in cases.lines().enumerate() {
        let mut random = SplitMix(n as u64);
        let mut blocks = HashMap::new();
        for y in -3..=2 {
            for z in -3..=3 {
                for x in -3..=3 {
                    if random.below(100) >= if y == -1 { 85 } else { 30 } {
                        continue;
                    }
                    let block = data.reg.block(palette[random.below(palette.len())]);
                    let state =
                        block.first_state + random.below(block.state_count as usize) as StateId;
                    blocks.insert(offset(at, (x, y, z)), state);
                }
            }
        }
        let facing = facings[random.below(4)];
        let yaw = random.below(3600) as f32 / 10.0 - 180.0;
        let on_anchor = random.below(4) == 0;
        if on_anchor {
            blocks.insert(at, anchor);
        } else {
            lay(&mut blocks, at, facing);
            if random.below(5) == 0 {
                lay(&mut blocks, offset(at, (0, -1, 0)), facing);
            }
        }
        let view = Patch {
            updates: Default::default(),
            data: &data,
            blocks,
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
        };
        let found = if on_anchor {
            anchor_stand_up(&data, &view, at)
        } else {
            bed_stand_up(&data, &view, at, facing, yaw)
        };
        let got = found.map_or("-".to_string(), |p| {
            let [x, y, z] = p.map(|v| (v * 1024.0).round() as i64);
            format!("{x} {y} {z} {}", look_yaw(p, at).to_bits() as i32)
        });
        if got != want {
            failures += 1;
            if failures <= 5 {
                eprintln!("случай {n}: ваниль {want}, сервер {got}");
            }
        }
    }
    assert_eq!(failures, 0);
}

/// Взрывы `ServerExplosion` в случайных окрестностях (`ORACLE_ONLY=explosion`): изменения блоков,
/// тики, взведенный динамит и расход случайных чисел.
#[test]
fn explosions_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let path = std::env::var("EXPLOSIONS")
        .unwrap_or_else(|_| format!("{}/tests/golden/explosion.txt", env!("CARGO_MANIFEST_DIR")));
    let text = std::fs::read_to_string(path).unwrap();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in text.lines() {
        // `случай x y z радиус огонь | клетки | изменения | тики | динамит | следующее число | видимость`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, cells, changes, ticks, tnt, next, probes] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let numbers =
            |s: &str| -> Vec<f64> { s.split_whitespace().map(|v| v.parse().unwrap()).collect() };
        let [case, x, y, z, radius, fire] = numbers(head)[..] else {
            panic!("строка эталона: {line}");
        };
        let mut start = HashMap::new();
        overlay(&mut start, cells);
        let mut view = Patch {
            updates: Default::default(),
            data: &data,
            blocks: start.clone(),
            ticks: Vec::new(),
            day_time: 0,
            light: None,
            spreads: true,
            biome: String::new(),
            rain: false,
            primed: Vec::new(),
            heard: Vec::new(),
            nether: false,
        };
        let mut random = LegacyRandom::new(case as i64);
        let mut blocks = exploded(&data, &view, [x, y, z], radius as f32, None, &mut random);
        blow_up(&data, &mut view, &mut blocks, &mut random);
        if fire > 0.0 {
            set_fire(&data, &mut view, &blocks, &mut random);
        }
        checked += 1;
        let mut wrong = difference(&data, &start, &view, changes, ticks);
        let got: Vec<f64> = view
            .primed
            .iter()
            .flat_map(|t| {
                let [a, b, c] = t.position;
                let [d, e, f] = t.velocity;
                [a, b, c, d, e, f, f64::from(t.fuse)]
            })
            .collect();
        let want = numbers(tnt);
        let close =
            got.len() == want.len() && got.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-12);
        let drawn = random.next_int_bounded(1_000_000);
        if !close || f64::from(drawn) != numbers(next)[0] {
            let more = format!("  динамит {got:?} против {want:?}, число {drawn} против{next}");
            wrong = Some(wrong.map_or(more.clone(), |w| format!("{w}\n{more}")));
        }
        for probe in numbers(probes).chunks(6) {
            let [px, py, pz, width, height, want] = probe[..] else {
                panic!("строка эталона: {line}");
            };
            let min = [px - width / 2.0, py, pz - width / 2.0];
            let max = [px + width / 2.0, py + height, pz + width / 2.0];
            let got = seen_percent(&data, &view, [x, y, z], min, max);
            if got != want as f32 {
                let more = format!("  видно {got} против {want} из {px} {py} {pz}");
                wrong = Some(wrong.map_or(more.clone(), |w| format!("{w}\n{more}")));
            }
        }
        if let Some(wrong) = wrong {
            failures.push(format!(
                "случай {case}: центр {x} {y} {z}, радиус {radius}\n{wrong}"
            ));
        }
    }
    report(checked, &failures);
}
