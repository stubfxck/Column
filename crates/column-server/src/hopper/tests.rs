//! Эталон воронок (`ORACLE_ONLY=hopper`): несколько ящиков и настоящий `pushItemsTick`.

use super::*;
use crate::recipes::Recipes;
use crate::registries::Registries;
use column_worldgen::blocks::{BlockRegistry, StateId};
use column_worldgen::data::DataDir;
use column_worldgen::random::{LegacyRandom, Random};
use std::collections::HashMap;
use std::sync::Arc;

struct Vanilla {
    items: Items,
    recipes: Recipes,
    goods: Goods,
    blocks: Arc<BlockRegistry>,
}

/// Мир случая: состояние и собственные слоты каждого блока.
struct Case<'a> {
    vanilla: &'a Vanilla,
    states: HashMap<Pos, StateId>,
    bins: HashMap<Pos, Bin>,
    /// Уровни компостеров и случайные числа мира для них.
    levels: HashMap<Pos, u8>,
    random: LegacyRandom,
}

impl Case<'_> {
    fn property(&self, pos: Pos, name: &str) -> &str {
        let state = self.states[&pos];
        self.vanilla.blocks.property(state, name).unwrap_or("")
    }

    fn name(&self, pos: Pos) -> Option<&str> {
        let state = *self.states.get(&pos)?;
        Some(
            self.vanilla
                .blocks
                .name(state)
                .trim_start_matches("minecraft:"),
        )
    }

    /// Блоки одного ящика: у большого сундука два, сначала правый.
    fn halves(&self, pos: Pos) -> Vec<Pos> {
        if self.name(pos) != Some("chest") || self.property(pos, "type") == "single" {
            return vec![pos];
        }
        let left = self.property(pos, "type") == "left";
        let step = match (self.property(pos, "facing"), left) {
            ("north", true) | ("south", false) => (1, 0, 0),
            ("north", false) | ("south", true) => (-1, 0, 0),
            ("east", true) | ("west", false) => (0, 0, 1),
            _ => (0, 0, -1),
        };
        let other = offset(pos, step);
        if left {
            vec![other, pos]
        } else {
            vec![pos, other]
        }
    }
}

impl Rules for Case<'_> {
    fn items(&self) -> &Items {
        &self.vanilla.items
    }

    fn is_fuel(&self, item: i32) -> bool {
        self.vanilla.recipes.is_fuel(item)
    }

    fn is_bucket(&self, item: i32) -> bool {
        item == self.vanilla.recipes.bucket
    }

    fn is_water_bucket(&self, item: i32) -> bool {
        item == self.vanilla.recipes.water_bucket
    }

    fn is_shulker_box(&self, item: i32) -> bool {
        self.vanilla.items.name(item).ends_with("shulker_box")
    }

    fn goods(&self) -> &Goods {
        &self.vanilla.goods
    }
}

impl Yard for Case<'_> {
    fn bin(&mut self, pos: Pos) -> Option<Bin> {
        let kind = self.name(pos)?;
        if kind == "hopper" {
            return Some(self.bins[&pos].clone());
        }
        if kind == "composter" {
            let goods = &self.vanilla.goods;
            return Some(match self.levels[&pos] {
                8 => Bin::new(Kind::Composted, vec![Some(Stack::new(goods.bone_meal, 1))]),
                7 => Bin::new(Kind::Compost, Vec::new()),
                _ => Bin::new(Kind::Compost, vec![None]),
            });
        }
        let kind = match kind {
            "shulker_box" => Kind::Shulker,
            "furnace" | "smoker" => Kind::Furnace,
            "chiseled_bookshelf" => Kind::Bookshelf,
            "brewing_stand" => Kind::Brewing,
            "jukebox" => Kind::Jukebox,
            "crafter" => self.bins[&pos].kind,
            _ => Kind::Plain,
        };
        let halves = self.halves(pos).into_iter();
        let slots = halves.flat_map(|p| self.bins[&p].slots.clone()).collect();
        Some(Bin::new(kind, slots))
    }

    fn store(&mut self, pos: Pos, bin: Bin) {
        if self.name(pos) == Some("hopper") {
            self.bins.insert(pos, bin);
            return;
        }
        if self.name(pos) == Some("composter") {
            let level = self.levels[&pos];
            if bin.kind == Kind::Composted && bin.slots[0].is_none() {
                self.levels.insert(pos, 0);
            } else if let (Kind::Compost, Some(Some(stack))) = (bin.kind, bin.slots.first()) {
                let chance = self.vanilla.goods.compost[&stack.item];
                if level == 0 && chance > 0.0 || self.random.next_double() < f64::from(chance) {
                    self.levels.insert(pos, level + 1);
                }
            }
            return;
        }
        // играющий проигрыватель выключает соседние воронки своим сигналом
        let empty = |bins: &HashMap<Pos, Bin>| bins[&pos].slots[0].is_none();
        if self.name(pos) == Some("jukebox") && empty(&self.bins) && bin.slots[0].is_some() {
            for side in column_worldgen::features::survival::DIRECTIONS {
                let next = offset(pos, side);
                if self.name(next) == Some("hopper") {
                    let state = self.states[&next];
                    let off = self.vanilla.blocks.with_property(state, "enabled", "false");
                    self.states.insert(next, off.unwrap());
                }
            }
        }
        let halves = self.halves(pos);
        let size = bin.slots.len() / halves.len();
        for (at, part) in halves.into_iter().zip(bin.slots.chunks(size)) {
            if let Some(own) = self.bins.get_mut(&at) {
                own.slots = part.to_vec();
            }
        }
    }

    fn gather(&mut self, _pos: Pos, _hopper: &mut Bin) -> bool {
        false
    }
}

