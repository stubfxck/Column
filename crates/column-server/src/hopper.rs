//! Как вещи переходят между ящиками (`HopperBlockEntity`): чистая работа над списками слотов.
//! Мир за ней один вопрос: что за ящик стоит в клетке.

use crate::items::{Items, Stack};
use crate::placement::{DOWN, Pos, UP, offset};
use crate::registries::Registries;
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::{FxHashMap, FxHashSet};
use std::collections::HashMap;

/// Тиков между перекладываниями воронки.
const PAUSE: i32 = 8;

/// Чей это ящик: у кого-то есть стороны и запреты.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Hopper,
    Shulker,
    Furnace,
    /// Полка с выемками: по книге на выемку.
    Bookshelf,
    /// Проигрыватель: одна пластинка.
    Jukebox,
    Brewing,
    /// Крафтер и маска выключенных ячеек.
    Crafter(u16),
    /// Компостер, который еще принимает (полный ждет без ячеек).
    Compost,
    /// Компостер с готовой мукой.
    Composted,
}

/// Пластинка: номер песни в реестре и сигнал компаратора.
#[derive(Clone, Copy)]
pub struct Record {
    pub song: i32,
    /// Длина песни в тиках.
    pub ticks: i64,
}

/// Какие вещи берут особые ящики.
pub struct Goods {
    /// Ингредиенты варки (`PotionBrewing.isIngredient`).
    ingredients: FxHashSet<i32>,
    /// Топливо варочной стойки.
    brew_fuel: FxHashSet<i32>,
    /// Зелья и пузырек.
    bottles: [i32; 4],
    books: FxHashSet<i32>,
    /// Шанс поднять уровень компостера.
    pub compost: FxHashMap<i32, f32>,
    pub records: FxHashMap<i32, Record>,
    /// Сигнал компаратора пластинок по имени предмета.
    pub record_signals: HashMap<String, u8>,
    pub bone_meal: i32,
    /// Козьи рога по имени инструмента.
    pub horns: HashMap<String, Horn>,
}

/// Инструмент рога: что звучит, как далеко слышно и сколько тиков рог остывает.
pub struct Horn {
    pub sound: String,
    pub range: f32,
    pub ticks: i32,
}

impl Goods {
    pub fn load(data: &DataDir, registries: &Registries, items: &Items) -> Result<Self, String> {
        let id = |name: &str| registries.id("item", name);
        let tag = |name: &str| -> Result<FxHashSet<i32>, String> {
            let members = registries.tag("item", name);
            let members = members.ok_or_else(|| format!("нет тега предметов {name}"))?;
            Ok(members.iter().copied().collect())
        };
        let mut ingredients = FxHashSet::default();
        let mut compost = FxHashMap::default();
        for line in data.derived("holders")?.lines() {
            let fail = || format!("holders.txt: {line}");
            match line.split(' ').collect::<Vec<_>>()[..] {
                ["ingredient", item] => {
                    ingredients.insert(id(item)?);
                }
                ["compost", item, chance] => {
                    compost.insert(id(item)?, chance.parse().map_err(|_| fail())?);
                }
                _ => return Err(fail()),
            }
        }
        let mut records = FxHashMap::default();
        let mut record_signals = HashMap::new();
        for (item, name) in items.records() {
            let song = registries.id("jukebox_song", name)?;
            let file = name.trim_start_matches("minecraft:");
            let path = data
                .root()
                .join(format!("data/minecraft/jukebox_song/{file}.json"));
            let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
            let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let signal = json["comparator_output"].as_u64().unwrap_or(0) as u8;
            record_signals.insert(items.name(item).to_string(), signal);
            let seconds = json["length_in_seconds"].as_f64().unwrap_or(0.0);
            let ticks = (seconds as f32 * 20.0).ceil() as i64;
            records.insert(item, Record { song, ticks });
        }
        let mut horns = HashMap::new();
        for (name, _) in registries.entries("instrument") {
            let file = name.trim_start_matches("minecraft:");
            let path = data
                .root()
                .join(format!("data/minecraft/instrument/{file}.json"));
            let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
            let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let horn = Horn {
                sound: json["sound_event"].as_str().unwrap_or_default().to_string(),
                range: json["range"].as_f64().unwrap_or(0.0) as f32,
                ticks: (json["use_duration"].as_f64().unwrap_or(0.0) as f32 * 20.0).floor() as i32,
            };
            horns.insert(name.to_string(), horn);
        }
        Ok(Self {
            horns,
            ingredients,
            brew_fuel: tag("minecraft:brewing_fuel")?,
            bottles: [
                id("minecraft:potion")?,
                id("minecraft:splash_potion")?,
                id("minecraft:lingering_potion")?,
                id("minecraft:glass_bottle")?,
            ],
            books: tag("minecraft:bookshelf_books")?,
            compost,
            records,
            record_signals,
            bone_meal: id("minecraft:bone_meal")?,
        })
    }
}

