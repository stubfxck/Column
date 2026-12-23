//! Как вещи переходят между ящиками (`HopperBlockEntity`): чистая работа над списками слотов.
//! Мир за ней один вопрос: что за ящик стоит в клетке.

use crate::items::{Items, Stack};
use crate::placement::{DOWN, Pos, UP, offset};

/// Тиков между перекладываниями воронки.
const PAUSE: i32 = 8;

/// Чей это ящик: у кого-то есть стороны и запреты.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Hopper,
    Shulker,
    Furnace,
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
}

/// `canPlaceItem` и `canPlaceItemThroughFace`.
fn accepts(rules: &impl Rules, bin: &Bin, slot: usize, stack: &Stack) -> bool {
    match bin.kind {
        Kind::Shulker => !rules.is_shulker_box(stack.item),
        Kind::Furnace if slot == 2 => false,
        Kind::Furnace if slot == 1 => {
            let bucket = bin.slots[1]
                .as_ref()
                .is_some_and(|s| rules.is_bucket(s.item));
            rules.is_fuel(stack.item) || rules.is_bucket(stack.item) && !bucket
        }
        _ => true,
    }
}

/// `canTakeItemThroughFace`: снизу из топливного слота печи берут только ведра.
fn gives(rules: &impl Rules, bin: &Bin, slot: usize, stack: &Stack, side: Pos) -> bool {
    bin.kind != Kind::Furnace
        || side != DOWN
        || slot != 1
        || rules.is_water_bucket(stack.item)
        || rules.is_bucket(stack.item)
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
