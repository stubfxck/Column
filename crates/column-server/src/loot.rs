//! Таблицы добычи (`LootTable`): сундуки и раздатчики построек и то, что оставляют разрушенные
//! миром блоки. Броски случайных чисел те же и в том же порядке, что у ванили, поэтому по зерну
//! выходит то же.
//!
//! Разобраны записи и функции, которые встречаются в этих таблицах; незнакомая ошибка при загрузке.
//! Карты кладов пока остаются чистыми: поиска построек на сервере нет, компоненты из блока-сущности
//! в предмет не переносятся.

mod trades;

pub use trades::{Deal, Price};

use crate::sequences::Sequences;
use crate::items::{Items, Stack};
use crate::maps::{Exploration, Explore, KINDS, kind_of};
use crate::registries::Registries;
use column_protocol::item::Patch;
use column_protocol::wire::Writer;
use column_worldgen::blocks::StateId;
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::features::level::BlockData;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use column_worldgen::random::{LegacyRandom, Random};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;

enum Number {
    Constant(f32),
    Uniform(Box<Number>, Box<Number>),
    /// Число удач из `n` попыток с вероятностью `p`.
    Binomial(Box<Number>, Box<Number>),
    Sum(Vec<Number>),
}

/// Требуемые значения свойств блока.
type Properties = Vec<(String, String)>;

enum Condition {
    RandomChance(Number),
    /// Биом в месте сундука.
    Biome(Vec<String>),
    /// Разрушенный блок и его свойства.
    State(String, Properties),
    /// Блок на столько клеток выше разрушенного и его свойства.
    Neighbor(i32, Vec<String>, Properties),
    /// Шанс по уровню зачарования инструмента.
    TableBonus(String, Vec<f32>),
    Not(Box<Condition>),
    Any(Vec<Condition>),
    All(Vec<Condition>),
    /// Инструмент из перечня (пустой перечень это любой) с зачарованиями не ниже заданных.
    MatchTool(Vec<i32>, Vec<(String, i32)>),
    /// Блок сломала сущность.
    HasEntity,
    /// Блок уцелел при взрыве; без взрыва всегда.
    SurvivesExplosion,
    /// Убил игрок.
    KilledByPlayer,
    /// Шанс по уровню чар убившего: зачарование, шанс без него, с первым уровнем и прибавка.
    EnchantedChance(String, f32, f32, f32),
    /// Что должно быть верно про убитое существо и оружие убившего.
    Creature(Creature),
    /// Поплавок в открытой воде или нет.
    OpenWater(bool),
}

/// Условие `entity_properties` в таблицах существ. Всадников, рейдеров и размеров кубов пока
/// нет, поэтому требующее их условие ложно.
#[derive(Default)]
struct Creature {
    on_fire: Option<bool>,
    baby: Option<bool>,
    color: Option<String>,
    sheared: Option<bool>,
    /// Наименьший и наибольший размер куба.
    size: Option<(i32, i32)>,
    /// Зачарования, одно из которых должно быть на оружии убившего.
    weapon: Vec<String>,
    never: bool,
}

/// Убитое существо: от этого зависит его добыча.
#[derive(Default)]
pub struct Slain {
    pub on_fire: bool,
    pub by_player: bool,
    /// Зачарования оружия убившего.
    pub enchantments: Vec<(String, i32)>,
    /// Цвет шерсти и острижена ли она.
    pub color: Option<&'static str>,
    pub sheared: bool,
    /// Размер слизня или магмового куба, у прочих единица.
    pub size: i32,
}

impl Slain {
    fn level(&self, enchantment: &str) -> i32 {
        let mut found = self.enchantments.iter();
        found.find(|e| e.0 == enchantment).map_or(0, |e| e.1)
    }

    fn fits(&self, wanted: &Creature) -> bool {
        !wanted.never
            && wanted.on_fire.is_none_or(|v| v == self.on_fire)
            // детенышей пока нет
            && wanted.baby.is_none_or(|v| !v)
            && wanted.color.as_deref().is_none_or(|v| Some(v) == self.color)
            && wanted.sheared.is_none_or(|v| v == self.sheared)
            && wanted.size.is_none_or(|(min, max)| (min..=max).contains(&self.size))
            && (wanted.weapon.is_empty()
                || wanted.weapon.iter().any(|name| self.level(name) > 0))
    }
}

/// Как удача увеличивает число.
enum Bonus {
    Ore,
    Uniform(i32),
    Binomial(i32, f32),
}

enum Change {
    SetCount(Number, bool),
    SetDamage(Number, bool),
    /// Варианты в порядке тега или реестра и проверка на совместимость с предметом.
    EnchantRandomly(Vec<usize>, bool, bool),
    EnchantWithLevels(Number, Vec<usize>, bool),
    /// Функции сделок: отбросить товар, потребовать итог, покрасить кожу, дать зелье.
    Discard,
    Require(trades::Need),
    Explore(Exploration),
    SetRandomDyes(Number),
    SetRandomPotion(Vec<String>),
    SetEnchantments(Vec<(usize, Number)>, bool),
    SetPotion(String),
    SetStewEffect(Vec<(String, Number)>),
    SetInstrument(Vec<String>),
    SetName(&'static str, Tag),
    SetOminousAmplifier(Number),
    ApplyBonus(String, Bonus),
    Limit(Option<Number>, Option<Number>),
    /// Свойства блока переходят в компонент `block_state`.
    CopyState(Vec<String>),
    /// Взрыв отнимает часть вещей.
    ExplosionDecay,
    /// Прибавка за каждый уровень чар убившего и предел числа.
    EnchantedCount(String, Number, i32),
    /// Выпадает уже пожаренным.
    Smelt,
    /// Не меняет предмет: карта без поиска построек и блок-сущность, которой нет.
    CopyComponents(Vec<String>),
    Nothing,
}

struct Function {
    conditions: Vec<Condition>,
    change: Change,
}

enum Kind {
    Item(i32),
    Empty,
    Table(String),
    Inline(Box<Table>),
    /// Первый подходящий из вариантов.
    Alternatives(Vec<Entry>),
}

struct Entry {
    weight: i32,
    /// Прибавка к весу за единицу удачи.
    quality: i32,
    conditions: Vec<Condition>,
    functions: Vec<Function>,
    kind: Kind,
}

struct Pool {
    rolls: Number,
    bonus_rolls: Number,
    conditions: Vec<Condition>,
    functions: Vec<Function>,
    entries: Vec<Entry>,
}

struct Table {
    pools: Vec<Pool>,
    functions: Vec<Function>,
    /// Имя последовательности случайных чисел мира (`random_sequence`).
    sequence: Option<String>,
}

struct Enchantment {
    name: String,
    weight: i32,
    max_level: i32,
    /// Основание и прибавка за уровень.
    min_cost: (i32, i32),
    max_cost: (i32, i32),
    supported: HashSet<i32>,
    primary: Option<HashSet<i32>>,
    exclusive: Vec<usize>,
    /// Надбавка к цене на наковальне за уровень.
    anvil_cost: i32,
    curse: bool,
}

/// То, что о чарах нужно точилу и наковальне.
pub struct Known<'a> {
    pub name: &'a str,
    pub max_level: i32,
    pub anvil_cost: i32,
    pub curse: bool,
    min_cost: (i32, i32),
    supported: &'a HashSet<i32>,
}

impl Known<'_> {
    /// Наименьшая цена этого уровня на столе зачарований (`getMinCost`).
    pub fn min_cost(&self, level: i32) -> i32 {
        self.min_cost.0 + self.min_cost.1 * (level - 1)
    }

    pub fn supports(&self, item: i32) -> bool {
        self.supported.contains(&item)
    }
}

/// Что добыче нужно знать о предмете сверх наибольшей стопки.
#[derive(Default)]
struct ItemInfo {
    max_damage: Option<i32>,
    /// Наибольшая стопка.
    stack: i32,
    enchantability: Option<i32>,
    instrument: Option<String>,
    amplifier: Option<i32>,
    /// Свойства блока, с которыми предмет существует изначально.
    state: Vec<(String, String)>,
}

/// Номера типов компонентов, которые ставит добыча.
struct Types {
    damage: i32,
    enchantments: i32,
    stored_enchantments: i32,
    potion_contents: i32,
    stew_effects: i32,
    instrument: i32,
    item_name: i32,
    custom_name: i32,
    amplifier: i32,
    block_state: i32,
    dyed_color: i32,
    map_id: i32,
    map_decorations: i32,
    map_color: i32,
}

pub struct Loot {
    tables: FxHashMap<String, Table>,
    /// В порядке номеров сети.
    enchantments: Vec<Enchantment>,
    /// Чары, которые дает стол зачарований, в порядке тега `in_enchanting_table`.
    table_options: Vec<usize>,
    info: Vec<ItemInfo>,
    types: Types,
    potions: FxHashMap<String, i32>,
    effects: FxHashMap<String, i32>,
    instruments: FxHashMap<String, i32>,
    book: i32,
    enchanted_book: i32,
    stew: i32,
    /// Пустая и заполненная карты.
    empty_map: i32,
    filled_map: i32,
    trade_sets: FxHashMap<String, trades::TradeSet>,
    /// Таблица блока по его имени.
    block_tables: FxHashMap<String, String>,
    /// Последовательности случайных чисел мира по именам.
    sequences: Sequences,
}

/// Предмет, пока над ним работают функции.
#[derive(Clone)]
struct Draft {
    item: i32,
    count: i32,
    damage: i32,
    /// Номер зачарования и уровень.
    enchantments: Vec<(usize, i32)>,
    potion: Option<String>,
    /// Эффект и длительность.
    effects: Vec<(String, i32)>,
    instrument: Option<String>,
    names: Vec<(&'static str, Tag)>,
    amplifier: Option<i32>,
    /// Свойства блока, унесенные предметом.
    state: Vec<(String, String)>,
    /// Компоненты, которые предмет берет из данных блока.
    copied: Vec<String>,
    smelt: bool,
    /// Цвет кожи.
    dyed: Option<i32>,
    /// Идет составление сделки и надбавка к ее цене за чары.
    priced: bool,
    surcharge: i32,
    chart: Option<Chart>,
}

impl Draft {
    fn new(item: i32) -> Self {
        Self {
            item,
            count: 1,
            damage: 0,
            enchantments: Vec::new(),
            potion: None,
            effects: Vec::new(),
            instrument: None,
            names: Vec::new(),
            amplifier: None,
            state: Vec::new(),
            copied: Vec::new(),
            smelt: false,
            dyed: None,
            priced: false,
            surcharge: 0,
            chart: None,
        }
    }
}

/// Разрушенный блок, его соседи сверху и снизу и чем его сломал игрок.
pub struct Broken<'a> {
    pub data: &'a BlockData,
    pub state: StateId,
    pub above: StateId,
    pub below: StateId,
    /// Нет, если блок сломал сам мир.
    pub by: Option<&'a Held>,
    /// Радиус взрыва, если он отнимает часть добычи.
    pub explosion: Option<f32>,
    /// Данные блока: с них предмет берет имя, содержимое и прочее.
    pub nbt: Option<&'a Tag>,
}

