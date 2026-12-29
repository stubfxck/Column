//! Пчелы и их дома: жильцы улья, мед, полет за нектаром, жало (`Bee`, `BeehiveBlockEntity`,
//! `BeehiveBlock`).

use std::sync::Arc;

use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::super::Game;
use super::super::actions::{HOTBAR, chunk_of_block};
use super::super::furnaces::same;
use super::super::stored::Common;
use super::{Blow, Mob, cell, turn};
use crate::mobs::Kind;
use crate::placement::{self, Pos};

pub(in crate::game) const BEE: &str = "minecraft:bee";
/// Пчел в одном доме не больше.
const ROOM: usize = 3;
/// Столько пчела сидит внутри с нектаром и без него.
const WORK_NECTAR: i32 = 2400;
const WORK_EMPTY: i32 = 600;
/// Ночь по часам пчел.
const NIGHT: std::ops::Range<i64> = 12_542..23_460;
/// Дальше этого пчела свой дом не ищет.
/// Источник звука у мирных существ.
const NEUTRAL_SOURCE: i32 = 6;
const HIVE_REACH: i32 = 20;
const FLOWER_REACH: i32 = 5;
const POLLINATION: i32 = 400;
const CROPS_PER_TRIP: i32 = 10;
/// Поля существа, которые в улье не хранятся.
const LEFT_OUTSIDE: [&str; 23] = [
    "Air",
    "drop_chances",
    "equipment",
    "Brain",
    "CanPickUpLoot",
    "DeathTime",
    "fall_distance",
    "FallFlying",
    "Fire",
    "HurtTime",
    "LeftHanded",
    "Motion",
    "NoGravity",
    "OnGround",
    "PortalCooldown",
    "Pos",
    "Rotation",
    "sleeping_pos",
    "CannotEnterHiveTicks",
    "TicksSincePollination",
    "CropsGrownSincePollination",
    "hive_pos",
    "UUID",
];
/// Поля пчелы, которые сервер пишет сам.
const OWN: [&str; 7] = [
    "HasNectar",
    "HasStung",
    "TicksSincePollination",
    "CannotEnterHiveTicks",
    "CropsGrownSincePollination",
    "hive_pos",
    "flower_pos",
];

/// Память пчелы.
#[derive(Default)]
pub(in crate::game) struct Bee {
    nectar: bool,
    stung: bool,
    since_sting: i32,
    hive: Option<Pos>,
    flower: Option<Pos>,
    /// Сколько тиков без нектара: уставшая летит домой пустой.
    hungry: i32,
    stay_out: i32,
    hive_wait: i32,
    flower_wait: i32,
    pollinating: i32,
    crops: i32,
    anger: i32,
    goal: Option<[f64; 3]>,
    /// Флаги и злость, как их видели игроки.
    shown: (u8, bool),
}

fn pos_tag((x, y, z): Pos) -> Tag {
    Tag::IntArray(vec![x, y, z])
}

fn pos_of(tag: Option<&Tag>) -> Option<Pos> {
    match tag {
        Some(Tag::IntArray(v)) if v.len() == 3 => Some((v[0], v[1], v[2])),
        _ => None,
    }
}

fn center((x, y, z): Pos) -> [f64; 3] {
    [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5]
}

fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

impl Bee {
    pub(super) fn load(record: &Tag) -> Self {
        let number = |name: &str| record.get(name).and_then(Tag::as_int).unwrap_or(0);
        Self {
            nectar: number("HasNectar") != 0,
            stung: number("HasStung") != 0,
            hungry: number("TicksSincePollination"),
            stay_out: number("CannotEnterHiveTicks"),
            crops: number("CropsGrownSincePollination"),
            hive: pos_of(record.get("hive_pos")),
            flower: pos_of(record.get("flower_pos")),
            ..Self::default()
        }
    }

    pub(super) fn save(&self, own: &mut Vec<(&str, Tag)>) {
        own.push(("HasNectar", Tag::Byte(i8::from(self.nectar))));
        own.push(("HasStung", Tag::Byte(i8::from(self.stung))));
        own.push(("TicksSincePollination", Tag::Int(self.hungry)));
        own.push(("CannotEnterHiveTicks", Tag::Int(self.stay_out)));
        own.push(("CropsGrownSincePollination", Tag::Int(self.crops)));
        if let Some(hive) = self.hive {
            own.push(("hive_pos", pos_tag(hive)));
        }
        if let Some(flower) = self.flower {
            own.push(("flower_pos", pos_tag(flower)));
        }
    }