fn size(name: &str) -> usize {
    match name {
        "hopper" | "brewing_stand" => 5,
        "dispenser" | "dropper" | "crafter" => 9,
        "furnace" | "smoker" | "oak_shelf" => 3,
        "chiseled_bookshelf" => 6,
        "decorated_pot" | "jukebox" => 1,
        "composter" => 0,
        _ => 27,
    }
}

fn describe(vanilla: &Vanilla, slots: &[Option<Stack>]) -> String {
    let filled: Vec<String> = slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let s = s.as_ref()?;
            Some(format!("{i}*{}*{}", vanilla.items.name(s.item), s.count))
        })
        .collect();
    if filled.is_empty() {
        "-".to_string()
    } else {
        filled.join("+")
    }
}

fn place(text: &str) -> (Pos, Vec<&str>) {
    let mut parts = text.split(',');
    let mut number = || parts.next().unwrap().parse().unwrap();
    let pos = (number(), number(), number());
    (pos, parts.collect())
}

/// Запись слотов блока, как в эталоне: у компостера уровень.
fn seen_at(vanilla: &Vanilla, case: &Case, pos: Pos) -> String {
    match case.levels.get(&pos) {
        Some(level) => format!("level*{level}"),
        None => describe(vanilla, &case.bins[&pos].slots),
    }
}

/// Прогоняет случай и возвращает тики, в которые менялись слоты, в записи эталона.
fn run(vanilla: &Vanilla, head: &str) -> String {
    let number: i64 = head.split(' ').next().unwrap().parse().unwrap();
    let mut case = Case {
        vanilla,
        states: HashMap::new(),
        bins: HashMap::new(),
        levels: HashMap::new(),
        random: LegacyRandom::new(number),
    };
    let mut places = Vec::new();
    for block in head.split(' ').skip(1) {
        let (pos, rest) = place(block);
        let [state, mask, slots] = rest[..] else {
            panic!("блок эталона: {block}");
        };
        case.states.insert(pos, state.parse().unwrap());
        let name = case.name(pos).unwrap().to_string();
        let mut own = vec![None; size(&name)];
        if let Some(level) = slots.strip_prefix("level*") {
            case.levels.insert(pos, level.parse().unwrap());
        }
        for slot in slots
            .split('+')
            .filter(|s| *s != "-" && !s.starts_with("level*"))
        {
            let mut fields = slot.split('*');
            let at: usize = fields.next().unwrap().parse().unwrap();
            let item = vanilla.items.id(fields.next().unwrap()).unwrap();
            let count = fields.next().unwrap().parse().unwrap();
            own[at] = Some(Stack::new(item, count));
        }
        let kind = match name.as_str() {
            "hopper" => Kind::Hopper,
            "crafter" => Kind::Crafter(mask.parse().unwrap()),
            _ => Kind::Plain,
        };
        case.bins.insert(pos, Bin::new(kind, own));
        places.push(pos);
    }
    let mut seen: HashMap<Pos, String> = places
        .iter()
        .map(|&p| (p, seen_at(vanilla, &case, p)))
        .collect();
    let hoppers: Vec<Pos> = places
        .iter()
        .copied()
        .filter(|&p| case.name(p) == Some("hopper"))
        .collect();
    let mut story = String::new();
    for tick_number in 1..=48 {
        for &pos in &hoppers {
            let facing = match case.property(pos, "facing") {
                "north" => (0, 0, -1),
                "south" => (0, 0, 1),
                "west" => (-1, 0, 0),
                "east" => (1, 0, 0),
                _ => DOWN,
            };
            let enabled = case.property(pos, "enabled") == "true";
            let mut bin = case.bins[&pos].clone();
            tick(&mut case, pos, facing, enabled, &mut bin, tick_number);
            case.bins.insert(pos, bin);
        }
        for &pos in &places {
            let now = seen_at(vanilla, &case, pos);
            if seen[&pos] != now {
                let (x, y, z) = pos;
                story.push_str(&format!(" {tick_number}:{x},{y},{z},{now}"));
                seen.insert(pos, now);
            }
        }
    }
    story
}

#[test]
fn hoppers_match_vanilla() {
    let Some(data) = DataDir::vanilla() else {
        return;
    };
    let registries = Registries::load(&data).unwrap();
    let items = Items::load(&data, &registries).unwrap();
    let recipes = Recipes::load(&data, &items, &registries).unwrap();
    let goods = Goods::load(&data, &registries, &items).unwrap();
    let vanilla = Vanilla {
        items,
        recipes,
        goods,
        blocks: BlockRegistry::vanilla(&data).unwrap(),
    };
    let path = std::env::var("HOPPERS").map_or_else(
        |_| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/hopper.txt"),
        std::path::PathBuf::from,
    );
    let golden = std::fs::read_to_string(&path).unwrap();
    let filter = std::env::var("HOPPER_CASE").ok();
    let mut failures = Vec::new();
    let mut checked = 0;
    for line in golden.lines() {
        let (head, ticks) = line.split_once(" |").unwrap();
        let case = head.split(' ').next().unwrap();
        if filter.as_deref().is_some_and(|c| c != case) {
            continue;
        }
        checked += 1;
        let got = run(&vanilla, head);
        if got != ticks {
            failures.push(format!("{head}\n  ваниль:{ticks}\n  сервер:{got}"));
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {} из {checked}:\n{}",
        failures.len(),
        failures[..failures.len().min(6)].join("\n")
    );
}