/// Предмет в руке игрока и зачарования на нем.
#[derive(Default)]
pub struct Held {
    /// Нет, если рука пуста.
    pub item: Option<i32>,
    pub enchantments: Vec<(String, i32)>,
}

impl Broken<'_> {
    fn level(&self, enchantment: &str) -> i32 {
        let held = self.by.map_or(&[][..], |held| &held.enchantments);
        held.iter().find(|e| e.0 == enchantment).map_or(0, |e| e.1)
    }
}

/// Что известно о месте и участниках, когда таблицу разыгрывает команда.
pub struct Scene<'a> {
    pub biome: &'a str,
    /// Поплавок в открытой воде; нет, если разыгрывается не рыбалка.
    pub open_water: Option<bool>,
    pub slain: Option<&'a Slain>,
}

/// Случайные числа и место, с которыми разыгрывается таблица.
struct Context<'a, R> {
    random: &'a mut R,
    /// Удача и открытая ли вода у поплавка.
    luck: f32,
    open_water: Option<bool>,
    biome: Option<&'a str>,
    broken: Option<&'a Broken<'a>>,
    slain: Option<&'a Slain>,
    explore: Option<&'a Explore<'a>>,
}

/// Карта клада у добычи: номер и метка.
#[derive(Clone, Copy)]
struct Chart {
    map: i32,
    x: i32,
    z: i32,
    decoration: usize,
}

/// `Mth.nextInt`.
fn next_between(random: &mut impl Random, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        random.next_int_bounded(max - min + 1) + min
    }
}

/// Стопки больше положенной режутся на части (`createStackSplitter`).
fn split(items: &Items, produced: Vec<Draft>) -> Vec<Draft> {
    let mut drafts = Vec::new();
    for draft in produced {
        let max = items.max_stack(&Stack::new(draft.item, 1));
        if draft.count < max {
            drafts.push(draft);
        } else {
            let mut count = draft.count;
            while count > 0 {
                let mut part = draft.clone();
                part.count = max.min(count);
                count -= part.count;
                drafts.push(part);
            }
        }
    }
    drafts
}

/// `Math.round(float)`.
fn round(value: f32) -> i32 {
    (f64::from(value) + 0.5).floor() as i32
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut impl Random) {
    for i in (2..=list.len()).rev() {
        let to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, to);
    }
}

impl Number {
    fn int(&self, random: &mut impl Random) -> i32 {
        match self {
            Self::Binomial(tries, chance) => {
                let tries = tries.int(random);
                let chance = chance.float(random);
                (0..tries).filter(|_| random.next_float() < chance).count() as i32
            }
            Self::Constant(value) => round(*value),
            Self::Uniform(min, max) => {
                let (min, max) = (min.int(random), max.int(random));
                next_between(random, min, max)
            }
            Self::Sum(all) => all.iter().map(|n| n.int(random)).sum(),
        }
    }

    fn float(&self, random: &mut impl Random) -> f32 {
        match self {
            Self::Binomial(..) => self.int(random) as f32,
            Self::Sum(all) => all.iter().map(|n| n.float(random)).sum(),
            Self::Constant(value) => *value,
            Self::Uniform(min, max) => {
                let (min, max) = (min.float(random), max.float(random));
                if min >= max {
                    min
                } else {
                    random.next_float() * (max - min) + min
                }
            }
        }
    }
}

fn pass<R: Random>(conditions: &[Condition], context: &mut Context<R>) -> bool {
    conditions.iter().all(|condition| holds(condition, context))
}

fn holds<R: Random>(condition: &Condition, context: &mut Context<R>) -> bool {
    match condition {
        Condition::RandomChance(chance) => {
            let chance = chance.float(context.random);
            context.random.next_float() < chance
        }
        Condition::TableBonus(enchantment, chances) => {
            let level = context.broken.map_or(0, |b| b.level(enchantment));
            let chance = chances.get(level.max(0) as usize).or(chances.last());
            context.random.next_float() < chance.copied().unwrap_or(0.0)
        }
        Condition::MatchTool(items, enchantments) => context.broken.is_some_and(|broken| {
            let item = broken.by.and_then(|held| held.item);
            (items.is_empty() || item.is_some_and(|item| items.contains(&item)))
                && enchantments
                    .iter()
                    .all(|(name, min)| broken.level(name) >= *min)
        }),
        Condition::HasEntity => context.broken.is_some_and(|broken| broken.by.is_some()),
        Condition::Biome(biomes) => context
            .biome
            .is_some_and(|biome| biomes.iter().any(|b| b == biome)),
        Condition::State(block, properties) => context.broken.is_some_and(|broken| {
            matches(
                broken.data,
                broken.state,
                std::slice::from_ref(block),
                properties,
            )
        }),
        Condition::Neighbor(dy, blocks, properties) => context.broken.is_some_and(|broken| {
            let state = match dy {
                1 => broken.above,
                -1 => broken.below,
                _ => broken.state,
            };
            matches(broken.data, state, blocks, properties)
        }),
        Condition::Not(term) => !holds(term, context),
        Condition::Any(terms) => terms.iter().any(|term| holds(term, context)),
        Condition::All(terms) => pass(terms, context),
        Condition::KilledByPlayer => context.slain.is_some_and(|slain| slain.by_player),
        Condition::EnchantedChance(enchantment, plain, base, step) => {
            let level = context.slain.map_or(0, |slain| slain.level(enchantment));
            let chance = if level > 0 {
                base + step * (level - 1) as f32
            } else {
                *plain
            };
            context.random.next_float() < chance
        }
        Condition::Creature(wanted) => context.slain.is_some_and(|slain| slain.fits(wanted)),
        Condition::OpenWater(wanted) => context.open_water == Some(*wanted),
        // `ExplosionCondition`
        Condition::SurvivesExplosion => {
            let radius = context.broken.and_then(|b| b.explosion);
            radius.is_none_or(|radius| context.random.next_float() <= 1.0 / radius)
        }
    }
}

/// Тот ли это блок и с теми ли свойствами.
fn matches(data: &BlockData, state: StateId, blocks: &[String], properties: &Properties) -> bool {
    let name = data.reg.name(state);
    blocks.iter().any(|b| b == name)
        && properties
            .iter()
            .all(|(key, value)| data.reg.property(state, key) == Some(value.as_str()))
}

/// Записи пула, чьи условия выполнены, с весом; из вариантов берется первый подошедший.
fn expand<'t, R: Random>(
    entry: &'t Entry,
    context: &mut Context<R>,
    valid: &mut Vec<(&'t Entry, i32)>,
) -> bool {
    if !pass(&entry.conditions, context) {
        return false;
    }
    if let Kind::Alternatives(children) = &entry.kind {
        return children.iter().any(|child| expand(child, context, valid));
    }
    let weight = (entry.weight as f32 + entry.quality as f32 * context.luck).floor() as i32;
    if weight > 0 {
        valid.push((entry, weight));
    }
    true
}

impl Loot {
    /// Последовательности мира: ими же пользуется команда `random`.
    pub fn sequences(&self) -> &Sequences {
        &self.sequences
    }

    pub fn has(&self, table: &str) -> bool {
        self.tables.contains_key(&full_id(table))
    }

    /// Таблица разрушения блока с этим именем.
    pub fn block_table_of(&self, block: &str) -> Option<&str> {
        let name = self.block_tables.get(block)?;
        self.tables.contains_key(name).then_some(name.as_str())
    }

    /// Разыгрывает таблицу для `/loot`: броски идут из ее последовательности. `None`, если такой
    /// таблицы нет.
    pub fn unroll(
        &self,
        items: &Items,
        table: &str,
        scene: Scene,
        world_seed: i64,
    ) -> Option<Vec<Stack>> {
        let name = full_id(table);
        let table = self.tables.get(&name)?;
        let name = table.sequence.as_deref().unwrap_or(&name);
        Some(self.sequences.draw(name, world_seed, |random| {
            let mut context = Context {
                random,
                luck: 0.0,
                open_water: scene.open_water,
                biome: Some(scene.biome),
                broken: None,
                slain: scene.slain,
                explore: None,
            };
            let mut produced = Vec::new();
            self.run(table, &mut context, &mut Vec::new(), &mut produced);
            let drafts = split(items, produced).into_iter().filter(|d| d.count > 0);
            drafts.map(|draft| self.stack(draft)).collect()
        }))
    }

    /// Награда хранилища и спавнера испытаний: удача игрока, броски из последовательности таблицы.
    pub fn reward(&self, items: &Items, table: &str, luck: f32, world_seed: i64) -> Vec<Stack> {
        let name = full_id(table);
        let Some(table) = self.tables.get(&name) else {
            return Vec::new();
        };
        let name = table.sequence.as_deref().unwrap_or(&name);
        self.sequences.draw(name, world_seed, |random| {
            let mut context = Context {
                random,
                luck,
                open_water: None,
                biome: None,
                broken: None,
                slain: None,
                explore: None,
            };
            let mut produced = Vec::new();
            self.run(table, &mut context, &mut Vec::new(), &mut produced);
            let drafts = split(items, produced).into_iter().filter(|d| d.count > 0);
            drafts.map(|draft| self.stack(draft)).collect()
        })
    }

