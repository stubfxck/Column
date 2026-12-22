//! Таблицы добычи сундуков и раздатчиков (`LootTable.fill`): те же броски случайных чисел в том же
//! порядке, что у ванили, поэтому по зерну выходит то же наполнение.
//!
//! Разобраны записи и функции, которые встречаются в этих таблицах; незнакомая ошибка при загрузке.
//! Карты кладов пока остаются чистыми: поиска построек на сервере нет.

use crate::items::{Items, Stack};
use crate::registries::Registries;
use column_protocol::item::Patch;
use column_protocol::wire::Writer;
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use column_worldgen::random::{LegacyRandom, Random};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;

const FOLDERS: [&str; 2] = ["chests", "dispensers"];

enum Number {
    Constant(f32),
    Uniform(Box<Number>, Box<Number>),
}

enum Condition {
    RandomChance(Number),
    /// Биом в месте сундука.
    Biome(Vec<String>),
}

enum Change {
    SetCount(Number, bool),
    SetDamage(Number, bool),
    /// Варианты в порядке тега или реестра и проверка на совместимость с предметом.
    EnchantRandomly(Vec<usize>, bool),
    EnchantWithLevels(Number, Vec<usize>),
    SetEnchantments(Vec<(usize, Number)>, bool),
    SetPotion(String),
    SetStewEffect(Vec<(String, Number)>),
    SetInstrument(Vec<String>),
    SetName(&'static str, Tag),
    SetOminousAmplifier(Number),
    /// Карта остается чистой.
    ExplorationMap,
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
}

struct Entry {
    weight: i32,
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
}

/// Что добыче нужно знать о предмете сверх наибольшей стопки.
#[derive(Default)]
struct ItemInfo {
    max_damage: Option<i32>,
    enchantability: Option<i32>,
    instrument: Option<String>,
    amplifier: Option<i32>,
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
}

pub struct Loot {
    tables: FxHashMap<String, Table>,
    /// В порядке номеров сети.
    enchantments: Vec<Enchantment>,
    info: Vec<ItemInfo>,
    types: Types,
    potions: FxHashMap<String, i32>,
    effects: FxHashMap<String, i32>,
    instruments: FxHashMap<String, i32>,
    book: i32,
    enchanted_book: i32,
    stew: i32,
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
        }
    }
}

/// Случайные числа и место, с которыми наполняется один контейнер.
struct Context<'a> {
    random: LegacyRandom,
    biome: Option<&'a str>,
}

/// `Mth.nextInt`.
fn next_between(random: &mut LegacyRandom, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        random.next_int_bounded(max - min + 1) + min
    }
}

/// `Math.round(float)`.
fn round(value: f32) -> i32 {
    (f64::from(value) + 0.5).floor() as i32
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut LegacyRandom) {
    for i in (2..=list.len()).rev() {
        let to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, to);
    }
}

impl Number {
    fn int(&self, random: &mut LegacyRandom) -> i32 {
        match self {
            Self::Constant(value) => round(*value),
            Self::Uniform(min, max) => {
                let (min, max) = (min.int(random), max.int(random));
                next_between(random, min, max)
            }
        }
    }

    fn float(&self, random: &mut LegacyRandom) -> f32 {
        match self {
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

fn pass(conditions: &[Condition], context: &mut Context) -> bool {
    conditions.iter().all(|condition| match condition {
        Condition::RandomChance(chance) => {
            let chance = chance.float(&mut context.random);
            context.random.next_float() < chance
        }
        Condition::Biome(biomes) => context
            .biome
            .is_some_and(|biome| biomes.iter().any(|b| b == biome)),
    })
}

impl Loot {
    pub fn has(&self, table: &str) -> bool {
        self.tables.contains_key(&full_id(table))
    }

    /// Раскладывает добычу таблицы по пустым слотам. `false`, если такой таблицы нет.
    pub fn fill(
        &self,
        items: &Items,
        table: &str,
        seed: i64,
        biome: Option<&str>,
        slots: &mut [Option<Stack>],
    ) -> bool {
        let Some(table) = self.tables.get(&full_id(table)) else {
            return false;
        };
        let mut context = Context {
            random: LegacyRandom::new(seed),
            biome,
        };
        let mut produced = Vec::new();
        self.run(table, &mut context, &mut Vec::new(), &mut produced);
        // стопки больше положенной режутся на части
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
        let mut free: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].is_none()).collect();
        shuffle(&mut free, &mut context.random);
        split_and_shuffle(&mut drafts, free.len(), &mut context.random);
        for draft in drafts {
            let Some(slot) = free.pop() else {
                break;
            };
            slots[slot] = Some(self.stack(draft));
        }
        true
    }

    /// `getRandomItemsRaw`: функции внешних записей копятся в `chain`, изнутри они идут первыми.
    fn run<'t>(
        &'t self,
        table: &'t Table,
        context: &mut Context,
        chain: &mut Vec<&'t [Function]>,
        out: &mut Vec<Draft>,
    ) {
        chain.push(&table.functions);
        for pool in &table.pools {
            if !pass(&pool.conditions, context) {
                continue;
            }
            let rolls = pool.rolls.int(&mut context.random);
            // удача равна нулю, но бросок дополнительных заходов все равно происходит
            let _ = pool.bonus_rolls.float(&mut context.random);
            chain.push(&pool.functions);
            for _ in 0..rolls {
                self.roll(pool, context, chain, out);
            }
            chain.pop();
        }
        chain.pop();
    }