/// Содержимое ящика, как его видят воронки и выбрасыватели.
#[derive(Clone, Debug)]
pub struct Bin {
    pub kind: Kind,
    pub slots: Vec<Option<Stack>>,
    /// `TransferCooldown`; только у воронки.
    pub cooldown: i32,
    /// Тик мира, когда воронка работала в последний раз.
    pub ticked: i64,
}

impl Bin {
    pub fn new(kind: Kind, slots: Vec<Option<Stack>>) -> Self {
        Self {
            kind,
            slots,
            cooldown: -1,
            ticked: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// Все слоты полны доверху (`inventoryFull`).
    fn full(&self, items: &Items) -> bool {
        self.slots
            .iter()
            .all(|s| s.as_ref().is_some_and(|s| s.count == items.max_stack(s)))
    }

    /// `getSlotsForFace`: у печи свои слоты с каждой стороны.
    fn slots_from(&self, side: Pos) -> Vec<usize> {
        match self.kind {
            Kind::Furnace if side == DOWN => vec![2, 1],
            Kind::Furnace if side == UP => vec![0],
            Kind::Furnace => vec![1],
            Kind::Brewing if side == UP => vec![3],
            Kind::Brewing if side == DOWN => vec![0, 1, 2, 3],
            Kind::Brewing => vec![0, 1, 2, 4],
            Kind::Compost if side != UP => Vec::new(),
            Kind::Composted if side != DOWN => Vec::new(),
            _ => (0..self.slots.len()).collect(),
        }
    }
}

/// Правила вещей, нужные ящикам.
pub trait Rules {
    fn items(&self) -> &Items;
    /// Горит ли в печи.
    fn is_fuel(&self, item: i32) -> bool;
    fn is_bucket(&self, item: i32) -> bool;
    fn is_water_bucket(&self, item: i32) -> bool;
    fn is_shulker_box(&self, item: i32) -> bool;
    fn goods(&self) -> &Goods;
}

/// `canPlaceItem` и `canPlaceItemThroughFace`.
pub fn accepts(rules: &impl Rules, bin: &Bin, slot: usize, stack: &Stack) -> bool {
    match bin.kind {
        Kind::Shulker => !rules.is_shulker_box(stack.item),
        Kind::Furnace if slot == 2 => false,
        Kind::Furnace if slot == 1 => {
            let bucket = bin.slots[1]
                .as_ref()
                .is_some_and(|s| rules.is_bucket(s.item));
            rules.is_fuel(stack.item) || rules.is_bucket(stack.item) && !bucket
        }
        Kind::Bookshelf => bin.slots[slot].is_none() && rules.goods().books.contains(&stack.item),
        Kind::Jukebox => {
            bin.slots[slot].is_none() && rules.goods().records.contains_key(&stack.item)
        }
        Kind::Brewing => {
            let goods = rules.goods();
            match slot {
                3 => goods.ingredients.contains(&stack.item),
                4 => goods.brew_fuel.contains(&stack.item),
                _ => bin.slots[slot].is_none() && goods.bottles.contains(&stack.item),
            }
        }
        Kind::Crafter(off) => crafter_accepts(rules, bin, off, slot),
        Kind::Compost => rules.goods().compost.contains_key(&stack.item),
        Kind::Composted => false,
        _ => true,
    }
}

/// `CrafterBlockEntity.canPlaceItem`: вещи раскладываются поровну, поэтому стопка не растет, пока
/// дальше есть пустая или меньшая такая же ячейка.
fn crafter_accepts(rules: &impl Rules, bin: &Bin, off: u16, slot: usize) -> bool {
    let disabled = |i: usize| off >> i & 1 != 0;
    if disabled(slot) {
        return false;
    }
    let Some(held) = &bin.slots[slot] else {
        return true;
    };
    held.count < rules.items().max_stack(held)
        && !(slot + 1..bin.slots.len()).any(|i| {
            !disabled(i)
                && bin.slots[i]
                    .as_ref()
                    .is_none_or(|s| s.count < held.count && s.same(held))
        })
}

/// `canTakeItemThroughFace`: снизу из топливного слота печи берут только ведра.
fn gives(rules: &impl Rules, bin: &Bin, slot: usize, stack: &Stack, side: Pos) -> bool {
    match bin.kind {
        Kind::Furnace => {
            side != DOWN
                || slot != 1
                || rules.is_water_bucket(stack.item)
                || rules.is_bucket(stack.item)
        }
        Kind::Brewing => slot != 3 || stack.item == rules.goods().bottles[3],
        Kind::Compost => false,
        Kind::Composted => side == DOWN && stack.item == rules.goods().bone_meal,
        _ => true,
    }
}

/// `HopperBlockEntity.addItem`: кладет стопку в ящик со стороны `side`, возвращает, что не
/// влезло. `from` это тик воронки, из которой кладут.
pub fn insert(
    rules: &impl Rules,
    into: &mut Bin,
    mut stack: Stack,
    side: Option<Pos>,
    from: Option<i64>,
) -> Option<Stack> {
    let slots = match side {
        Some(side) => into.slots_from(side),
        None => (0..into.slots.len()).collect(),
    };
    let items = rules.items();
    for slot in slots {
        if !accepts(rules, into, slot, &stack) {
            continue;
        }
        let was_empty = into.is_empty();
        let max = items.max_stack(&stack);
        let (moved, left) = match &mut into.slots[slot] {
            empty @ None => {
                *empty = Some(stack.clone());
                (true, 0)
            }
            Some(held) if held.count <= items.max_stack(held) && held.same(&stack) => {
                let count = stack.count.min(max - held.count);
                held.count += count.max(0);
                (count > 0, stack.count - count.max(0))
            }
            Some(_) => (false, stack.count),
        };
        stack.count = left;
        // пустая воронка, получив вещь, выжидает; соседка по цепочке на тик меньше
        if moved && was_empty && into.kind == Kind::Hopper && into.cooldown <= PAUSE {
            let early = from.is_some_and(|from| into.ticked >= from);
            into.cooldown = PAUSE - i32::from(early);
        }
        if stack.count == 0 {
            return None;
        }
    }
    Some(stack)
}

/// Перекладывает одну вещь из слота `slot` ящика `from` в `into`.
fn transfer(
    rules: &impl Rules,
    from: &mut Bin,
    slot: usize,
    into: &mut Bin,
    side: Option<Pos>,
) -> bool {
    let Some(held) = &from.slots[slot] else {
        return false;
    };
    let mut one = held.clone();
    one.count = 1;
    let ticked = (from.kind == Kind::Hopper).then_some(from.ticked);
    if insert(rules, into, one, side, ticked).is_some() {
        return false;
    }
    let held = &mut from.slots[slot];
    if let Some(stack) = held {
        stack.count -= 1;
        if stack.count == 0 {
            *held = None;
        }
    }
    true
}

/// `ejectItems`: одна вещь из воронки туда, куда она смотрит; `facing`: направление носика.
pub fn push(rules: &impl Rules, hopper: &mut Bin, into: &mut Bin, facing: Pos) -> bool {
    let side = (-facing.0, -facing.1, -facing.2);
    let items = rules.items();
    let room = into.slots_from(side).into_iter().any(|slot| {
        let held = into.slots[slot].as_ref();
        held.is_none_or(|s| s.count < items.max_stack(s))
    });
    room && (0..hopper.slots.len()).any(|slot| transfer(rules, hopper, slot, into, Some(side)))
}

/// `suckInItems` из ящика: одна вещь из того, что над воронкой.
pub fn pull(rules: &impl Rules, hopper: &mut Bin, source: &mut Bin) -> bool {
    // проигрыватель отдает пластинку только тому, у кого есть пустая ячейка
    if source.kind == Kind::Jukebox && hopper.slots.iter().all(Option::is_some) {
        return false;
    }
    source.slots_from(DOWN).into_iter().any(|slot| {
        let held = source.slots[slot].as_ref();
        held.is_some_and(|s| gives(rules, source, slot, s, DOWN))
            && transfer(rules, source, slot, hopper, None)
    })
}

/// Ящики мира для одного тика воронки.
pub trait Yard: Rules {
    /// Ящик в клетке, если он там есть.
    fn bin(&mut self, pos: Pos) -> Option<Bin>;
    fn store(&mut self, pos: Pos, bin: Bin);
    /// Всасывает лежащие над воронкой вещи, когда ящика над ней нет.
    fn gather(&mut self, pos: Pos, hopper: &mut Bin) -> bool;
}

/// `pushItemsTick`: отсчитывает паузу и перекладывает. Возвращает, менялись ли слоты.
pub fn tick(
    yard: &mut impl Yard,
    pos: Pos,
    facing: Pos,
    enabled: bool,
    hopper: &mut Bin,
    now: i64,
) -> bool {
    hopper.cooldown -= 1;
    hopper.ticked = now;
    if hopper.cooldown > 0 {
        return false;
    }
    hopper.cooldown = 0;
    if !enabled {
        return false;
    }
    let mut changed = false;
    if !hopper.is_empty() {
        let front = offset(pos, facing);
        if let Some(mut into) = yard.bin(front)
            && push(yard, hopper, &mut into, facing)
        {
            yard.store(front, into);
            changed = true;
        }
    }
    if !hopper.full(yard.items()) {
        let above = offset(pos, UP);
        match yard.bin(above) {
            Some(mut source) => {
                if pull(yard, hopper, &mut source) {
                    yard.store(above, source);
                    changed = true;
                }
            }
            None => changed |= yard.gather(pos, hopper),
        }
    }
    if changed {
        hopper.cooldown = PAUSE;
    }
    changed
}

#[cfg(test)]
mod tests;