    /// Раскладывает добычу таблицы по пустым слотам. `false`, если такой таблицы нет.
    pub fn fill(
        &self,
        items: &Items,
        table: &str,
        seed: i64,
        biome: Option<&str>,
        explore: Option<&Explore>,
        slots: &mut [Option<Stack>],
    ) -> bool {
        let Some(table) = self.tables.get(&full_id(table)) else {
            return false;
        };
        let mut random = LegacyRandom::new(seed);
        let mut context = Context {
            random: &mut random,
            luck: 0.0,
            open_water: None,
            biome,
            broken: None,
            slain: None,
            explore,
        };
        let mut produced = Vec::new();
        self.run(table, &mut context, &mut Vec::new(), &mut produced);
        let mut drafts = split(items, produced);
        let mut free: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].is_none()).collect();
        shuffle(&mut free, &mut random);
        split_and_shuffle(&mut drafts, free.len(), &mut random);
        for draft in drafts {
            let Some(slot) = free.pop() else {
                break;
            };
            slots[slot] = Some(self.stack(draft));
        }
        true
    }

    /// Зачарования стопки по именам: из сетевого компонента или из NBT мира.
    pub fn enchantments(&self, stack: &Stack) -> Vec<(String, i32)> {
        let mut added = stack.components.added.iter();
        if let Some((_, value)) = added.find(|c| c.0 == self.types.enchantments) {
            let mut r = column_protocol::wire::Reader::new(value);
            let count = r.varint().unwrap_or(0);
            return (0..count)
                .map_while(|_| Some((r.varint().ok()?, r.varint().ok()?)))
                .filter_map(|(id, level)| {
                    let known = self.enchantments.get(usize::try_from(id).ok()?)?;
                    Some((known.name.clone(), level))
                })
                .collect();
        }
        let saved = stack.saved.as_deref();
        match saved.and_then(|c| c.get("minecraft:enchantments")) {
            Some(Tag::Compound(fields)) => fields
                .iter()
                .filter_map(|(name, level)| Some((full_id(name), level.as_int()?)))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Чары по номеру в реестре.
    pub fn enchantment(&self, number: usize) -> Option<Known<'_>> {
        self.enchantments.get(number).map(|e| Known {
            name: &e.name,
            max_level: e.max_level,
            anvil_cost: e.anvil_cost,
            curse: e.curse,
            min_cost: e.min_cost,
            supported: &e.supported,
        })
    }

    /// Уживаются ли двое чар на одном предмете (`Enchantment.areCompatible`).
    pub fn together(&self, a: usize, b: usize) -> bool {
        self.compatible(a, b)
    }

    pub fn book(&self) -> i32 {
        self.book
    }

    pub fn enchanted_book(&self) -> i32 {
        self.enchanted_book
    }

    /// Что оставляет разрушенный блок: броски идут из последовательности его таблицы, общей на весь
    /// мир.
    pub fn break_block(&self, items: &Items, broken: &Broken, world_seed: i64) -> Vec<Stack> {
        let Some((name, table)) = self.block_table(broken) else {
            return Vec::new();
        };
        let name = table.sequence.as_deref().unwrap_or(name);
        self.sequences.draw(name, world_seed, |random| {
            self.block_drops(items, table, broken, random)
        })
    }

    /// Сбор с целого блока (`dropFromBlockInteractLootTable`): ягоды, соты, семечки тыквы.
    pub fn harvest(
        &self,
        items: &Items,
        table: &str,
        broken: &Broken,
        world_seed: i64,
    ) -> Vec<Stack> {
        let id = full_id(table);
        let Some(table) = self.tables.get(&id) else {
            return Vec::new();
        };
        let name = table.sequence.as_deref().unwrap_or(&id);
        self.sequences.draw(name, world_seed, |random| {
            self.block_drops(items, table, broken, random)
        })
    }

    fn block_table(&self, broken: &Broken) -> Option<(&str, &Table)> {
        let name = self.block_tables.get(broken.data.reg.name(broken.state))?;
        Some((name, self.tables.get(name)?))
    }

    /// Добыча с убитого существа; `true` у вещи значит, что она выпадает уже пожаренной.
    pub fn slay(
        &self,
        items: &Items,
        table: &str,
        slain: &Slain,
        world_seed: i64,
    ) -> Vec<(Stack, bool)> {
        let name = full_id(table);
        let Some(table) = self.tables.get(&name) else {
            return Vec::new();
        };
        let name = table.sequence.as_deref().unwrap_or(&name);
        self.sequences.draw(name, world_seed, |random| {
        let mut context = Context {
            random,
            luck: 0.0,
            open_water: None,
            biome: None,
            broken: None,
            slain: Some(slain),
            explore: None,
        };
        let mut produced = Vec::new();
        self.run(table, &mut context, &mut Vec::new(), &mut produced);
        let drafts = split(items, produced).into_iter().filter(|d| d.count > 0);
        drafts
            .map(|draft| {
                let smelt = draft.smelt;
                (self.stack(draft), smelt)
            })
            .collect()
        })
    }

    /// Улов (`BuiltInLootTables.FISHING`): `hook` это удача и открытая ли вода у поплавка.
    pub fn fish(
        &self,
        items: &Items,
        table: &str,
        hook: (f32, bool),
        biome: &str,
        world_seed: i64,
    ) -> Vec<Stack> {
        let name = full_id(table);
        let Some(table) = self.tables.get(&name) else {
            return Vec::new();
        };
        let name = table.sequence.as_deref().unwrap_or(&name);
        self.sequences.draw(name, world_seed, |random| {
        let mut context = Context {
            random,
            luck: hook.0,
            open_water: Some(hook.1),
            biome: Some(biome),
            broken: None,
            slain: None,
            explore: None,
        };
        let mut produced = Vec::new();
        self.run(table, &mut context, &mut Vec::new(), &mut produced);
        let drafts = split(items, produced).into_iter().filter(|d| d.count > 0);
        drafts.map(|draft| self.stack(draft)).collect()
        })
    }

    /// `BlockBehaviour.getDrops`.
    fn block_drops(
        &self,
        items: &Items,
        table: &Table,
        broken: &Broken,
        random: &mut impl Random,
    ) -> Vec<Stack> {
        let mut context = Context {
            random,
            luck: 0.0,
            open_water: None,
            biome: None,
            broken: Some(broken),
            slain: None,
            explore: None,
        };
        let mut produced = Vec::new();
        self.run(table, &mut context, &mut Vec::new(), &mut produced);
        split(items, produced)
            .into_iter()
            .filter(|draft| draft.count > 0)
            .map(|mut draft| {
                let copied = std::mem::take(&mut draft.copied);
                let mut stack = self.stack(draft);
                if let Some(nbt) = broken.nbt {
                    items.collect(nbt, &copied, &mut stack);
                }
                stack
            })
            .collect()
    }

    /// `getRandomItemsRaw`: функции внешних записей копятся в `chain`, изнутри они идут первыми.
    fn run<'t, R: Random>(
        &'t self,
        table: &'t Table,
        context: &mut Context<R>,
        chain: &mut Vec<&'t [Function]>,
        out: &mut Vec<Draft>,
    ) {
        chain.push(&table.functions);
        for pool in &table.pools {
            if !pass(&pool.conditions, context) {
                continue;
            }
            let rolls = pool.rolls.int(context.random);
            // удача равна нулю, но бросок дополнительных заходов все равно происходит
            let _ = pool.bonus_rolls.float(context.random);
            chain.push(&pool.functions);
            for _ in 0..rolls {
                self.roll(pool, context, chain, out);
            }
            chain.pop();
        }
        chain.pop();
    }

    fn roll<'t, R: Random>(
        &'t self,
        pool: &'t Pool,
        context: &mut Context<R>,
        chain: &mut Vec<&'t [Function]>,
        out: &mut Vec<Draft>,
    ) {
        let mut valid = Vec::new();
        for entry in &pool.entries {
            expand(entry, context, &mut valid);
        }
        let total: i32 = valid.iter().map(|entry| entry.1).sum();
        if total == 0 {
            return;
        }
        let entry = if let [(only, _)] = valid[..] {
            only
        } else {
            let mut index = context.random.next_int_bounded(total);
            let found = valid.iter().find(|entry| {
                index -= entry.1;
                index < 0
            });
            let Some(&(entry, _)) = found else {
                return;
            };
            entry
        };
        chain.push(&entry.functions);
        match &entry.kind {
            Kind::Item(item) => {
                let mut draft = Draft::new(*item);
                for functions in chain.iter().rev() {
                    for function in *functions {
                        if pass(&function.conditions, context) {
                            self.apply(&function.change, &mut draft, context);
                        }
                    }
                }
                out.push(draft);
            }
            // варианты раскрыты при отборе
            Kind::Empty | Kind::Alternatives(_) => {}
            Kind::Table(name) => {
                if let Some(table) = self.tables.get(name) {
                    self.run(table, context, chain, out);
                }
            }
            Kind::Inline(table) => self.run(table, context, chain, out),
        }
        chain.pop();
    }

    fn apply<R: Random>(&self, change: &Change, draft: &mut Draft, context: &mut Context<R>) {
        let (broken, slain) = (context.broken, context.slain);
        let random = &mut *context.random;
        match change {
            Change::SetCount(count, add) => {
                let base = if *add { draft.count } else { 0 };
                draft.count = base + count.int(random);
            }
            Change::SetDamage(damage, add) => {
                if let Some(max) = self.info(draft.item).max_damage {
                    let base = if *add {
                        1.0 - draft.damage as f32 / max as f32
                    } else {
                        0.0
                    };
                    let kept = (damage.float(random) + base).clamp(0.0, 1.0);
                    let value = ((1.0 - kept) * max as f32).floor() as i32;
                    draft.damage = value.clamp(0, max);
                }
            }
            Change::EnchantRandomly(options, only_compatible, surcharge) => {
                let check = *only_compatible && draft.item != self.book;
                let fitting: Vec<usize> = options
                    .iter()
                    .copied()
                    .filter(|&e| !check || self.enchantments[e].supported.contains(&draft.item))
                    .collect();
                if fitting.is_empty() {
                    return;
                }
                let chosen = fitting[random.next_int_bounded(fitting.len() as i32) as usize];
                let level = next_between(random, 1, self.enchantments[chosen].max_level);
                if draft.item == self.book {
                    draft.turn(self.enchanted_book);
                }
                upgrade(&mut draft.enchantments, chosen, level);
                if *surcharge && draft.priced {
                    let spread = random.next_int_bounded(5 + level * 10);
                    draft.surcharge = 2 + spread + 3 * level;
                }
            }
            Change::EnchantWithLevels(levels, options, surcharge) => {
                let cost = levels.int(random);
                let chosen = self.select(random, draft.item, cost, options);
                if draft.item == self.book {
                    draft.turn(self.enchanted_book);
                }
                for (enchantment, level) in chosen {
                    upgrade(&mut draft.enchantments, enchantment, level);
                }
                if *surcharge && draft.priced && cost > 0 {
                    draft.surcharge = cost;
                }
            }
            Change::SetEnchantments(list, add) => {
                if draft.item == self.book {
                    draft.item = self.enchanted_book;
                }
                for (enchantment, provider) in list {
                    let value = provider.int(random);
                    let old = draft.enchantments.iter().find(|e| e.0 == *enchantment);
                    let base = if *add { old.map_or(0, |e| e.1) } else { 0 };
                    let level = (base + value).clamp(0, 255);
                    draft.enchantments.retain(|e| e.0 != *enchantment);
                    if level > 0 {
                        draft.enchantments.push((*enchantment, level));
                    }
                }
            }
            Change::SetPotion(potion) => draft.potion = Some(potion.clone()),
            Change::Discard => draft.count = 0,
            Change::Explore(goal) => {
                if draft.item == self.empty_map
                    && let Some(explore) = context.explore
                    && let Some(found) = explore(goal)
                {
                    draft.item = self.filled_map;
                    draft.chart = Some(Chart {
                        map: found.map,
                        x: found.x,
                        z: found.z,
                        decoration: goal.decoration,
                    });
                }
            }
            Change::Require(need) => {
                let met = match need {
                    trades::Need::Enchanted => !draft.enchantments.is_empty(),
                    trades::Need::Dyed => draft.dyed.is_some(),
                    trades::Need::Map => draft.chart.is_some(),
                };
                if !met {
                    draft.count = 0;
                }
            }
            Change::SetRandomDyes(count) => {
                let count = count.int(random);
                if count > 0 {
                    let dyes = (0..count).map(|_| DYES[random.next_int_bounded(16) as usize]);
                    draft.dyed = Some(mix(draft.dyed, dyes));
                    draft.count = 1;
                }
            }
            Change::SetRandomPotion(options) => {
                if !options.is_empty() {
                    let at = random.next_int_bounded(options.len() as i32) as usize;
                    draft.potion = Some(options[at].clone());
                }
            }
            Change::SetStewEffect(effects) => {
                if draft.item == self.stew && !effects.is_empty() {
                    let at = random.next_int_bounded(effects.len() as i32) as usize;
                    let (effect, duration) = &effects[at];
                    let mut ticks = duration.int(random);
                    if !instantaneous(effect) {
                        ticks *= 20;
                    }
                    draft.effects.push((effect.clone(), ticks));
                }
            }
            Change::SetInstrument(options) => {
                if !options.is_empty() {
                    let at = random.next_int_bounded(options.len() as i32) as usize;
                    draft.instrument = Some(options[at].clone());
                }
            }
            Change::SetName(target, name) => {
                draft.names.retain(|n| n.0 != *target);
                draft.names.push((target, name.clone()));
            }
            Change::SetOminousAmplifier(amplifier) => {
                draft.amplifier = Some(amplifier.int(random).clamp(0, 4));
            }
            Change::ApplyBonus(enchantment, bonus) => {
                let level = broken.map_or(0, |b| b.level(enchantment));
                match bonus {
                    Bonus::Ore => {
                        if level > 0 {
                            let extra = random.next_int_bounded(level + 2) - 1;
                            draft.count *= extra.max(0) + 1;
                        }
                    }
                    // при нулевом уровне бросок все равно делается
                    Bonus::Uniform(multiplier) => {
                        draft.count += random.next_int_bounded(multiplier * level + 1);
                    }
                    Bonus::Binomial(extra, chance) => {
                        let won = (0..extra + level).filter(|_| random.next_float() < *chance);
                        draft.count += won.count() as i32;
                    }
                }
            }
            Change::Limit(min, max) => {
                let min = min.as_ref().map(|n| n.int(random));
                let max = max.as_ref().map(|n| n.int(random));
                draft.count = min.map_or(draft.count, |min| draft.count.max(min));
                draft.count = max.map_or(draft.count, |max| draft.count.min(max));
            }
            Change::CopyState(properties) => {
                let Some(broken) = broken else {
                    return;
                };
                for key in properties {
                    if let Some(value) = broken.data.reg.property(broken.state, key) {
                        draft.state.push((key.clone(), value.to_string()));
                    }
                }
            }
            Change::Smelt => draft.smelt = true,
            Change::EnchantedCount(enchantment, count, limit) => {
                let level = slain.map_or(0, |s| s.level(enchantment));
                if level > 0 {
                    let add = level as f32 * count.float(random);
                    draft.count += (add + 0.5).floor() as i32;
                    if *limit > 0 {
                        draft.count = draft.count.min(*limit);
                    }
                }
            }
            // `ApplyExplosionDecay`: каждая вещь уцелевает сама по себе
            Change::ExplosionDecay => {
                if let Some(radius) = broken.and_then(|b| b.explosion) {
                    let chance = 1.0 / radius;
                    let kept = (0..draft.count).filter(|_| random.next_float() <= chance);
                    draft.count = kept.count() as i32;
                }
            }
            Change::CopyComponents(include) => draft.copied.extend(include.iter().cloned()),
            Change::Nothing => {}
        }
    }

    fn info(&self, item: i32) -> &ItemInfo {
        static NONE: ItemInfo = ItemInfo {
            max_damage: None,
            stack: 64,
            enchantability: None,
            instrument: None,
            amplifier: None,
            state: Vec::new(),
        };
        usize::try_from(item)
            .ok()
            .and_then(|i| self.info.get(i))
            .unwrap_or(&NONE)
    }

    /// Цена строки стола (`getEnchantmentCost`); ноль у того, что не зачаровывают.
    pub fn table_cost(&self, random: &mut impl Random, row: i32, shelves: i32, item: i32) -> i32 {
        if self.info(item).enchantability.is_none() {
            return 0;
        }
        let shelves = shelves.min(15);
        let picked = random.next_int_bounded(8) + 1 + (shelves >> 1);
        let picked = picked + random.next_int_bounded(shelves + 1);
        match row {
            0 => (picked / 3).max(1),
            1 => picked * 2 / 3 + 1,
            _ => picked.max(shelves * 2),
        }
    }

    /// Чары строки стола (`getEnchantmentList`); random уже посеян зерном игрока и номером
    /// строки. У книги из нескольких чар одни выпадают обратно.
    pub fn table_list(&self, random: &mut impl Random, item: i32, cost: i32) -> Vec<(usize, i32)> {
        let mut list = self.select(random, item, cost, &self.table_options);
        if item == self.book && list.len() > 1 {
            list.remove(random.next_int_bounded(list.len() as i32) as usize);
        }
        list
    }

    /// `EnchantmentHelper.selectEnchantment`: что наложил бы стол зачарований за такую цену.
    fn select(
        &self,
        random: &mut impl Random,
        item: i32,
        mut cost: i32,
        options: &[usize],
    ) -> Vec<(usize, i32)> {
        let mut chosen = Vec::new();
        let Some(value) = self.info(item).enchantability else {
            return chosen;
        };
        cost += 1 + random.next_int_bounded(value / 4 + 1) + random.next_int_bounded(value / 4 + 1);
        let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
        cost = round(cost as f32 + cost as f32 * span).max(1);
        let mut available: Vec<(usize, i32)> = Vec::new();
        for &index in options {
            let e = &self.enchantments[index];
            let primary =
                e.supported.contains(&item) && e.primary.as_ref().is_none_or(|p| p.contains(&item));
            if !primary && item != self.book {
                continue;
            }
            let fits = |level: i32| {
                let low = e.min_cost.0 + e.min_cost.1 * (level - 1);
                let high = e.max_cost.0 + e.max_cost.1 * (level - 1);
                cost >= low && cost <= high
            };
            if let Some(level) = (1..=e.max_level).rev().find(|&l| fits(l)) {
                available.push((index, level));
            }
        }
        if available.is_empty() {
            return chosen;
        }
        chosen.extend(self.weighted(random, &available));
        while random.next_int_bounded(50) <= cost {
            if let Some(&(last, _)) = chosen.last() {
                available.retain(|&(other, _)| self.compatible(last, other));
            }
            if available.is_empty() {
                break;
            }
            chosen.extend(self.weighted(random, &available));
            cost /= 2;
        }
        chosen
    }

    fn weighted(&self, random: &mut impl Random, list: &[(usize, i32)]) -> Option<(usize, i32)> {
        let total: i32 = list.iter().map(|&(e, _)| self.enchantments[e].weight).sum();
        if total == 0 {
            return None;
        }
        let mut selection = random.next_int_bounded(total);
        list.iter().copied().find(|&(e, _)| {
            selection -= self.enchantments[e].weight;
            selection < 0
        })
    }

    fn compatible(&self, a: usize, b: usize) -> bool {
        a != b
            && !self.enchantments[a].exclusive.contains(&b)
            && !self.enchantments[b].exclusive.contains(&a)
    }

    /// Зелье в сетевом виде: номер без своего цвета, эффектов и имени.
    fn potion_wire(&self, potion: &str) -> Writer {
        let mut w = Writer::new();
        w.bool(true);
        w.varint(self.potions.get(potion).copied().unwrap_or(0));
        w.bool(false);
        w.varint(0);
        w.bool(false);
        w
    }

    /// Компонент зелья целиком, как он идет клиенту.
    pub fn potion_component(&self, potion: &str) -> (i32, Vec<u8>) {
        let wire = self.potion_wire(potion).into_vec();
        (self.types.potion_contents, wire)
    }

    /// Готовая стопка: компоненты в сетевом виде для клиента и в NBT для мира. Значения, равные
    /// значениям предмета по умолчанию, в отличия не попадают.
    fn stack(&self, draft: Draft) -> Stack {
        let info = self.info(draft.item);
        let mut patch = Patch::default();
        let mut saved: Vec<(String, Tag)> = Vec::new();
        let mut add = |kind: i32, name: &str, wire: Writer, tag: Tag| {
            patch.added.push((kind, wire.into_vec()));
            saved.push((format!("minecraft:{name}"), tag));
        };
        let types = &self.types;
        if let Some(color) = draft.dyed {
            let mut w = Writer::new();
            w.i32(color);
            add(types.dyed_color, "dyed_color", w, Tag::Int(color));
        }
        if let Some(chart) = draft.chart {
            let mut w = Writer::new();
            w.varint(chart.map);
            add(types.map_id, "map_id", w, Tag::Int(chart.map));
            let mark = &KINDS[chart.decoration];
            let field = |n: &str, v: Tag| (n.to_string(), v);
            let entry = Tag::Compound(vec![
                field("type", Tag::String(format!("minecraft:{}", mark.name))),
                field("x", Tag::Double(f64::from(chart.x))),
                field("z", Tag::Double(f64::from(chart.z))),
                field("rotation", Tag::Float(180.0)),
            ]);
            let tag = Tag::Compound(vec![field("+", entry)]);
            let mut w = Writer::new();
            w.nbt(&tag);
            add(types.map_decorations, "map_decorations", w, tag);
            if let Some(color) = mark.color {
                let mut w = Writer::new();
                w.i32(color);
                add(types.map_color, "map_color", w, Tag::Int(color));
            }
        }
        if draft.damage != 0 {
            let mut w = Writer::new();
            w.varint(draft.damage);
            add(types.damage, "damage", w, Tag::Int(draft.damage));
        }
        if !draft.enchantments.is_empty() {
            let mut w = Writer::new();
            let mut levels = Vec::new();
            w.varint(draft.enchantments.len() as i32);
            for &(e, level) in &draft.enchantments {
                w.varint(e as i32);
                w.varint(level);
                levels.push((self.enchantments[e].name.clone(), Tag::Int(level)));
            }
            let (kind, name) = if draft.item == self.enchanted_book {
                (types.stored_enchantments, "stored_enchantments")
            } else {
                (types.enchantments, "enchantments")
            };
            add(kind, name, w, Tag::Compound(levels));
        }
        if let Some(potion) = &draft.potion {
            let tag = Tag::Compound(vec![("potion".into(), Tag::String(potion.clone()))]);
            let w = self.potion_wire(potion);
            add(types.potion_contents, "potion_contents", w, tag);
        }
        if !draft.effects.is_empty() {
            let mut w = Writer::new();
            let mut list = Vec::new();
            w.varint(draft.effects.len() as i32);
            for (effect, ticks) in &draft.effects {
                w.varint(self.effects.get(effect).copied().unwrap_or(0));
                w.varint(*ticks);
                let mut fields = vec![("id".to_string(), Tag::String(effect.clone()))];
                // длительность по умолчанию не пишется
                if *ticks != 160 {
                    fields.push(("duration".to_string(), Tag::Int(*ticks)));
                }
                list.push(Tag::Compound(fields));
            }
            add(
                types.stew_effects,
                "suspicious_stew_effects",
                w,
                Tag::List(list),
            );
        }
        if let Some(instrument) = draft.instrument.as_ref()
            && info.instrument.as_ref() != Some(instrument)
        {
            let mut w = Writer::new();
            // ссылка на запись реестра: номер с единицы, ноль означал бы запись на месте
            w.varint(self.instruments.get(instrument).map_or(0, |id| id + 1));
            add(
                types.instrument,
                "instrument",
                w,
                Tag::String(instrument.clone()),
            );
        }
        for (target, name) in &draft.names {
            let kind = if *target == "item_name" {
                types.item_name
            } else {
                types.custom_name
            };
            let mut w = Writer::new();
            w.nbt(name);
            add(kind, target, w, name.clone());
        }
        if let Some(amplifier) = draft.amplifier
            && info.amplifier != Some(amplifier)
        {
            let mut w = Writer::new();
            w.varint(amplifier);
            let tag = Tag::Int(amplifier);
            add(types.amplifier, "ominous_bottle_amplifier", w, tag);
        }
        // значения по умолчанию в отличия не попадают, а при отличии компонент пишется целиком
        if !draft.state.iter().all(|pair| info.state.contains(pair)) {
            let mut state = info.state.clone();
            for (key, value) in &draft.state {
                state.retain(|p| p.0 != *key);
                state.push((key.clone(), value.clone()));
            }
            let mut w = Writer::new();
            w.varint(state.len() as i32);
            let mut fields = Vec::new();
            for (key, value) in &state {
                w.string(key);
                w.string(value);
                fields.push((key.clone(), Tag::String(value.clone())));
            }
            add(types.block_state, "block_state", w, Tag::Compound(fields));
        }
        patch.added.sort_by_key(|c| c.0);
        Stack {
            item: draft.item,
            count: draft.count,
            components: patch,
            saved: (!saved.is_empty()).then(|| Arc::new(Tag::Compound(saved))),
        }
    }
}