    /// Убирает из прочитанной записи то, что пчела держит у себя.
    pub(super) fn claim(record: &mut Vec<(String, Tag)>) {
        record.retain(|f| !OWN.contains(&f.0.as_str()));
    }

    /// Биты метаданных: жало потеряно и нектар набран.
    fn flags(&self) -> u8 {
        u8::from(self.stung) * 4 + u8::from(self.nectar) * 8
    }

    /// Что сообщить вошедшему в поле зрения.
    pub(super) fn look(&self) -> (u8, bool) {
        (self.flags(), self.anger > 0)
    }

    /// Изменилось ли видимое с прошлого раза.
    pub(super) fn changed(&mut self) -> Option<(Option<u8>, Option<bool>)> {
        let (flags, angry) = self.look();
        let changed = (
            (flags != self.shown.0).then_some(flags),
            (angry != self.shown.1).then_some(angry),
        );
        self.shown = (flags, angry);
        (changed.0.is_some() || changed.1.is_some()).then_some(changed)
    }
}

/// Жилец улья: запись существа и сколько он уже внутри.
struct Resident {
    data: Vec<(String, Tag)>,
    ticks: i32,
    min: i32,
}

/// Улей или гнездо в загруженном чанке.
#[derive(Default)]
pub(in crate::game) struct Hive {
    bees: Vec<Resident>,
    flower: Option<Pos>,
    unsaved: bool,
    /// Данные блока, по которым собран дом: другие значат, что их поменяли извне.
    nbt: Option<Arc<Tag>>,
}

impl Hive {
    fn load(raw: Option<Arc<Tag>>) -> Self {
        let nbt = raw.as_deref();
        let listed = nbt.and_then(|n| n.get("bees")).and_then(Tag::as_list);
        let bees = listed.unwrap_or(&[]).iter().take(ROOM).filter_map(|entry| {
            let Some(Tag::Compound(data)) = entry.get("entity_data") else {
                return None;
            };
            let number = |name: &str| entry.get(name).and_then(Tag::as_int);
            Some(Resident {
                data: data.clone(),
                ticks: number("ticks_in_hive").unwrap_or(0),
                min: number("min_ticks_in_hive").unwrap_or(WORK_EMPTY),
            })
        });
        Self {
            bees: bees.collect(),
            flower: pos_of(nbt.and_then(|n| n.get("flower_pos"))),
            unsaved: false,
            nbt: raw,
        }
    }

    fn list(&self) -> Tag {
        let entry = |bee: &Resident| {
            Tag::Compound(vec![
                ("entity_data".to_string(), Tag::Compound(bee.data.clone())),
                ("ticks_in_hive".to_string(), Tag::Int(bee.ticks)),
                ("min_ticks_in_hive".to_string(), Tag::Int(bee.min)),
            ])
        };
        Tag::List(self.bees.iter().map(entry).collect())
    }
}

/// Почему жильцы выходят.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leave {
    Worked,
    Emergency,
}