    fn roll<'t>(
        &'t self,
        pool: &'t Pool,
        context: &mut Context,
        chain: &mut Vec<&'t [Function]>,
        out: &mut Vec<Draft>,
    ) {
        let mut valid = Vec::new();
        let mut total = 0;
        for entry in &pool.entries {
            // качество записи прибавляется к весу с удачей, а она здесь нулевая
            if pass(&entry.conditions, context) && entry.weight > 0 {
                valid.push((entry, entry.weight));
                total += entry.weight;
            }
        }
        if total == 0 {
            return;
        }
        let entry = if let [(only, _)] = valid[..] {
            only
        } else {
            let mut index = context.random.next_int_bounded(total);
            let found = valid.iter().find(|(_, weight)| {
                index -= weight;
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
            Kind::Empty => {}
            Kind::Table(name) => {
                if let Some(table) = self.tables.get(name) {
                    self.run(table, context, chain, out);
                }
            }
            Kind::Inline(table) => self.run(table, context, chain, out),
        }
        chain.pop();
    }

    fn apply(&self, change: &Change, draft: &mut Draft, context: &mut Context) {
        let random = &mut context.random;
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
            Change::EnchantRandomly(options, only_compatible) => {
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
                    *draft = Draft::new(self.enchanted_book);
                }
                upgrade(&mut draft.enchantments, chosen, level);
            }
            Change::EnchantWithLevels(levels, options) => {
                let cost = levels.int(random);
                let chosen = self.select(random, draft.item, cost, options);
                if draft.item == self.book {
                    *draft = Draft::new(self.enchanted_book);
                }
                for (enchantment, level) in chosen {
                    upgrade(&mut draft.enchantments, enchantment, level);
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
            Change::ExplorationMap => {}
        }
    }

    fn info(&self, item: i32) -> &ItemInfo {
        static NONE: ItemInfo = ItemInfo {
            max_damage: None,
            enchantability: None,
            instrument: None,
            amplifier: None,
        };
        usize::try_from(item)
            .ok()
            .and_then(|i| self.info.get(i))
            .unwrap_or(&NONE)
    }

    /// `EnchantmentHelper.selectEnchantment`: что наложил бы стол зачарований за такую цену.
    fn select(
        &self,
        random: &mut LegacyRandom,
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

    fn weighted(&self, random: &mut LegacyRandom, list: &[(usize, i32)]) -> Option<(usize, i32)> {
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
            let mut w = Writer::new();
            w.bool(true);
            w.varint(self.potions.get(potion).copied().unwrap_or(0));
            w.bool(false);
            w.varint(0);
            w.bool(false);
            let tag = Tag::Compound(vec![("potion".into(), Tag::String(potion.clone()))]);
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
        patch.added.sort_by_key(|c| c.0);
        Stack {
            item: draft.item,
            count: draft.count,
            components: patch,
            saved: (!saved.is_empty()).then(|| Arc::new(Tag::Compound(saved))),
        }
    }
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
fn split_and_shuffle(drafts: &mut Vec<Draft>, free: usize, random: &mut LegacyRandom) {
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
            .map(|c| {
                let kind = full_id(c["condition"].as_str().unwrap_or(""));
                match kind.as_str() {
                    "minecraft:random_chance" => {
                        Ok(Condition::RandomChance(self.number(&c["chance"])?))
                    }
                    "minecraft:location_check" => {
                        let biomes = &c["predicate"]["biomes"];
                        Ok(Condition::Biome(names(
                            self.data,
                            "worldgen/biome",
                            biomes,
                        )?))
                    }
                    _ => Err(format!("неизвестное условие {kind}")),
                }
            })
            .collect()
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
        let list = value["functions"].as_array();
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
                    ),
                    "minecraft:enchant_with_levels" => Change::EnchantWithLevels(
                        self.number(&f["levels"])?,
                        self.enchantment_list(&f["options"])?,
                    ),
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
                    "minecraft:exploration_map" => Change::ExplorationMap,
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
            "minecraft:empty" => Kind::Empty,
            "minecraft:loot_table" => match &value["value"] {
                Value::String(name) => Kind::Table(full_id(name)),
                inline => Kind::Inline(Box::new(self.table(inline)?)),
            },
            _ => return Err(format!("неизвестная запись {kind}")),
        };
        Ok(Entry {
            weight: value["weight"].as_i64().map_or(1, |n| n as i32),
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
                    enchantability: number(&c["minecraft:enchantable"]["value"]),
                    instrument: c["minecraft:instrument"].as_str().map(full_id),
                    amplifier: number(&c["minecraft:ominous_bottle_amplifier"]),
                })
            })
            .collect::<Result<_>>()?;
        let component = |name: &str| registries.id("data_component_type", name);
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
        for folder in FOLDERS {
            let dir = root.join("loot_table").join(folder);
            let mut found = Vec::new();
            files(&dir, "", &mut found)?;
            for path in found {
                let json = read_json(&dir.join(format!("{path}.json")))?;
                let name = format!("minecraft:{folder}/{path}");
                let table = parser.table(&json).map_err(|e| format!("{name}: {e}"))?;
                tables.insert(name, table);
            }
        }
        Ok(Self {
            tables,
            enchantments,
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
            },
            potions: ids("potion"),
            effects: ids("mob_effect"),
            instruments: ids("instrument"),
            book: item("minecraft:book")?,
            enchanted_book: item("minecraft:enchanted_book")?,
            stew: item("minecraft:suspicious_stew")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            assert!(loot.fill(&items, table, seed, None, &mut slots), "{table}");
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
}