impl Draft {
    /// Книга становится зачарованной: прежние правки с нее не переносятся.
    fn turn(&mut self, item: i32) {
        let priced = self.priced;
        *self = Draft::new(item);
        self.priced = priced;
    }
}

/// Цвета красок для кожи в порядке красителей.
const DYES: [i32; 16] = [
    16383998, 16351261, 13061821, 3847130, 16701501, 8439583, 15961002, 4673362, 10329495, 1481884,
    8991416, 3949738, 8606770, 6192150, 11546150, 1908001,
];

/// `DyedItemColor.applyDyes`: средний цвет, подтянутый до средней яркости.
fn mix(current: Option<i32>, dyes: impl Iterator<Item = i32>) -> i32 {
    let (mut total, mut bright, mut count) = ([0i32; 3], 0, 0);
    for color in current.into_iter().chain(dyes) {
        let channels = [16, 8, 0].map(|shift| color >> shift & 0xff);
        bright += channels[0].max(channels[1]).max(channels[2]);
        for (sum, channel) in total.iter_mut().zip(channels) {
            *sum += channel;
        }
        count += 1;
    }
    let average = total.map(|sum| sum / count);
    let intensity = bright as f32 / count as f32;
    let most = average[0].max(average[1]).max(average[2]) as f32;
    let [r, g, b] = average.map(|c| (c as f32 * intensity / most) as i32);
    r << 16 | g << 8 | b
}

