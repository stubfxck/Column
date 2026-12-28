//! Схемы редстоуна против ванили (`RedstoneOracle`): те же действия, после каждого те же
//! изменения блоков, те же ждущие тики и те же звуки.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{
    BlockData, BlockEvent, BlockView, Moving, Sound, Toggles, Updates,
};
use column_worldgen::nbt::Tag;
use column_worldgen::random::LegacyRandom;
use column_worldgen::ticks::{self, Ticks};

use super::{Y, vanilla_data};
use crate::placement::update::set_flags;
use crate::placement::{Click, Pos, UP, contents_changed, run_event, step_moving, tick, use_on};

/// Пол и постройки вокруг начала координат.
const REACH: i32 = 4;

struct Sim<'a> {
    data: &'a BlockData,
    blocks: HashMap<Pos, StateId>,
    ticks: Ticks,
    /// Набранные на этот игровой тик и еще не выполненные.
    pending: HashSet<(Pos, u32)>,
    toggles: Toggles,
    comparators: HashMap<Pos, u8>,
    /// Данные контейнеров.
    entities: HashMap<Pos, Arc<Tag>>,
    updates: Updates,
    now: i64,
    /// Ждущие события блоков, без повторов.
    events: Vec<BlockEvent>,
    /// Едущие блоки в порядке появления.
    moving: Vec<(Pos, Moving)>,
    moved: u64,
    /// Идут ли тики мира.
    handling: bool,
    /// Прозвучавшее с прошлого действия.
    heard: Vec<String>,
}

impl<'a> Sim<'a> {
    fn new(data: &'a BlockData) -> Self {
        let stone = data.reg.default_state("minecraft:stone").unwrap();
        let mut blocks = HashMap::new();
        for x in -REACH..=REACH {
            for z in -REACH..=REACH {
                blocks.insert((x, Y - 1, z), stone);
            }
        }
        let mut ticks = Ticks::default();
        for chunk in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            ticks.load(chunk, &[]);
        }
        Sim {
            data,
            blocks,
            ticks,
            pending: HashSet::new(),
            toggles: Toggles::new(),
            comparators: HashMap::new(),
            entities: HashMap::new(),
            updates: Updates::default(),
            now: 0,
            events: Vec::new(),
            moving: Vec::new(),
            moved: 0,
            handling: false,
            heard: Vec::new(),
        }
    }

    /// Один игровой тик: что подошло по времени, выполняется по порядку, потом события блоков и
    /// шаг едущих блоков.
    fn step(&mut self, random: &mut LegacyRandom) {
        self.now += 1;
        self.ticks.set_time(self.now);
        self.handling = true;
        let due = self.ticks.collect(65536, |_| true);
        self.pending = due.iter().copied().collect();
        for (pos, block) in due {
            self.pending.remove(&(pos, block));
            tick(self.data, self, pos, block, random);
        }
        while !self.events.is_empty() {
            let event = self.events.remove(0);
            run_event(self.data, self, event, random);
        }
        self.handling = false;
        let movers: Vec<(Pos, u64)> = self.moving.iter().map(|(p, m)| (*p, m.number)).collect();
        for (pos, number) in movers {
            if self
                .moving
                .iter()
                .any(|(p, m)| *p == pos && m.number == number)
            {
                step_moving(self.data, self, pos, random);
            }
        }
    }

    /// Ждущие тики: позиция, блок, задержка, приоритет.
    fn waiting(&self) -> Vec<(Pos, String, i32, i8)> {
        let mut all: Vec<_> = [(-1, -1), (-1, 0), (0, -1), (0, 0)]
            .iter()
            .flat_map(|&chunk| self.ticks.pack(chunk).unwrap_or_default())
            .map(|t| {
                let name = self.data.reg.block(t.block).name.clone();
                (t.pos, name, t.delay, t.priority)
            })
            .collect();
        all.sort();
        all
    }
}