impl Game<'_> {
    fn hive_block(&self, pos: Pos) -> bool {
        placement::kind(&self.shared.world.blocks, self.block(pos)) == "beehive"
    }

    /// Ульи загруженного чанка: перебираются только данные блоков.
    pub(in crate::game) fn wake_hives(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if self.hive_block(pos) {
                self.hives.insert(pos, Hive::load(Some(nbt.clone())));
            }
        }
    }

    /// Блок на месте сменился: дом появился или пропал вместе со стенами.
    pub(in crate::game) fn note_hive(&mut self, pos: Pos, hive: bool) {
        if hive {
            self.hives.entry(pos).or_default();
            return;
        }
        let Some(gone) = self.hives.remove(&pos) else {
            return;
        };
        for bee in gone.bees {
            self.let_out(pos, None, bee);
        }
    }

    /// Подхватывает данные блока, записанные командой или вместе с постройкой.
    fn sync_hive(&mut self, pos: Pos) {
        let Some(nbt) = self.block_entity_at(pos) else {
            return;
        };
        if let Some(hive) = self.hives.get_mut(&pos)
            && !same(&hive.nbt, &nbt)
        {
            *hive = Hive::load(nbt);
        }
    }

    /// Пчелам пора по домам: ночь или дождь.
    fn bees_stay_in(&self) -> bool {
        self.dimension.id == "minecraft:overworld"
            && (NIGHT.contains(&self.day_time().rem_euclid(24_000)) || self.weather.raining())
    }

    fn near_fire(&self, (x, y, z): Pos) -> bool {
        let data = &self.shared.world.blocks;
        (-1..=1).any(|dx| {
            (-1..=1).any(|dy| {
                (-1..=1).any(|dz| placement::is_fire(data, self.block((x + dx, y + dy, z + dz))))
            })
        })
    }

    /// Дымит ли под ульем костер (`CampfireBlock.isSmokeyPos`).
    pub(in crate::game) fn smoked(&self, (x, y, z): Pos) -> bool {
        let data = &self.shared.world.blocks;
        let lit = |pos: Pos| {
            let state = self.block(pos);
            placement::kind(data, state) == "campfire"
                && data.reg.property(state, "lit") == Some("true")
        };
        for down in 1..=5 {
            let at = (x, y - down, z);
            if lit(at) {
                return true;
            }
            if !data.collision.boxes(self.block(at), at).is_empty() {
                return lit((x, y - down - 1, z));
            }
        }
        false
    }

    /// Выпускает одного жильца перед летком; `None`, если выйти некуда.
    fn let_out(&mut self, pos: Pos, front: Option<Pos>, bee: Resident) -> Option<i32> {
        let shared = self.shared;
        let kind = shared.kinds.find(BEE)?;
        let look = shared.kinds.get(kind);
        let mut position = center(pos);
        if let Some(front) = front {
            let step = 0.55 + look.width / 2.0;
            position[0] += step * f64::from(front.0 - pos.0);
            position[2] += step * f64::from(front.2 - pos.2);
        }
        position[1] -= look.height / 2.0;
        let common = Common {
            uuid: self.new_uuid(),
            position,
            velocity: [0.0; 3],
            on_ground: false,
        };
        let mut record = common.write(BEE, Vec::new());
        if let Tag::Compound(fields) = &mut record {
            for (key, value) in bee.data {
                if !matches!(key.as_str(), "id" | "Pos" | "UUID" | "Motion") {
                    fields.retain(|f| f.0 != key);
                    fields.push((key, value));
                }
            }
        }
        let mut mob = Mob::load(&record, kind, look, shared)?;
        // дома детеныш растет, а охота к паре проходит
        if mob.growth < 0 {
            mob.growth = (mob.growth + bee.ticks).min(0);
        }
        mob.love = (mob.love - bee.ticks).max(0);
        if let Some(memory) = mob.bee.as_deref_mut() {
            memory.hive = Some(pos);
        }
        let id = shared.entity_id();
        self.mobs.insert(id, mob);
        self.block_sound(pos, "minecraft:block.beehive.exit");
        Some(id)
    }

    /// Выпускает тех, кому пора, и при пожаре всех.
    fn release_bees(&mut self, pos: Pos, leave: Leave, service: &ChunkService) -> Vec<i32> {
        self.sync_hive(pos);
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let (dx, dz) = match data.reg.property(state, "facing") {
            Some("north") => (0, -1),
            Some("south") => (0, 1),
            Some("west") => (-1, 0),
            _ => (1, 0),
        };
        let front = (pos.0 + dx, pos.1, pos.2 + dz);
        let blocked = !data.collision.boxes(self.block(front), front).is_empty();
        let emergency = leave == Leave::Emergency;
        if !emergency && (blocked || self.bees_stay_in()) {
            return Vec::new();
        }
        let Some(hive) = self.hives.get_mut(&pos) else {
            return Vec::new();
        };
        let (out, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut hive.bees)
            .into_iter()
            .partition(|b| emergency || b.ticks > b.min);
        hive.bees = stay;
        let flower = hive.flower;
        if out.is_empty() {
            return Vec::new();
        }
        let mut freed = Vec::new();
        let mut honey = 0;
        for bee in out {
            let nectar = bee
                .data
                .iter()
                .any(|f| f.0 == "HasNectar" && f.1.as_int().is_some_and(|v| v != 0));
            let Some(id) = self.let_out(pos, (!blocked).then_some(front), bee) else {
                continue;
            };
            freed.push(id);
            let delivered = nectar && !emergency;
            if delivered {
                honey += if self.random.next_int_bounded(100) == 0 {
                    2
                } else {
                    1
                };
            }
            if let Some(memory) = self.mobs.get_mut(&id).and_then(|m| m.bee.as_deref_mut()) {
                if delivered {
                    memory.nectar = false;
                    memory.hungry = 0;
                    memory.crops = 0;
                }
                if memory.flower.is_none() && self.random.next_float() < 0.9 {
                    memory.flower = flower;
                }
            }
        }
        if honey > 0 {
            let reg = &self.shared.world.blocks.reg;
            let level: u8 = reg
                .property(state, "honey_level")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let full = (level + honey).min(5).to_string();
            let filled = reg.with_property(state, "honey_level", &full);
            if let Some(filled) = filled.filter(|_| level < 5) {
                self.set_block(pos, filled, service);
            }
        }
        self.save_hive(pos, service);
        freed
    }

    fn save_hive(&mut self, pos: Pos, service: &ChunkService) {
        let Some(hive) = self.hives.get_mut(&pos) else {
            return;
        };
        hive.unsaved = false;
        let bees = hive.list();
        let flower = hive.flower.map(pos_tag);
        let mut written = None;
        let result = service.edit(chunk_of_block(pos), |view| {
            let mut fields = match view.block_entity(pos).as_deref() {
                Some(Tag::Compound(fields)) => fields.clone(),
                _ => Vec::new(),
            };
            fields.retain(|f| f.0 != "bees" && f.0 != "flower_pos");
            fields.push(("bees".to_string(), bees));
            if let Some(flower) = flower {
                fields.push(("flower_pos".to_string(), flower));
            }
            let nbt = Arc::new(Tag::Compound(fields));
            written = Some(nbt.clone());
            view.set_block_entity(pos, nbt);
        });
        if let Some(((), edited)) = result {
            if let Some(hive) = self.hives.get_mut(&pos) {
                hive.nbt = written;
            }
            self.publish(edited);
        }
    }

    /// Дописывает в чанки отсчеты жильцов; выгружаемые дома забываются.
    pub(in crate::game) fn flush_hives(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let gone = |pos: &Pos| chunks.is_none_or(|c| c.contains(&chunk_of_block(*pos)));
        let stale: Vec<Pos> = self
            .hives
            .iter()
            .filter(|(pos, hive)| hive.unsaved && gone(pos))
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            if self.hive_block(pos) {
                self.save_hive(pos, service);
            }
        }
        if let Some(chunks) = chunks {
            self.hives
                .retain(|pos, _| !chunks.contains(&chunk_of_block(*pos)));
        }
    }

    pub(in crate::game) fn tick_hives(&mut self, service: &ChunkService) {
        let mut due = Vec::new();
        let mut occupied = Vec::new();
        let known: Vec<Pos> = self.hives.keys().copied().collect();
        for pos in known {
            self.sync_hive(pos);
        }
        for (&pos, hive) in &mut self.hives {
            if hive.bees.is_empty() {
                continue;
            }
            for bee in &mut hive.bees {
                bee.ticks += 1;
            }
            hive.unsaved = true;
            if hive.bees.iter().any(|b| b.ticks > b.min) {
                due.push(pos);
            }
            occupied.push(pos);
        }
        due.sort_unstable();
        for pos in due {
            if self.hive_block(pos) {
                self.release_bees(pos, Leave::Worked, service);
            }
        }
        occupied.sort_unstable();
        for pos in occupied {
            // огонь рядом проверяется раз в секунду
            if self.game_time % 20 == 0 && self.hive_block(pos) && self.near_fire(pos) {
                self.release_bees(pos, Leave::Emergency, service);
            }
            if self.random.next_double() < 0.005 {
                self.block_sound(pos, "minecraft:block.beehive.work");
            }
        }
    }

    /// Грабеж без дыма: жильцы вылетают и бросаются на обидчика.
    pub(in crate::game) fn rob_hive(&mut self, pos: Pos, thief: u64, service: &ChunkService) {
        let freed = self.release_bees(pos, Leave::Emergency, service);
        let near = self
            .players
            .get(&thief)
            .is_some_and(|p| apart(p.position, center(pos)) <= 4.5);
        if freed.is_empty() {
            return;
        }
        if near {
            for id in freed {
                self.enrage(id, thief);
            }
        }
        self.anger_bees(center(pos), thief);
    }

    /// Дом сломан без шелкового касания: все вокруг бросаются на ломавшего.
    pub(in crate::game) fn avenge_hive(&mut self, pos: Pos, player: u64) {
        self.anger_bees(center(pos), player);
    }

    pub(in crate::game) fn silk_touched(&self, player: u64) -> bool {
        self.players.get(&player).is_some_and(|p| {
            let held = p.inventory[HOTBAR + p.held].as_ref();
            held.is_some_and(|s| self.level_of(s, "silk_touch") > 0)
        })
    }

    /// Пчела запоминает обидчика на двадцать-сорок секунд.
    fn enrage(&mut self, id: i32, player: u64) {
        if self.prey(player).is_none() {
            return;
        }
        let anger = 400 + self.random.next_int_bounded(381);
        if let Some(mob) = self.mobs.get_mut(&id)
            && let Some(bee) = mob.bee.as_deref_mut()
            && !bee.stung
        {
            bee.anger = anger;
            mob.brain.target = Some(player);
        }
    }

    /// Ударенная игроком злится сама и зовет соседок.
    pub(super) fn provoke_bee(&mut self, mob: &mut Mob, player: u64) {
        if self.prey(player).is_none() {
            return;
        }
        let anger = 400 + self.random.next_int_bounded(381);
        if let Some(bee) = mob.bee.as_deref_mut()
            && !bee.stung
        {
            bee.anger = anger;
            mob.brain.target = Some(player);
        }
        self.anger_bees(mob.position, player);
    }

    /// Соседки вступаются.
    pub(in crate::game) fn anger_bees(&mut self, at: [f64; 3], player: u64) {
        let low = [at[0] - 8.0, at[1] - 6.0, at[2] - 8.0];
        let high = [at[0] + 8.0, at[1] + 6.0, at[2] + 8.0];
        for id in self.mobs_around(low, high) {
            self.enrage(id, player);
        }
    }

    /// Ближайший дом со свободным местом.
    fn find_hive(&self, at: Pos) -> Option<Pos> {
        self.hives
            .iter()
            .filter(|(pos, hive)| {
                let reach = [pos.0 - at.0, pos.1 - at.1, pos.2 - at.2];
                hive.bees.len() < ROOM && reach.iter().all(|d| d.abs() <= HIVE_REACH)
            })
            .map(|(&pos, _)| pos)
            .min_by_key(|p| {
                let far = (p.0 - at.0).pow(2) + (p.1 - at.1).pow(2) + (p.2 - at.2).pow(2);
                (far, *p)
            })
    }

    /// Цветет ли блок для пчелы.
    fn attracts(&self, pos: Pos) -> bool {
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        placement::tagged(data, "minecraft:bee_attractive", state)
            && data.reg.property(state, "waterlogged") != Some("true")
            && (data.reg.name(state) != "minecraft:sunflower"
                || data.reg.property(state, "half") == Some("upper"))
    }

    /// Обходит малый куб вокруг пчелы, не чаще раза в секунду-три.
    fn find_flower(&self, (x, y, z): Pos) -> Option<Pos> {
        let mut best: Option<(i32, Pos)> = None;
        for dx in -FLOWER_REACH..=FLOWER_REACH {
            for dy in -FLOWER_REACH..=FLOWER_REACH {
                for dz in -FLOWER_REACH..=FLOWER_REACH {
                    let far = dx.abs() + dy.abs() + dz.abs();
                    let pos = (x + dx, y + dy, z + dz);
                    if best.is_none_or(|b| far < b.0) && self.attracts(pos) {
                        best = Some((far, pos));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    /// `BeeGrowCropGoal`: груженная нектаром подгоняет растения под собой.
    fn pollinate_below(&mut self, at: Pos, service: &ChunkService) -> bool {
        let shared = self.shared;
        let reg = &shared.world.blocks.reg;
        for down in 1..=2 {
            let pos = (at.0, at.1 - down, at.2);
            let state = self.block(pos);
            let name = reg.name(state);
            let ages = matches!(
                name,
                "minecraft:wheat"
                    | "minecraft:carrots"
                    | "minecraft:potatoes"
                    | "minecraft:beetroots"
                    | "minecraft:torchflower_crop"
                    | "minecraft:pumpkin_stem"
                    | "minecraft:melon_stem"
                    | "minecraft:sweet_berry_bush"
            );
            let grown = if ages {
                let age: u8 = reg
                    .property(state, "age")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                reg.with_property(state, "age", &(age + 1).to_string())
            } else if name.starts_with("minecraft:cave_vines")
                && reg.property(state, "berries") == Some("false")
            {
                reg.with_property(state, "berries", "true")
            } else {
                None
            };
            if let Some(grown) = grown {
                self.set_block(pos, grown, service);
                return true;
            }
        }
        false
    }

    /// Заботы пчелы; `false`, если она ушла домой и в мире ее больше нет.
    pub(super) fn bee_habits(&mut self, id: i32, mob: &mut Mob, service: &ChunkService) -> bool {
        let Some(mut bee) = mob.bee.take() else {
            return true;
        };
        let stays = self.bee_day(id, mob, &mut bee, service);
        mob.bee = Some(bee);
        stays
    }

    fn bee_day(&mut self, id: i32, mob: &mut Mob, bee: &mut Bee, service: &ChunkService) -> bool {
        bee.stay_out = (bee.stay_out - 1).max(0);
        bee.hive_wait = (bee.hive_wait - 1).max(0);
        bee.flower_wait = (bee.flower_wait - 1).max(0);
        if bee.anger > 0 {
            bee.anger -= 1;
            if bee.anger == 0 || mob.brain.target.is_none_or(|p| self.prey(p).is_none()) {
                bee.anger = 0;
                mob.brain.target = None;
            }
        }
        if bee.stung {
            // ужалившая гибнет в течение минуты
            bee.since_sting += 1;
            let bound = (1200 - bee.since_sting).clamp(1, 1200);
            if bee.since_sting % 5 == 0 && self.random.next_int_bounded(bound) == 0 {
                let blow = Blow {
                    player: None,
                    from: None,
                    kind: None,
                };
                let all = mob.health;
                self.harm_mob(id, mob, all, blow, true, service);
                return true;
            }
        }
        if !bee.nectar {
            bee.hungry += 1;
        }
        if bee.hive.is_some_and(|h| !self.hives.contains_key(&h)) {
            bee.hive = None;
        }
        let at = cell(mob.position);
        let homeward = bee.stay_out == 0
            && bee.pollinating == 0
            && !bee.stung
            && bee.anger == 0
            && (bee.nectar || bee.hungry > 3600 || self.bees_stay_in());
        if homeward {
            if bee.hive.is_none() && bee.hive_wait == 0 {
                bee.hive = self.find_hive(at);
                bee.hive_wait = 200;
            }
            if let Some(home) = bee.hive
                && apart(mob.position, center(home)) < 2.0
                && !self.near_fire(home)
            {
                if self.hives.get(&home).is_some_and(|h| h.bees.len() < ROOM) {
                    self.move_in(mob, bee, home, service);
                    return false;
                }
                bee.hive = None;
                bee.hive_wait = 200;
            }
        }
        if bee.nectar && bee.crops < CROPS_PER_TRIP && self.random.next_int_bounded(30) == 0 {
            bee.crops += i32::from(self.pollinate_below(at, service));
        }
        true
    }

    /// Пчела забирается в дом вместе со всем, что при ней.
    fn move_in(&mut self, mob: &Mob, bee: &mut Bee, home: Pos, service: &ChunkService) {
        let shared = self.shared;
        let kind = shared.kinds.get(mob.kind);
        let mut record = mob.save(kind, shared, self.dimension.id);
        let mut own = Vec::new();
        bee.save(&mut own);
        if let Tag::Compound(fields) = &mut record {
            // память сейчас не при существе, дописываем сами
            fields.extend(own.into_iter().map(|(k, v)| (k.to_string(), v)));
            fields.retain(|f| !LEFT_OUTSIDE.contains(&f.0.as_str()));
        }
        let Tag::Compound(data) = record else {
            return;
        };
        self.sync_hive(home);
        let flower = bee.flower;
        let coin = self.random.next_int_bounded(2) == 0;
        let Some(hive) = self.hives.get_mut(&home) else {
            return;
        };
        hive.bees.push(Resident {
            data,
            ticks: 0,
            min: if bee.nectar { WORK_NECTAR } else { WORK_EMPTY },
        });
        if flower.is_some() && (hive.flower.is_none() || coin) {
            hive.flower = flower;
        }
        self.block_sound(home, "minecraft:block.beehive.enter");
        self.save_hive(home, service);
    }

    /// Полет: к обидчику, к дому, к цветку или просто по округе.
    pub(super) fn buzz(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) {
        let Some(mut bee) = mob.bee.take() else {
            return;
        };
        let at = mob.position;
        let prey = mob
            .brain
            .target
            .filter(|_| bee.anger > 0 && !bee.stung)
            .and_then(|player| Some((player, self.prey(player)?)));
        let homeward = bee.stay_out == 0
            && bee.pollinating == 0
            && !bee.stung
            && (bee.nectar || bee.hungry > 3600 || self.bees_stay_in());
        let mut pace = 0.15;
        let goal = if let Some((player, place)) = prey {
            let aim = [place[0], place[1] + 1.0, place[2]];
            if apart(at, aim) < 1.3 {
                self.bite(id, mob, kind, player, service);
                self.sound_from(
                    at,
                    "minecraft:entity.bee.sting",
                    NEUTRAL_SOURCE,
                    1.0,
                    1.0,
                    None,
                );
                bee.stung = true;
                bee.anger = 0;
                mob.brain.target = None;
            }
            pace = 0.25;
            Some(aim)
        } else if homeward && let Some(home) = bee.hive {
            Some(center(home))
        } else if !bee.nectar && !bee.stung && !self.bees_stay_in() {
            if bee.flower.is_none() && bee.flower_wait == 0 {
                bee.flower = self.find_flower(cell(at));
                bee.flower_wait = 20 + self.random.next_int_bounded(41);
            }
            if bee.flower.is_some_and(|f| !self.attracts(f)) {
                bee.flower = None;
                bee.pollinating = 0;
            }
            bee.flower.map(|flower| {
                let over = center(flower);
                let over = [over[0], over[1] + 0.2, over[2]];
                if apart(at, over) < 1.0 {
                    bee.pollinating += 1;
                    if bee.pollinating % 40 == 1 {
                        self.sound_from(
                            at,
                            "minecraft:entity.bee.pollinate",
                            NEUTRAL_SOURCE,
                            1.0,
                            1.0,
                            None,
                        );
                    }
                    if bee.pollinating > POLLINATION {
                        bee.nectar = true;
                        bee.pollinating = 0;
                        bee.hungry = 0;
                    }
                }
                over
            })
        } else {
            None
        };
        let goal = goal.unwrap_or_else(|| {
            let stale = bee.goal.is_none_or(|g| apart(g, at) < 0.7)
                || self.random.next_int_bounded(100) == 0;
            if stale {
                let home = bee.hive.map(center).filter(|h| apart(*h, at) > 16.0);
                let from = home.unwrap_or(at);
                let mut spread = |wide: f64| (self.random.next_double() * 2.0 - 1.0) * wide;
                bee.goal = Some([
                    from[0] + spread(5.0),
                    from[1] + spread(2.0),
                    from[2] + spread(5.0),
                ]);
            }
            bee.goal.unwrap_or(at)
        });
        let way: [f64; 3] = std::array::from_fn(|a| goal[a] - at[a]);
        let length = way.iter().map(|v| v * v).sum::<f64>().sqrt();
        for (speed, way) in mob.velocity.iter_mut().zip(way) {
            let wanted = if length > 0.3 {
                way / length * pace
            } else {
                0.0
            };
            *speed = *speed * 0.6 + wanted * 0.4;
        }
        let (min, max) = mob.bounds(kind);
        let moved = self.collide(min, max, mob.velocity);
        // в стену уперлась: облетает поверху
        if moved[0] != mob.velocity[0] || moved[2] != mob.velocity[2] {
            mob.velocity[1] = 0.12;
        }
        for (place, step) in mob.position.iter_mut().zip(moved) {
            *place += step;
        }
        if moved[0].hypot(moved[2]) > 0.01 {
            let heading = (moved[2].atan2(moved[0]).to_degrees() - 90.0) as f32;
            mob.yaw = turn(mob.yaw, heading, 30.0);
            mob.head = mob.yaw;
        }
        mob.on_ground = false;
        mob.fall = 0.0;
        mob.stride = moved;
        mob.bee = Some(bee);
    }
}