fn upgrade(enchantments: &mut Vec<(usize, i32)>, enchantment: usize, level: i32) {
    match enchantments.iter_mut().find(|e| e.0 == enchantment) {
        Some(e) => e.1 = e.1.max(level),
        None => enchantments.push((enchantment, level.min(255))),
    }
}

fn instantaneous(effect: &str) -> bool {
    matches!(
        effect,
        "minecraft:instant_health" | "minecraft:instant_damage" | "minecraft:saturation"
    )
}

/// `LootTable.shuffleAndSplitItems`: пустое выбрасывается, крупные стопки делятся, пока есть
/// свободные слоты, и все перемешивается.
fn split_and_shuffle(drafts: &mut Vec<Draft>, free: usize, random: &mut impl Random) {
    let mut splittable = Vec::new();
    let mut result = Vec::new();
    for draft in drafts.drain(..) {
        if draft.count > 1 {
            splittable.push(draft);
        } else if draft.count == 1 {
            result.push(draft);
        }
    }
    while free > result.len() + splittable.len() && !splittable.is_empty() {
        let at = next_between(random, 0, splittable.len() as i32 - 1) as usize;
        let mut first: Draft = splittable.remove(at);
        let half = first.count / 2;
        let taken = next_between(random, 1, half);
        let mut second = first.clone();
        second.count = taken;
        first.count -= taken;
        for part in [first, second] {
            if part.count > 1 && random.next_bool() {
                splittable.push(part);
            } else {
                result.push(part);
            }
        }
    }
    result.append(&mut splittable);
    shuffle(&mut result, random);
    *drafts = result;
}

/// Имена тега или перечня с раскрытием вложенных тегов.
fn names(data: &DataDir, dir: &str, value: &Value) -> Result<Vec<String>> {
    match value {
        Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => data.tag_ordered(dir, tag),
            None => Ok(vec![full_id(s)]),
        },
        Value::Array(list) => {
            let mut all = Vec::new();
            for entry in list {
                all.extend(names(data, dir, entry)?);
            }
            Ok(all)
        }
        _ => Err(format!("ожидался тег или перечень, а не {value}")),
    }
}

/// Свойства из таблицы: только точные значения.
fn properties(value: &Value) -> Result<Properties> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| {
            let value = value.as_str();
            let value = value.ok_or_else(|| format!("свойство {key} задано не строкой"))?;
            Ok((key.clone(), value.to_string()))
        })
        .collect()
}

/// Текстовый компонент из таблицы как NBT.
fn component(value: &Value) -> Tag {
    match value {
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => Tag::Int(n.as_i64().unwrap_or(0) as i32),
        Value::String(s) => Tag::String(s.clone()),
        Value::Array(list) => Tag::List(list.iter().map(component).collect()),
        Value::Object(map) => {
            Tag::Compound(map.iter().map(|(k, v)| (k.clone(), component(v))).collect())
        }
        Value::Null => Tag::Compound(Vec::new()),
    }
}

/// Все, что нужно разбору таблиц.
struct Parser<'a> {
    data: &'a DataDir,
    items: &'a Items,
    enchantments: FxHashMap<String, usize>,
}