impl BlockView for Sim<'_> {
    fn data(&self) -> &BlockData {
        self.data
    }

    fn updates(&mut self) -> &mut Updates {
        &mut self.updates
    }

    fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        let state = self.blocks.get(&(x, y, z));
        state.copied().unwrap_or(self.data.air)
    }

    fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        let old = self.get(x, y, z);
        if self.data.reg.block_index_of(old) != self.data.reg.block_index_of(state) {
            self.entities.remove(&(x, y, z));
            self.moving.retain(|(p, _)| *p != (x, y, z));
        }
        self.blocks.insert((x, y, z), state);
        if self.data.reg.name(state) != "minecraft:comparator" {
            self.comparators.remove(&(x, y, z));
        }
        true
    }

    fn light(&self, _x: i32, _y: i32, _z: i32) -> (u8, u8) {
        (15, 15)
    }

    fn has_block_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        self.ticks.has((x, y, z), block)
    }

    fn schedule_block_tick(&mut self, x: i32, y: i32, z: i32, block: u32, delay: i32) {
        self.ticks.schedule((x, y, z), block, delay, ticks::NORMAL);
    }

    fn schedule_fluid_tick(&mut self, _x: i32, _y: i32, _z: i32, _fluid: u32, _delay: i32) {}

    fn schedule_priority_tick(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block: u32,
        delay: i32,
        priority: i8,
    ) {
        self.ticks.schedule((x, y, z), block, delay, priority);
    }

    fn will_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        self.pending.contains(&((x, y, z), block))
    }

    fn sound(&mut self, sound: Sound) {
        self.heard.push(super::described(&sound));
    }

    fn block_event(&mut self, pos: Pos, action: u8, value: u8) {
        let block = self.data.reg.block_index_of(self.get(pos.0, pos.1, pos.2));
        let event = BlockEvent {
            pos,
            block,
            action,
            value,
        };
        if !self.events.contains(&event) {
            self.events.push(event);
        }
    }

    fn moving(&self, x: i32, y: i32, z: i32) -> Option<Moving> {
        let found = self.moving.iter().find(|(p, _)| *p == (x, y, z));
        found.map(|(_, m)| *m)
    }

    fn set_moving(&mut self, x: i32, y: i32, z: i32, moving: Option<Moving>) {
        let at = self.moving.iter().position(|(p, _)| *p == (x, y, z));
        match (at, moving) {
            (Some(i), Some(m)) => {
                let number = self.moving[i].1.number;
                self.moving[i].1 = Moving { number, ..m };
            }
            (Some(i), None) => {
                self.moving.remove(i);
            }
            (None, Some(m)) => {
                self.moved += 1;
                let number = self.moved;
                self.moving.push(((x, y, z), Moving { number, ..m }));
            }
            (None, None) => {}
        }
    }

    fn game_time(&self) -> i64 {
        self.now
    }

    fn handling_tick(&self) -> bool {
        self.handling
    }

    fn torch_history(&mut self) -> Option<(i64, &mut Toggles)> {
        Some((self.now, &mut self.toggles))
    }

    fn entity_data(&self, x: i32, y: i32, z: i32) -> Option<Arc<Tag>> {
        self.entities.get(&(x, y, z)).cloned()
    }

    fn comparator_output(&self, x: i32, y: i32, z: i32) -> u8 {
        self.comparators.get(&(x, y, z)).copied().unwrap_or(0)
    }

    fn set_comparator_output(&mut self, x: i32, y: i32, z: i32, value: u8) {
        self.comparators.insert((x, y, z), value);
    }
}

impl Sim<'_> {
    /// Кладет стопку в ячейку контейнера и сообщает об этом соседям.
    fn fill(&mut self, at: Pos, slot: i32, count: i32, item: &str, random: &mut LegacyRandom) {
        let mut items: Vec<Tag> = self
            .entities
            .get(&at)
            .and_then(|t| t.get("Items").and_then(Tag::as_list))
            .map_or_else(Vec::new, <[Tag]>::to_vec);
        items.retain(|t| t.get("Slot").and_then(Tag::as_int) != Some(slot));
        items.push(Tag::Compound(vec![
            ("Slot".to_string(), Tag::Byte(slot as i8)),
            ("id".to_string(), Tag::String(item.to_string())),
            ("count".to_string(), Tag::Int(count)),
        ]));
        let tag = Tag::Compound(vec![("Items".to_string(), Tag::List(items))]);
        self.entities.insert(at, Arc::new(tag));
        let data = self.data;
        contents_changed(data, self, at, random);
    }
}

fn numbers(text: &str) -> Vec<i32> {
    text.split_whitespace()
        .map(|w| w.parse().unwrap())
        .collect()
}

/// Изменившиеся клетки из строки эталона.
fn cells(text: &str) -> BTreeMap<Pos, StateId> {
    numbers(text)
        .chunks(4)
        .map(|c| ((c[0], c[1], c[2]), c[3] as StateId))
        .collect()
}

fn waiting(text: &str) -> Vec<(Pos, String, i32, i8)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let number = |w: &str| w.parse::<i32>().unwrap();
    let mut all: Vec<_> = words
        .chunks(6)
        .map(|t| {
            let pos = (number(t[0]), number(t[1]), number(t[2]));
            (pos, t[3].to_string(), number(t[4]), number(t[5]) as i8)
        })
        .collect();
    all.sort();
    all
}

