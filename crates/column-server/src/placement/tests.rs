//! Щелчки и ломание против настоящих `BlockItem.place` и `ServerPlayerGameMode.destroyBlock`
//! (`ORACLE_ONLY=clicks`): та же случайная окрестность, тот же предмет и щелчок дают те же изменения
//! блоков.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use column_worldgen::blocks::StateId;
use column_worldgen::data::DataDir;
use column_worldgen::features::level::{BlockData, BlockView};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::random::LegacyRandom;

use super::{Click, Pos, block_items, dig, use_on};

const Y: i32 = 64;
const RADIUS: i32 = 2;

/// Мир из отдельных блоков, остальное воздух.
struct Patch<'a> {
    data: &'a BlockData,
    blocks: HashMap<Pos, StateId>,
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

    /// Подменный мир оракула всюду освещен полностью.
    fn brightness(&self, _: i32, _: i32, _: i32) -> u8 {
        15
    }

    fn has_block_tick(&self, _: i32, _: i32, _: i32, _: u32) -> bool {
        false
    }

    fn schedule_block_tick(&mut self, _: i32, _: i32, _: i32, _: u32) {}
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

fn neighbourhood(data: &BlockData, seed: u64, palette: &[u32]) -> HashMap<Pos, StateId> {
    let mut random = SplitMix(seed);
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

#[test]
fn clicks_match_vanilla() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    let dir = DataDir::new(root);
    if !dir.root().join("derived/block_items.txt").is_file() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let data = BlockData::load(&dir).unwrap();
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

    // `CLICKS` подставляет свой эталон, например большой прогон оракула.
    let golden = std::env::var("CLICKS")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/clicks.txt").into());
    let golden = std::fs::read_to_string(golden).unwrap();
    let mut lines = golden.lines();
    let palette: Vec<u32> = lines
        .next()
        .unwrap()
        .split(' ')
        .skip(1)
        .map(|name| data.reg.block_index(name).unwrap())
        .collect();
    let filter = std::env::var("CLICK_CASE").ok();
    let (mut checked, mut failures) = (0, Vec::new());
    for line in lines {
        let (head, changes) = line.split_once(" |").unwrap();
        let f: Vec<&str> = head.split(' ').collect();
        let [case, item, x, y, z, face, hx, hy, hz, yaw, pitch, sneaking] = f[..] else {
            panic!("строка эталона: {line}");
        };
        if filter.as_deref().is_some_and(|c| c != case) {
            continue;
        }
        let number = |s: &str| s.parse::<i32>().unwrap();
        let real = |s: &str| s.parse::<f32>().unwrap();
        let pos = (number(x), number(y), number(z));
        let mut start = neighbourhood(&data, case.parse().unwrap(), &palette);
        let stone = data.reg.default_state("minecraft:stone").unwrap();
        if start.get(&pos).is_none_or(|&s| s == data.air) {
            start.insert(pos, stone);
        }
        let mut view = Patch {
            data: &data,
            blocks: start.clone(),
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
        checked += 1;
        if got != expected {
            let list = |map: &BTreeMap<Pos, StateId>| {
                map.iter()
                    .map(|(p, &s)| format!("{p:?} {}", data.reg.format_state(s)))
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            let at = |p: Pos| {
                data.reg
                    .format_state(start.get(&p).copied().unwrap_or(data.air))
            };
            failures.push(format!(
                "случай {case}: {item} по {} {pos:?} грань {face} yaw {yaw} pitch {pitch} присед {sneaking}\n  ваниль: {}\n  сервер: {}",
                at(pos),
                list(&expected),
                list(&got),
            ));
        }
    }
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