impl Parser<'_> {
    fn number(&self, value: &Value) -> Result<Number> {
        if let Some(n) = value.as_f64() {
            return Ok(Number::Constant(n as f32));
        }
        let kind = value["type"].as_str().unwrap_or("minecraft:uniform");
        match full_id(kind).as_str() {
            "minecraft:constant" => self.number(&value["value"]),
            "minecraft:binomial" => Ok(Number::Binomial(
                Box::new(self.number(&value["n"])?),
                Box::new(self.number(&value["p"])?),
            )),
            "minecraft:sum" => {
                let list = value["summands"].as_array().into_iter().flatten();
                let list = list.map(|v| self.number(v));
                Ok(Number::Sum(list.collect::<Result<_>>()?))
            }
            "minecraft:uniform" => Ok(Number::Uniform(
                Box::new(self.number(&value["min"])?),
                Box::new(self.number(&value["max"])?),
            )),
            _ => Err(format!("неизвестное число {value}")),
        }
    }

    fn conditions(&self, value: &Value) -> Result<Vec<Condition>> {
        let list = value["conditions"].as_array();
        list.into_iter()
            .flatten()
            .map(|c| self.condition(c))
            .collect()
    }

    fn condition(&self, c: &Value) -> Result<Condition> {
        let kind = full_id(c["condition"].as_str().unwrap_or(""));
        let terms = || -> Result<Vec<Condition>> {
            let list = c["terms"].as_array().into_iter().flatten();
            list.map(|term| self.condition(term)).collect()
        };
        Ok(match kind.as_str() {
            "minecraft:random_chance" => Condition::RandomChance(self.number(&c["chance"])?),
            "minecraft:location_check" if !c["predicate"]["block"].is_null() => {
                if !c["offsetX"].is_null() || !c["offsetZ"].is_null() {
                    return Err("сосед сбоку не поддерживается".into());
                }
                let block = &c["predicate"]["block"];
                Condition::Neighbor(
                    c["offsetY"].as_i64().unwrap_or(0) as i32,
                    names(self.data, "block", &block["blocks"])?,
                    properties(&block["state"])?,
                )
            }
            "minecraft:location_check" => {
                let biomes = &c["predicate"]["biomes"];
                let list = names(self.data, "worldgen/biome", biomes)?;
                // биомы в чанках названы без пространства имен
                let short = |name: String| name.replacen("minecraft:", "", 1);
                Condition::Biome(list.into_iter().map(short).collect())
            }
            "minecraft:block_state_property" => Condition::State(
                full_id(c["block"].as_str().unwrap_or("")),
                properties(&c["properties"])?,
            ),
            "minecraft:table_bonus" => {
                let chances = c["chances"].as_array().into_iter().flatten();
                let chances = chances.map(|v| v.as_f64().unwrap_or(0.0) as f32).collect();
                let enchantment = c["enchantment"].as_str().unwrap_or("");
                Condition::TableBonus(full_id(enchantment), chances)
            }
            "minecraft:inverted" => Condition::Not(Box::new(self.condition(&c["term"])?)),
            "minecraft:any_of" => Condition::Any(terms()?),
            "minecraft:all_of" => Condition::All(terms()?),
            "minecraft:match_tool" => {
                let predicate = &c["predicate"];
                let items = if predicate["items"].is_null() {
                    Vec::new()
                } else {
                    let list = names(self.data, "item", &predicate["items"])?;
                    list.iter().filter_map(|n| self.items.id(n)).collect()
                };
                let wanted = &predicate["predicates"]["minecraft:enchantments"];
                let wanted = wanted.as_array().into_iter().flatten().map(|e| {
                    let name = e["enchantments"].as_str();
                    let name = name.ok_or("зачарование в условии задано не именем")?;
                    let min = e["levels"]["min"].as_i64().unwrap_or(1) as i32;
                    Ok((full_id(name), min))
                });
                Condition::MatchTool(items, wanted.collect::<Result<_>>()?)
            }
            "minecraft:entity_properties" => {
                let predicate = &c["predicate"];
                let hook = &predicate["minecraft:type_specific/fishing_hook"];
                if predicate.as_object().is_none_or(|p| p.is_empty()) {
                    Condition::HasEntity
                } else if let Some(open) = hook["in_open_water"].as_bool() {
                    Condition::OpenWater(open)
                } else {
                    Condition::Creature(self.creature(c["entity"].as_str(), predicate)?)
                }
            }
            "minecraft:killed_by_player" => Condition::KilledByPlayer,
            // про вид урона: лягушек и скелетов-убийц пока нет
            "minecraft:damage_source_properties" => Condition::Any(Vec::new()),
            "minecraft:random_chance_with_enchanted_bonus" => {
                let enchanted = &c["enchanted_chance"];
                let number = |value: &Value| value.as_f64().unwrap_or(0.0) as f32;
                let (base, step) = if enchanted.is_object() {
                    let step = number(&enchanted["per_level_above_first"]);
                    (number(&enchanted["base"]), step)
                } else {
                    (number(enchanted), 0.0)
                };
                let enchantment = full_id(c["enchantment"].as_str().unwrap_or(""));
                let plain = number(&c["unenchanted_chance"]);
                Condition::EnchantedChance(enchantment, plain, base, step)
            }
            "minecraft:survives_explosion" => Condition::SurvivesExplosion,
            _ => return Err(format!("неизвестное условие {kind}")),
        })
    }

    fn creature(&self, entity: Option<&str>, predicate: &Value) -> Result<Creature> {
        let mut out = Creature::default();
        for (key, value) in predicate.as_object().into_iter().flatten() {
            match (entity, full_id(key).as_str()) {
                (Some("this"), "minecraft:flags") => {
                    out.on_fire = value["is_on_fire"].as_bool();
                    out.baby = value["is_baby"].as_bool();
                }
                (Some("this"), "minecraft:components") => {
                    let color = value["minecraft:sheep/color"].as_str();
                    out.never |= color.is_none();
                    out.color = color.map(str::to_string);
                }
                (Some("this"), "minecraft:type_specific/cube_mob") => {
                    let size = &value["size"];
                    let exact = size.as_i64();
                    let bound = |name: &str, fallback: i64| {
                        exact.or_else(|| size[name].as_i64()).unwrap_or(fallback) as i32
                    };
                    out.size = Some((bound("min", 0), bound("max", i64::from(i32::MAX))));
                }
                (Some("this"), "minecraft:type_specific/sheep") => {
                    out.sheared = value["sheared"].as_bool();
                }
                (Some("direct_attacker"), "minecraft:equipment") => {
                    let list = &value["mainhand"]["predicates"]["minecraft:enchantments"];
                    for entry in list.as_array().into_iter().flatten() {
                        let found = names(self.data, "enchantment", &entry["enchantments"])?;
                        out.weapon.extend(found);
                    }
                    out.never |= out.weapon.is_empty();
                }
                _ => out.never = true,
            }
        }
        Ok(out)
    }

    fn enchantment_list(&self, value: &Value) -> Result<Vec<usize>> {
        let list = if value.is_null() {
            let mut all: Vec<_> = self.enchantments.values().copied().collect();
            all.sort_unstable();
            return Ok(all);
        } else {
            names(self.data, "enchantment", value)?
        };
        list.iter()
            .map(|name| {
                let found = self.enchantments.get(name).copied();
                found.ok_or_else(|| format!("нет зачарования {name}"))
            })
            .collect()
    }

    fn functions(&self, value: &Value) -> Result<Vec<Function>> {
        self.listed(&value["functions"])
    }

    fn listed(&self, value: &Value) -> Result<Vec<Function>> {
        let list = value.as_array();
        list.into_iter()
            .flatten()
            .map(|f| {
                let kind = full_id(f["function"].as_str().unwrap_or(""));
                let add = f["add"].as_bool().unwrap_or(false);
                let change = match kind.as_str() {
                    "minecraft:set_count" => Change::SetCount(self.number(&f["count"])?, add),
                    "minecraft:set_damage" => Change::SetDamage(self.number(&f["damage"])?, add),
                    "minecraft:enchant_randomly" => Change::EnchantRandomly(
                        self.enchantment_list(&f["options"])?,
                        f["only_compatible"].as_bool().unwrap_or(true),
                        f["include_additional_cost_component"].as_bool() == Some(true),
                    ),
                    "minecraft:enchant_with_levels" => Change::EnchantWithLevels(
                        self.number(&f["levels"])?,
                        self.enchantment_list(&f["options"])?,
                        f["include_additional_cost_component"].as_bool() == Some(true),
                    ),
                    "minecraft:discard" => Change::Discard,
                    "minecraft:filtered" => {
                        let fail = f["on_fail"]["function"].as_str();
                        let predicates = f["item_filter"]["predicates"].as_object();
                        let need = predicates
                            .and_then(|p| p.keys().find_map(|k| trades::need(&full_id(k))));
                        match (need, fail.map(full_id).as_deref()) {
                            (Some(need), Some("minecraft:discard")) => Change::Require(need),
                            _ => return Err(format!("неизвестный отбор {f}")),
                        }
                    }
                    "minecraft:set_random_dyes" => {
                        Change::SetRandomDyes(self.number(&f["number_of_dyes"])?)
                    }
                    "minecraft:set_random_potion" => {
                        Change::SetRandomPotion(names(self.data, "potion", &f["options"])?)
                    }
                    "minecraft:set_enchantments" => {
                        let map = f["enchantments"].as_object();
                        let mut list = Vec::new();
                        for (name, level) in map.into_iter().flatten() {
                            let id = self.enchantments.get(&full_id(name)).copied();
                            let id = id.ok_or_else(|| format!("нет зачарования {name}"))?;
                            list.push((id, self.number(level)?));
                        }
                        Change::SetEnchantments(list, add)
                    }
                    "minecraft:set_potion" => {
                        Change::SetPotion(full_id(f["id"].as_str().unwrap_or("")))
                    }
                    "minecraft:set_stew_effect" => {
                        let mut effects = Vec::new();
                        for e in f["effects"].as_array().into_iter().flatten() {
                            let effect = full_id(e["type"].as_str().unwrap_or(""));
                            effects.push((effect, self.number(&e["duration"])?));
                        }
                        Change::SetStewEffect(effects)
                    }
                    "minecraft:set_instrument" => {
                        Change::SetInstrument(names(self.data, "instrument", &f["options"])?)
                    }
                    "minecraft:set_name" => {
                        let target = match f["target"].as_str() {
                            Some("item_name") => "item_name",
                            _ => "custom_name",
                        };
                        Change::SetName(target, component(&f["name"]))
                    }
                    "minecraft:set_ominous_bottle_amplifier" => {
                        Change::SetOminousAmplifier(self.number(&f["amplifier"])?)
                    }
                    "minecraft:explosion_decay" => Change::ExplosionDecay,
                    "minecraft:exploration_map" => {
                        let tag = f["destination"].as_str();
                        let tag = tag.unwrap_or("minecraft:on_treasure_maps");
                        let decoration = f["decoration"].as_str().unwrap_or("mansion");
                        Change::Explore(Exploration {
                            destination: tag.trim_start_matches('#').to_string(),
                            decoration: kind_of(decoration)
                                .ok_or_else(|| format!("неизвестный значок {decoration}"))?,
                            zoom: f["zoom"].as_u64().unwrap_or(2).min(4) as u8,
                            radius: f["search_radius"].as_i64().unwrap_or(50) as i32,
                            skip_known: f["skip_existing_chunks"].as_bool().unwrap_or(true),
                        })
                    }
                    "minecraft:copy_components" if f["source"].as_str() == Some("block_entity") => {
                        let list = f["include"].as_array().into_iter().flatten();
                        Change::CopyComponents(
                            list.filter_map(Value::as_str).map(full_id).collect(),
                        )
                    }
                    "minecraft:copy_components" => Change::Nothing,
                    "minecraft:furnace_smelt" => Change::Smelt,
                    "minecraft:enchanted_count_increase" => {
                        let enchantment = f["enchantment"].as_str().unwrap_or("");
                        let limit = f["limit"].as_i64().unwrap_or(0) as i32;
                        Change::EnchantedCount(
                            full_id(enchantment),
                            self.number(&f["count"])?,
                            limit,
                        )
                    }
                    "minecraft:apply_bonus" => {
                        let parameters = &f["parameters"];
                        let formula = full_id(f["formula"].as_str().unwrap_or(""));
                        let bonus = match formula.as_str() {
                            "minecraft:ore_drops" => Bonus::Ore,
                            "minecraft:uniform_bonus_count" => Bonus::Uniform(
                                parameters["bonusMultiplier"].as_i64().unwrap_or(1) as i32,
                            ),
                            "minecraft:binomial_with_bonus_count" => Bonus::Binomial(
                                parameters["extra"].as_i64().unwrap_or(0) as i32,
                                parameters["probability"].as_f64().unwrap_or(0.0) as f32,
                            ),
                            other => return Err(format!("неизвестная формула {other}")),
                        };
                        let enchantment = f["enchantment"].as_str().unwrap_or("");
                        Change::ApplyBonus(full_id(enchantment), bonus)
                    }
                    "minecraft:limit_count" => {
                        let limit = &f["limit"];
                        let bound = |name: &str| {
                            (!limit[name].is_null())
                                .then(|| self.number(&limit[name]))
                                .transpose()
                        };
                        Change::Limit(bound("min")?, bound("max")?)
                    }
                    "minecraft:copy_state" => {
                        let list = f["properties"].as_array().into_iter().flatten();
                        let list = list.filter_map(|p| p.as_str().map(str::to_string));
                        Change::CopyState(list.collect())
                    }
                    _ => return Err(format!("неизвестная функция {kind}")),
                };
                Ok(Function {
                    conditions: self.conditions(f)?,
                    change,
                })
            })
            .collect()
    }

    fn entry(&self, value: &Value) -> Result<Entry> {
        let kind = full_id(value["type"].as_str().unwrap_or(""));
        let kind = match kind.as_str() {
            "minecraft:item" => {
                let name = full_id(value["name"].as_str().unwrap_or(""));
                let item = self.items.id(&name);
                Kind::Item(item.ok_or_else(|| format!("нет предмета {name}"))?)
            }
            // черепки горшка из блока-сущности
            "minecraft:empty" | "minecraft:dynamic" => Kind::Empty,
            "minecraft:alternatives" => {
                let children = value["children"].as_array().into_iter().flatten();
                Kind::Alternatives(children.map(|c| self.entry(c)).collect::<Result<_>>()?)
            }
            // запись по тегу есть только у крипера: пластинка, когда его убил скелет, а стрел пока нет
            "minecraft:tag" => Kind::Empty,
            "minecraft:loot_table" => match &value["value"] {
                Value::String(name) => Kind::Table(full_id(name)),
                inline => Kind::Inline(Box::new(self.table(inline)?)),
            },
            _ => return Err(format!("неизвестная запись {kind}")),
        };
        Ok(Entry {
            weight: value["weight"].as_i64().map_or(1, |n| n as i32),
            quality: value["quality"].as_i64().unwrap_or(0) as i32,
            conditions: self.conditions(value)?,
            functions: self.functions(value)?,
            kind,
        })
    }

    fn table(&self, value: &Value) -> Result<Table> {
        let mut pools = Vec::new();
        for pool in value["pools"].as_array().into_iter().flatten() {
            let bonus = &pool["bonus_rolls"];
            let entries = pool["entries"].as_array().into_iter().flatten();
            pools.push(Pool {
                rolls: self.number(&pool["rolls"])?,
                bonus_rolls: if bonus.is_null() {
                    Number::Constant(0.0)
                } else {
                    self.number(bonus)?
                },
                conditions: self.conditions(pool)?,
                functions: self.functions(pool)?,
                entries: entries.map(|e| self.entry(e)).collect::<Result<_>>()?,
            });
        }
        Ok(Table {
            pools,
            functions: self.functions(value)?,
            sequence: value["random_sequence"].as_str().map(full_id),
        })
    }
}