#[test]
fn circuits_match_vanilla() {
    let Some((_, data)) = vanilla_data() else {
        return;
    };
    let data = &data;
    data.stack_limits.get_or_init(|| {
        [("stone", 64), ("egg", 16), ("diamond_sword", 1)]
            .map(|(name, limit)| (format!("minecraft:{name}"), limit))
            .into_iter()
            .collect()
    });
    let path = std::env::var("REDSTONE")
        .unwrap_or_else(|_| format!("{}/tests/golden/redstone.txt", env!("CARGO_MANIFEST_DIR")));
    let text = std::fs::read_to_string(path).unwrap();
    let mut failures: Vec<String> = Vec::new();
    let shown = std::env::var("CIRCUIT_SHOW").map_or(3, |v| v.parse().unwrap());
    let (mut cases, mut failed) = (0, 0);
    let mut lines = text.lines().peekable();
    while let Some(head) = lines.next() {
        let case: u64 = head.strip_prefix("c ").unwrap().parse().unwrap();
        cases += 1;
        let mut sim = Sim::new(data);
        let mut seen = sim.blocks.clone();
        let mut random = LegacyRandom::new(case as i64);
        let mut story: Vec<String> = Vec::new();
        let mut broken = false;
        while let Some(line) = lines.next_if(|l| l.starts_with("o ")) {
            if broken {
                continue;
            }
            let mut parts = line[2..].split('|');
            let action = parts.next().unwrap().trim();
            let (kind, rest) = action.split_at(1);
            let (rest, item) = match kind {
                "i" => rest.trim_end().rsplit_once(' ').unwrap(),
                _ => (rest, ""),
            };
            let rest = numbers(rest);
            let at = (rest[0], rest[1], rest[2]);
            match kind {
                "s" => {
                    let flags = rest[3] as u16;
                    let state = rest[4] as StateId;
                    set_flags(data, &mut sim, at, state, flags, &mut random);
                }
                "u" => {
                    let click = Click {
                        pos: at,
                        face: UP,
                        inside: false,
                        cursor: [0.5; 3],
                        yaw: 0.0,
                        pitch: 0.0,
                        sneaking: false,
                        holding: false,
                    };
                    use_on(data, &mut sim, None, &click, |_, _| false, &mut random);
                }
                "i" => sim.fill(at, rest[3], rest[4], item, &mut random),
                _ => sim.step(&mut random),
            }
            let mut got = BTreeMap::new();
            // эталон смотрит только на эту коробку
            let inside = |p: Pos| {
                let span = -REACH - 1..=REACH + 1;
                span.contains(&p.0) && span.contains(&p.2) && (Y - 2..=Y + 4).contains(&p.1)
            };
            for (&pos, &state) in &sim.blocks {
                if inside(pos) && seen.get(&pos).copied().unwrap_or(data.air) != state {
                    got.insert(pos, state);
                }
            }
            seen.extend(got.iter().map(|(&p, &s)| (p, s)));
            let expected = cells(parts.next().unwrap());
            let ticks = waiting(parts.next().unwrap());
            let sounds = parts.next().unwrap().trim();
            let heard = std::mem::take(&mut sim.heard).join(" ");
            let named =
                |cell: (Pos, StateId)| format!("{:?} {}", cell.0, data.reg.format_state(cell.1));
            story.push(match kind {
                "s" => format!("s {}", named((at, rest[4] as StateId))),
                "u" => format!("u {at:?}"),
                "i" => format!("i {at:?} {} {} {item}", rest[3], rest[4]),
                _ => "t".to_string(),
            });
            if got != expected || sim.waiting() != ticks || heard != sounds {
                broken = true;
                failed += 1;
                if failures.len() < shown {
                    let list = |m: &BTreeMap<Pos, StateId>| {
                        m.iter()
                            .map(|(&p, &s)| named((p, s)))
                            .collect::<Vec<_>>()
                            .join("; ")
                    };
                    let built: BTreeMap<Pos, StateId> = seen
                        .iter()
                        .filter(|&(p, &s)| p.1 >= Y && s != data.air)
                        .map(|(&p, &s)| (p, s))
                        .collect();
                    failures.push(format!(
                        "случай {case}, действие {}: {}\n  ваниль: {}\n  сервер: {}\n  тики ванили: {ticks:?}\n  тики сервера: {:?}\n  звуки ванили: {sounds}\n  звуки сервера: {heard}\n  стоит: {}\n  было: {}",
                        story.len(),
                        story.last().unwrap(),
                        list(&expected),
                        list(&got),
                        sim.waiting(),
                        list(&built),
                        story.join("; "),
                    ));
                }
            }
        }
    }
    assert!(cases > 0);
    assert!(
        failed == 0,
        "расхождений {failed} из {cases}:\n{}",
        failures.join("\n")
    );
}