fn read_json(path: &std::path::Path) -> Result<Value> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Имена всех `.json` каталога с подкаталогами.
fn files(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map_err(fail)?.is_dir() {
            files(&entry.path(), &format!("{prefix}{name}/"), out)?;
        } else if let Some(stem) = name.strip_suffix(".json") {
            out.push(format!("{prefix}{stem}"));
        }
    }
    Ok(())
}

impl Loot {
    pub fn load(data: &DataDir, registries: &Registries, items: &Items) -> Result<Self> {
        let root = data.root().join("data").join("minecraft");
        let ids = |registry: &str| -> FxHashMap<String, i32> {
            registries
                .entries(registry)
                .map(|(name, id)| (name.to_string(), id))
                .collect()
        };
        let mut order: Vec<(String, i32)> = ids("enchantment").into_iter().collect();
        order.sort_by_key(|e| e.1);
        let numbers: FxHashMap<String, usize> = order
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (name.clone(), i))
            .collect();
        let item_set = |value: &Value| -> Result<HashSet<i32>> {
            let list = names(data, "item", value)?;
            Ok(list.iter().filter_map(|n| items.id(n)).collect())
        };
        let curses = names(
            data,
            "enchantment",
            &Value::String("#minecraft:curse".into()),
        )?;
        let mut enchantments = Vec::with_capacity(order.len());
        for (name, _) in &order {
            let path = name.strip_prefix("minecraft:").unwrap_or(name);
            let json = read_json(&root.join("enchantment").join(format!("{path}.json")))?;
            let number = |v: &Value| v.as_i64().unwrap_or(0) as i32;
            let cost = |field: &str| {
                let v = &json[field];
                (number(&v["base"]), number(&v["per_level_above_first"]))
            };
            let primary = &json["primary_items"];
            let exclusive = &json["exclusive_set"];
            enchantments.push(Enchantment {
                name: name.clone(),
                weight: number(&json["weight"]),
                max_level: number(&json["max_level"]),
                min_cost: cost("min_cost"),
                max_cost: cost("max_cost"),
                supported: item_set(&json["supported_items"])?,
                primary: (!primary.is_null())
                    .then(|| item_set(primary))
                    .transpose()?,
                exclusive: if exclusive.is_null() {
                    Vec::new()
                } else {
                    let list = names(data, "enchantment", exclusive)?;
                    list.iter()
                        .filter_map(|n| numbers.get(n).copied())
                        .collect()
                },
                anvil_cost: number(&json["anvil_cost"]),
                curse: curses.contains(name),
            });
        }
        let info = items
            .names()
            .map(|name| {
                let path = name.strip_prefix("minecraft:").unwrap_or(name);
                let report = data.report(&format!("minecraft/components/item/{path}"))?;
                let c = &report["components"];
                let number = |v: &Value| v.as_i64().map(|n| n as i32);
                Ok(ItemInfo {
                    max_damage: number(&c["minecraft:max_damage"]),
                    stack: number(&c["minecraft:max_stack_size"]).unwrap_or(1),
                    enchantability: number(&c["minecraft:enchantable"]["value"]),
                    instrument: c["minecraft:instrument"].as_str().map(full_id),
                    amplifier: number(&c["minecraft:ominous_bottle_amplifier"]),
                    state: properties(&c["minecraft:block_state"])?,
                })
            })
            .collect::<Result<_>>()?;
        let component = |name: &str| registries.id("data_component_type", name);
        let block_tables = data
            .derived("loot_tables")?
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(block, table)| (block.to_string(), table.to_string()))
            .collect();
        let item = |name: &str| {
            let id = items.id(name);
            id.ok_or_else(|| format!("нет предмета {name}"))
        };
        let parser = Parser {
            data,
            items,
            enchantments: numbers,
        };
        let mut tables = FxHashMap::default();
        let mut read = |name: String| -> Result<()> {
            let json = read_json(&root.join("loot_table").join(format!("{name}.json")))?;
            let name = format!("minecraft:{name}");
            let table = parser.table(&json).map_err(|e| format!("{name}: {e}"))?;
            tables.insert(name, table);
            Ok(())
        };
        let mut found = Vec::new();
        files(&root.join("loot_table"), "", &mut found)?;
        for path in found {
            // снаряжению пробного спавнера нужна функция `set_components`, ее пока нет
            if !path.starts_with("equipment/") {
                read(path)?;
            }
        }
        let trade_sets = parser.trade_sets(&root)?;
        let table_options =
            parser.enchantment_list(&Value::String("#minecraft:in_enchanting_table".into()))?;
        Ok(Self {
            tables,
            trade_sets,
            enchantments,
            table_options,
            info,
            types: Types {
                damage: component("minecraft:damage")?,
                enchantments: component("minecraft:enchantments")?,
                stored_enchantments: component("minecraft:stored_enchantments")?,
                potion_contents: component("minecraft:potion_contents")?,
                stew_effects: component("minecraft:suspicious_stew_effects")?,
                instrument: component("minecraft:instrument")?,
                item_name: component("minecraft:item_name")?,
                custom_name: component("minecraft:custom_name")?,
                amplifier: component("minecraft:ominous_bottle_amplifier")?,
                block_state: component("minecraft:block_state")?,
                dyed_color: component("minecraft:dyed_color")?,
                map_id: component("minecraft:map_id")?,
                map_decorations: component("minecraft:map_decorations")?,
                map_color: component("minecraft:map_color")?,
            },
            block_tables,
            sequences: Sequences::default(),
            potions: ids("potion"),
            effects: ids("mob_effect"),
            instruments: ids("instrument"),
            book: item("minecraft:book")?,
            enchanted_book: item("minecraft:enchanted_book")?,
            stew: item("minecraft:suspicious_stew")?,
            empty_map: item("minecraft:map")?,
            filled_map: item("minecraft:filled_map")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use column_worldgen::random::XoroshiroRandom;
    use column_protocol::wire::Reader;
    use column_worldgen::nbt;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Ключи составных тегов по порядку: ваниль пишет их в порядке своей хеш-таблицы.
    fn sorted(tag: &Tag) -> Tag {
        match tag {
            Tag::Compound(fields) => {
                let mut fields: Vec<_> =
                    fields.iter().map(|(k, v)| (k.clone(), sorted(v))).collect();
                fields.sort_by(|a, b| a.0.cmp(&b.0));
                Tag::Compound(fields)
            }
            Tag::List(list) => Tag::List(list.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }

    fn parse_network(bytes: &[u8]) -> Tag {
        let mut named = vec![bytes[0], 0, 0];
        named.extend_from_slice(&bytes[1..]);
        nbt::parse(&named).unwrap()
    }

    /// Значения компонентов по типам. Зачарования в значении переставляются по номерам.
    fn components(loot: &Loot, wire: &[u8]) -> Vec<(i32, Vec<i32>, Option<Tag>)> {
        let types = &loot.types;
        let mut r = Reader::new(wire);
        let added = r.varint().unwrap();
        assert_eq!(r.varint().unwrap(), 0);
        let mut all = Vec::new();
        for _ in 0..added {
            let kind = r.varint().unwrap();
            let mut numbers = Vec::new();
            let mut tag = None;
            let mut read = |r: &mut Reader, n: usize| {
                (0..n).for_each(|_| numbers.push(r.varint().unwrap()));
            };
            if kind == types.enchantments || kind == types.stored_enchantments {
                let n = r.varint().unwrap() as usize;
                let mut pairs: Vec<(i32, i32)> = (0..n)
                    .map(|_| (r.varint().unwrap(), r.varint().unwrap()))
                    .collect();
                pairs.sort_unstable();
                numbers = pairs.iter().flat_map(|p| [p.0, p.1]).collect();
            } else if kind == types.stew_effects {
                let n = r.varint().unwrap() as usize;
                read(&mut r, n * 2);
            } else if kind == types.potion_contents {
                read(&mut r, 5);
            } else if kind == types.dyed_color {
                numbers.push(r.i32().unwrap());
            } else if kind == types.block_state {
                let n = r.varint().unwrap();
                let pairs: Vec<Tag> = (0..n * 2)
                    .map(|_| Tag::String(r.string(64).unwrap().to_string()))
                    .collect();
                tag = Some(Tag::List(pairs));
            } else if kind == types.item_name || kind == types.custom_name {
                let rest = r.take(r.remaining()).unwrap();
                let parsed = parse_network(rest);
                let mut back = Vec::new();
                nbt::write_network(&parsed, &mut back);
                r = Reader::new(&rest[back.len()..]);
                tag = Some(sorted(&parsed));
            } else {
                read(&mut r, 1);
            }
            all.push((kind, numbers, tag));
        }
        assert_eq!(r.remaining(), 0, "разобраны не все компоненты");
        all.sort_by_key(|c| c.0);
        all
    }

    #[test]
    fn broken_blocks_keep_their_contents_and_names() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let blocks = BlockData::load(&data).unwrap();
        let stone = Stack::new(items.id("minecraft:stone").unwrap(), 5);
        let nbt = Tag::Compound(vec![
            ("CustomName".into(), Tag::String("Box".into())),
            ("Items".into(), Tag::List(vec![items.write(4, &stone)])),
        ]);
        for block in ["minecraft:shulker_box", "minecraft:red_shulker_box"] {
            let state = blocks.reg.default_state(block).unwrap();
            let broken = Broken {
                data: &blocks,
                state,
                above: blocks.air,
                below: blocks.air,
                by: None,
                explosion: None,
                nbt: Some(&nbt),
            };
            let drops = loot.break_block(&items, &broken, 1);
            assert_eq!(drops.len(), 1, "{block}");
            let fields = items.block_fields("shulker_box", &drops[0]);
            let names: Vec<_> = fields.iter().map(|f| f.0).collect();
            assert_eq!(names, ["CustomName", "Items"], "{block}");
            assert_eq!(Some(&fields[1].1), nbt.get("Items"), "{block}");
        }
        // сундук высыпает вещи сам, а предмет уносит только имя
        let state = blocks.reg.default_state("minecraft:chest").unwrap();
        let broken = Broken {
            data: &blocks,
            state,
            above: blocks.air,
            below: blocks.air,
            by: None,
            explosion: None,
            nbt: Some(&nbt),
        };
        let drops = loot.break_block(&items, &broken, 1);
        let fields = items.block_fields("chest", &drops[0]);
        assert_eq!(fields, vec![("CustomName", Tag::String("Box".into()))]);
    }

    /// Бамбук ловится только в джунглях: биом называется так же, как в чанках.
    #[test]
    fn jungle_fishing_brings_bamboo() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let bamboo = items.id("minecraft:bamboo").unwrap();
        let caught = |biome: &str| {
            (0..3000).any(|_| {
                let hooked = (0.0, false);
                let stacks = loot.fish(&items, "minecraft:gameplay/fishing", hooked, biome, 7);
                stacks.iter().any(|s| s.item == bamboo)
            })
        };
        assert!(caught("jungle"));
        assert!(!caught("plains"));
    }

    /// Наборы сделок жителей и бродячего торговца совпадают с ванильными по порядку и составу.
    #[test]
    fn trades_match_vanilla() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let golden = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/trades.txt"
        ))
        .unwrap();
        // компоненты предмета в сетевом виде и в NBT, порядок у обоих неважен
        let stack = |name: &str, count: i32, wire: &str, saved: &str| {
            let wire = components(&loot, &unhex(wire));
            let saved = sorted(&parse_network(&unhex(saved)));
            format!("{name} {count} {wire:?} {saved:?}")
        };
        let price = |p: &Price| {
            let potion = p.potion.as_deref().unwrap_or("-");
            format!("{},{},{potion}", items.name(p.item), p.count)
        };
        let mut cases = 0;
        let mut failures = Vec::new();
        for line in golden.lines() {
            let mut parts = line.split(' ');
            let set = parts.next().unwrap();
            let seed: i64 = parts.next().unwrap().parse().unwrap();
            cases += 1;
            let expected: Vec<String> = parts
                .map(|offer| {
                    let f: Vec<&str> = offer.split(';').collect();
                    let s: Vec<&str> = f[2].split(',').collect();
                    let sell = stack(s[0], s[1].parse().unwrap(), s[2], s[3]);
                    let multiplier: f32 = f[5].parse().unwrap();
                    format!("{} {} {sell} {} {} {multiplier}", f[0], f[1], f[3], f[4])
                })
                .collect();
            let actual: Vec<String> = loot
                .deals_from(set, "-", seed)
                .iter()
                .map(|deal| {
                    let patch = &deal.sell.components;
                    let mut wire = Writer::new();
                    wire.varint(patch.added.len() as i32);
                    wire.varint(patch.removed.len() as i32);
                    for (kind, value) in &patch.added {
                        wire.varint(*kind);
                        wire.bytes(value);
                    }
                    let saved = deal.sell.saved.as_deref().cloned();
                    let saved = sorted(&saved.unwrap_or(Tag::Compound(Vec::new())));
                    let wire = components(&loot, &wire.into_vec());
                    let name = items.name(deal.sell.item);
                    let count = deal.sell.count;
                    let sell = format!("{name} {count} {wire:?} {saved:?}");
                    let second = deal.buy_b.as_ref().map_or_else(|| "-".into(), price);
                    format!(
                        "{} {second} {sell} {} {} {}",
                        price(&deal.buy),
                        deal.max_uses,
                        deal.xp,
                        deal.multiplier
                    )
                })
                .collect();
            if actual != expected {
                failures.push(format!(
                    "{set} seed {seed}\n  ваниль {expected:?}\n  у нас {actual:?}"
                ));
            }
        }
        assert!(cases > 2000, "мало случаев: {cases}");
        assert!(
            failures.is_empty(),
            "расхождений {}: {:#?}",
            failures.len(),
            &failures[..failures.len().min(5)]
        );
    }

    #[test]
    fn chest_loot_matches_vanilla() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let golden = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/loot.txt"
        ))
        .unwrap();

        let stone = items.id("minecraft:stone").unwrap();
        let mut failures = Vec::new();
        let mut cases = 0;
        for line in golden.lines() {
            let mut parts = line.split(' ');
            let table = parts.next().unwrap();
            let seed: i64 = parts.next().unwrap().parse().unwrap();
            let size: usize = parts.next().unwrap().parse().unwrap();
            let mut slots = vec![None; size];
            let taken: Vec<usize> = parts
                .next()
                .unwrap()
                .split(',')
                .filter_map(|s| s.parse().ok())
                .collect();
            for &slot in &taken {
                slots[slot] = Some(Stack::new(stone, 1));
            }
            assert!(loot.fill(&items, table, seed, None, None, &mut slots), "{table}");
            cases += 1;

            let expected: Vec<_> = parts
                .map(|p| {
                    let f: Vec<&str> = p.split(':').collect();
                    let name = format!("{}:{}", f[1], f[2]);
                    let wire = components(&loot, &unhex(f[4]));
                    let saved = sorted(&parse_network(&unhex(f[5])));
                    let count: i32 = f[3].parse().unwrap();
                    (f[0].parse::<usize>().unwrap(), name, count, wire, saved)
                })
                .collect();
            let actual: Vec<_> = slots
                .iter()
                .enumerate()
                .filter(|(i, _)| !taken.contains(i))
                .filter_map(|(i, s)| Some((i, s.as_ref()?)))
                .map(|(i, s)| {
                    let patch = &s.components;
                    let mut wire = Writer::new();
                    wire.varint(patch.added.len() as i32);
                    wire.varint(patch.removed.len() as i32);
                    for (kind, value) in &patch.added {
                        wire.varint(*kind);
                        wire.bytes(value);
                    }
                    let saved = s.saved.as_deref().cloned();
                    let saved = sorted(&saved.unwrap_or(Tag::Compound(Vec::new())));
                    let name = items.name(s.item).to_string();
                    let wire = components(&loot, &wire.into_vec());
                    (i, name, s.count, wire, saved)
                })
                .collect();
            if actual != expected {
                let missing: Vec<_> = expected.iter().filter(|e| !actual.contains(e)).collect();
                let extra: Vec<_> = actual.iter().filter(|a| !expected.contains(a)).collect();
                failures.push(format!(
                    "{table} seed {seed}\n  ваниль {missing:?}\n  у нас {extra:?}"
                ));
            }
        }
        assert!(cases > 2000, "мало случаев: {cases}");
        assert!(
            failures.is_empty(),
            "{} из {cases} расхождений:\n{}",
            failures.len(),
            failures[..failures.len().min(3)].join("\n")
        );
    }

    /// Чем ломали в эталоне: `-` мир, `hand` пустая рука, иначе `предмет;зачарование=уровень`.
    fn held(items: &Items, spec: &str) -> Option<Held> {
        if spec == "-" {
            return None;
        }
        let mut parts = spec.split(';');
        let item = parts.next().filter(|&name| name != "hand");
        let item = item.map(|name| items.id(&format!("minecraft:{name}")).unwrap());
        let enchantments = parts
            .map(|p| {
                let (name, level) = p.split_once('=').unwrap();
                (format!("minecraft:{name}"), level.parse().unwrap())
            })
            .collect();
        Some(Held { item, enchantments })
    }

    #[test]
    fn block_loot_matches_vanilla() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let blocks = BlockData::load(&data).unwrap();
        let golden = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/block_loot.txt"
        ))
        .unwrap();

        let mut failures = Vec::new();
        let (mut cases, mut sequences) = (0, 0);
        for line in golden.lines() {
            let mut parts = line.split(' ');
            let first = parts.next().unwrap();
            if first == "sequence" {
                let seed: i64 = parts.next().unwrap().parse().unwrap();
                let name = parts.next().unwrap();
                let mut random = crate::sequences::create(seed, name, Default::default());
                for expected in parts {
                    assert_eq!(
                        random.next_int(),
                        expected.parse::<i32>().unwrap(),
                        "{line}"
                    );
                }
                sequences += 1;
                continue;
            }
            let state: StateId = first.parse().unwrap();
            let seed: i64 = parts.next().unwrap().parse().unwrap();
            let mut random = XoroshiroRandom::new(seed);
            let above = parts.next().unwrap().parse().unwrap();
            let below = parts.next().unwrap().parse().unwrap();
            let held = held(&items, parts.next().unwrap());
            let broken = Broken {
                data: &blocks,
                state,
                above,
                below,
                by: held.as_ref(),
                explosion: None,
                nbt: None,
            };
            let stacks = loot
                .block_table(&broken)
                .map_or_else(Vec::new, |(_, table)| {
                    loot.block_drops(&items, table, &broken, &mut random)
                });
            cases += 1;

            let expected: Vec<_> = parts
                .map(|p| {
                    let f: Vec<&str> = p.split(':').collect();
                    let count: i32 = f[2].parse().unwrap();
                    let wire = components(&loot, &unhex(f[3]));
                    (format!("{}:{}", f[0], f[1]), count, wire)
                })
                .collect();
            let actual: Vec<_> = stacks
                .iter()
                .map(|s| {
                    let mut wire = Writer::new();
                    wire.varint(s.components.added.len() as i32);
                    wire.varint(s.components.removed.len() as i32);
                    for (kind, value) in &s.components.added {
                        wire.varint(*kind);
                        wire.bytes(value);
                    }
                    let wire = components(&loot, &wire.into_vec());
                    (items.name(s.item).to_string(), s.count, wire)
                })
                .collect();
            if actual != expected {
                let name = blocks.reg.name(state);
                failures.push(format!(
                    "{name} {state} seed {seed} выше {above} ниже {below}\n  ваниль {expected:?}\n  у нас {actual:?}"
                ));
            }
        }
        assert!(
            cases > 7000 && sequences > 5,
            "мало случаев: {cases}, {sequences}"
        );
        assert!(
            failures.is_empty(),
            "{} из {cases} расхождений:\n{}",
            failures.len(),
            failures[..failures.len().min(12)].join("\n")
        );
    }
}
