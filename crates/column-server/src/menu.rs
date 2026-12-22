//! Клики по слотам открытого хранилища (`AbstractContainerMenu.doClick`). Здесь только перестановка
//! предметов: чей это сундук и кому слать изменения, решает вызывающий.
//!
//! Слоты меню идут в порядке ванили: сначала само хранилище, за ним основная часть инвентаря (27)
//! и полоска быстрого доступа (9).

use crate::items::Stack;
use std::collections::BTreeSet;

/// Основная часть инвентаря и полоска под ней.
pub const PLAYER_SLOTS: usize = 36;
const HOTBAR_AT: usize = 27;
/// Номер второй руки в кликах обмена.
const OFFHAND_BUTTON: i32 = 40;
/// Щелчок мимо окна.
pub const OUTSIDE: i32 = -999;

/// `ContainerInput`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Pickup,
    QuickMove,
    Swap,
    Clone,
    Throw,
    QuickCraft,
    PickupAll,
}

impl Input {
    pub fn from_id(id: i32) -> Option<Self> {
        Some(match id {
            0 => Self::Pickup,
            1 => Self::QuickMove,
            2 => Self::Swap,
            3 => Self::Clone,
            4 => Self::Throw,
            5 => Self::QuickCraft,
            6 => Self::PickupAll,
            _ => return None,
        })
    }
}

/// Растаскивание стопки по слотам с зажатой кнопкой.
#[derive(Default)]
pub struct Drag {
    stage: i32,
    kind: i32,
    slots: BTreeSet<usize>,
}

impl Drag {
    fn reset(&mut self) {
        self.stage = 0;
        self.slots.clear();
    }
}

/// Все, чего касается один клик.
pub struct Menu<'a> {
    /// Хранилище, инвентарь и полоска одним списком.
    pub slots: &'a mut [Option<Stack>],
    /// Сколько первых слотов занимает хранилище.
    pub container: usize,
    pub offhand: &'a mut Option<Stack>,
    pub carried: &'a mut Option<Stack>,
    pub drag: &'a mut Drag,
    /// Выбранная ячейка полоски: туда сначала докладывают возвращенное.
    pub selected: usize,
    /// Наибольшая стопка этого предмета.
    pub max_stack: &'a dyn Fn(&Stack) -> i32,
    /// Можно ли положить предмет в слот хранилища (в шалкер не кладут шалкер).
    pub accepts: &'a dyn Fn(&Stack) -> bool,
    /// Выброшенное из окна.
    pub dropped: Vec<Stack>,
}

fn count(stack: &Option<Stack>) -> i32 {
    stack.as_ref().map_or(0, |s| s.count)
}

/// Отделяет до `amount` предметов (`Stack.split`).
fn split(stack: &mut Option<Stack>, amount: i32) -> Option<Stack> {
    let source = stack.as_mut()?;
    let taken = amount.min(source.count);
    if taken <= 0 {
        return None;
    }
    let mut part = source.clone();
    part.count = taken;
    source.count -= taken;
    if source.count == 0 {
        *stack = None;
    }
    Some(part)
}

impl Menu<'_> {
    /// Наибольшая стопка предмета в слоте: ограничение слота у ванили 99.
    fn limit(&self, stack: &Stack) -> i32 {
        (self.max_stack)(stack).min(99)
    }

    fn may_place(&self, slot: usize, stack: &Stack) -> bool {
        slot >= self.container || (self.accepts)(stack)
    }

    /// `safeInsert`: кладет в слот до `amount` предметов, возвращает остаток.
    fn insert(&mut self, slot: usize, mut stack: Option<Stack>, amount: i32) -> Option<Stack> {
        let input = stack.as_ref()?;
        if !self.may_place(slot, input) {
            return stack;
        }
        let moved = amount
            .min(input.count)
            .min(self.limit(input) - count(&self.slots[slot]));
        if moved <= 0 {
            return stack;
        }
        match &mut self.slots[slot] {
            None => self.slots[slot] = split(&mut stack, moved),
            Some(held) if held.same(input) => {
                held.count += moved;
                split(&mut stack, moved);
            }
            Some(_) => {}
        }
        stack
    }

    /// `moveItemStackTo`: сначала докладывает в такие же стопки, потом в первый пустой слот.
    /// Возвращает, переложено ли хоть что-то.
    fn move_to(
        &mut self,
        stack: &mut Option<Stack>,
        from: usize,
        to: usize,
        backwards: bool,
    ) -> bool {
        let order = |i: usize| if backwards { to - 1 - i } else { from + i };
        let mut changed = false;
        if stack.as_ref().is_some_and(|s| (self.max_stack)(s) > 1) {
            for i in 0..to - from {
                let slot = order(i);
                let Some(moving) = stack.as_mut() else {
                    break;
                };
                let limit = self.slots[slot].as_ref().map_or(0, |t| self.limit(t));
                let Some(target) = self.slots[slot].as_mut().filter(|t| moving.same(t)) else {
                    continue;
                };
                let total = target.count + moving.count;
                if total <= limit {
                    target.count = total;
                    *stack = None;
                    changed = true;
                } else if target.count < limit {
                    moving.count -= limit - target.count;
                    target.count = limit;
                    changed = true;
                }
            }
        }
        if let Some(moving) = stack.as_ref() {
            let limit = self.limit(moving);
            let free = (0..to - from)
                .map(order)
                .find(|&slot| self.slots[slot].is_none() && self.may_place(slot, moving));
            if let Some(slot) = free {
                self.slots[slot] = split(stack, limit);
                changed = true;
            }
        }
        changed
    }

    /// `quickMoveStack` хранилищ: из хранилища в инвентарь с конца, обратно с начала. Возвращает
    /// стопку, какой она была, если что-то переложено.
    fn quick_move(&mut self, slot: usize) -> Option<Stack> {
        let before = self.slots[slot].clone()?;
        let mut moving = self.slots[slot].take();
        let changed = if slot < self.container {
            let end = self.slots.len();
            self.move_to(&mut moving, self.container, end, true)
        } else {
            self.move_to(&mut moving, 0, self.container, false)
        };
        self.slots[slot] = moving;
        changed.then_some(before)
    }

    /// `canItemQuickReplace` без учета размера: слот пуст или в нем такое же.
    fn can_replace(&self, slot: usize, stack: &Stack) -> bool {
        match &self.slots[slot] {
            Some(held) => stack.same(held) && held.count <= (self.max_stack)(stack),
            None => true,
        }
    }

    fn quick_craft(&mut self, slot: i32, button: i32, creative: bool) {
        let expected = self.drag.stage;
        self.drag.stage = button & 3;
        if (expected != 1 || self.drag.stage != 2) && expected != self.drag.stage {
            self.drag.reset();
            return;
        }
        let Some(carried) = self.carried.clone() else {
            self.drag.reset();
            return;
        };
        match self.drag.stage {
            0 => {
                self.drag.kind = button >> 2 & 3;
                if self.drag.kind < 2 || self.drag.kind == 2 && creative {
                    self.drag.stage = 1;
                    self.drag.slots.clear();
                } else {
                    self.drag.reset();
                }
            }
            1 => {
                let Some(slot) = self.index(slot) else {
                    return;
                };
                if self.can_replace(slot, &carried)
                    && self.may_place(slot, &carried)
                    && (self.drag.kind == 2 || carried.count > self.drag.slots.len() as i32)
                {
                    self.drag.slots.insert(slot);
                }
            }
            2 => {
                if self.drag.slots.len() == 1 {
                    let only = self.drag.slots.first().copied();
                    let kind = self.drag.kind;
                    self.drag.reset();
                    if let Some(only) = only {
                        self.click(only as i32, kind, Input::Pickup, creative);
                    }
                    return;
                }
                if !self.drag.slots.is_empty() {
                    self.spread(&carried);
                }
                self.drag.reset();
            }
            _ => self.drag.reset(),
        }
    }

    /// Раскладывает стопку по отмеченным слотам.
    fn spread(&mut self, source: &Stack) {
        let slots: Vec<usize> = self.drag.slots.iter().copied().collect();
        let size = slots.len() as i32;
        let each = match self.drag.kind {
            0 => source.count / size,
            1 => 1,
            _ => (self.max_stack)(source),
        };
        let mut remaining = source.count;
        for slot in slots {
            if self.can_replace(slot, source)
                && self.may_place(slot, source)
                && (self.drag.kind == 2 || source.count >= size)
            {
                let carry = count(&self.slots[slot]);
                let placed = (each + carry).min(self.limit(source));
                remaining -= placed - carry;
                let mut stack = source.clone();
                stack.count = placed;
                self.slots[slot] = (placed > 0).then_some(stack);
            }
        }
        *self.carried = (remaining > 0).then(|| Stack {
            count: remaining,
            ..source.clone()
        });
    }

    fn index(&self, slot: i32) -> Option<usize> {
        usize::try_from(slot).ok().filter(|&i| i < self.slots.len())
    }

    /// Щелчок левой (`button` 0) или правой (1) кнопкой по слоту.
    fn pickup(&mut self, slot: usize, button: i32) {
        let primary = button == 0;
        let Some(clicked) = self.slots[slot].clone() else {
            if let Some(carried) = self.carried.take() {
                let amount = if primary { carried.count } else { 1 };
                *self.carried = self.insert(slot, Some(carried), amount);
            }
            return;
        };
        let Some(carried) = self.carried.clone() else {
            let amount = if primary {
                clicked.count
            } else {
                (clicked.count + 1) / 2
            };
            *self.carried = split(&mut self.slots[slot], amount);
            return;
        };
        if self.may_place(slot, &carried) {
            if clicked.same(&carried) {
                let amount = if primary { carried.count } else { 1 };
                let held = self.carried.take();
                *self.carried = self.insert(slot, held, amount);
            } else if carried.count <= self.limit(&carried) {
                *self.carried = self.slots[slot].replace(carried);
            }
        } else if clicked.same(&carried) {
            // взять можно только всю стопку слота и только если влезает в руку
            let room = (self.max_stack)(&carried) - carried.count;
            if let Some(taken) = split(&mut self.slots[slot], clicked.count.min(room))
                && let Some(held) = self.carried.as_mut()
            {
                held.count += taken.count;
            }
        }
    }

    /// Цифра или клавиша второй руки над слотом.
    fn swap(&mut self, slot: usize, button: i32) {
        let hand = self.container + HOTBAR_AT + button as usize;
        let source = if button == OFFHAND_BUTTON {
            self.offhand.clone()
        } else {
            self.slots[hand].clone()
        };
        let target = self.slots[slot].clone();
        let set_hand = |menu: &mut Self, stack: Option<Stack>| {
            if button == OFFHAND_BUTTON {
                *menu.offhand = stack;
            } else {
                menu.slots[hand] = stack;
            }
        };
        let Some(source) = source else {
            if let Some(target) = target {
                set_hand(self, Some(target));
                self.slots[slot] = None;
            }
            return;
        };
        if !self.may_place(slot, &source) {
            return;
        }
        let limit = self.limit(&source);
        if source.count > limit {
            let mut rest = Some(source);
            self.slots[slot] = split(&mut rest, limit);
            set_hand(self, rest);
            if let Some(target) = target {
                self.add(target);
            }
        } else {
            set_hand(self, target);
            self.slots[slot] = Some(source);
        }
    }

    /// `Inventory.add` в творческом режиме: что не влезло, пропадает.
    fn add(&mut self, stack: Stack) {
        let limit = self.limit(&stack);
        let hotbar = self.container + HOTBAR_AT;
        let all = (hotbar..self.slots.len()).chain(self.container..hotbar);
        let mut left = Some(stack);
        // сначала в такие же неполные стопки: выбранная ячейка, вторая рука, весь инвентарь
        for place in [Some(hotbar + self.selected), None]
            .into_iter()
            .chain(all.clone().map(Some))
        {
            let Some(moving) = left.as_ref() else {
                return;
            };
            let target = match place {
                Some(slot) => &mut self.slots[slot],
                None => &mut *self.offhand,
            };
            if let Some(held) = target
                .as_mut()
                .filter(|t| moving.same(t) && t.count < limit)
            {
                let moved = moving.count.min(limit - held.count);
                held.count += moved;
                split(&mut left, moved);
            }
        }
        for slot in all {
            if self.slots[slot].is_none() {
                self.slots[slot] = split(&mut left, limit);
            }
        }
    }

    fn throw(&mut self, slot: usize, button: i32) {
        let amount = if button == 0 {
            1
        } else {
            count(&self.slots[slot])
        };
        let Some(mut thrown) = split(&mut self.slots[slot], amount) else {
            return;
        };
        self.dropped.push(thrown.clone());
        if button == 1 {
            while self.slots[slot]
                .as_ref()
                .is_some_and(|s| s.item == thrown.item)
            {
                let Some(next) = split(&mut self.slots[slot], amount) else {
                    break;
                };
                thrown = next;
                self.dropped.push(thrown.clone());
            }
        }
    }

    /// Двойной щелчок: собирает в руку такие же предметы отовсюду, сначала неполные стопки.
    fn gather(&mut self, slot: usize, button: i32) {
        let Some(carried) = self.carried.as_ref() else {
            return;
        };
        if self.slots[slot].is_some() {
            return;
        }
        let mut carried = carried.clone();
        let limit = (self.max_stack)(&carried);
        let len = self.slots.len();
        for pass in 0..2 {
            for i in 0..len {
                let at = if button == 0 { i } else { len - 1 - i };
                if carried.count >= limit {
                    break;
                }
                let Some(found) = self.slots[at].as_ref() else {
                    continue;
                };
                if !carried.same(found) || found.count > limit || pass == 0 && found.count == limit
                {
                    continue;
                }
                let amount = found.count.min(limit - carried.count);
                if let Some(taken) = split(&mut self.slots[at], amount) {
                    carried.count += taken.count;
                }
            }
        }
        *self.carried = Some(carried);
    }

    /// Один клик. `creative` разрешает копирование средней кнопкой.
    pub fn click(&mut self, slot: i32, button: i32, input: Input, creative: bool) {
        if input == Input::QuickCraft {
            self.quick_craft(slot, button, creative);
            return;
        }
        if self.drag.stage != 0 {
            self.drag.reset();
            return;
        }
        let buttons = button == 0 || button == 1;
        match input {
            Input::Pickup | Input::QuickMove if buttons => {
                if slot == OUTSIDE {
                    let amount = if button == 0 { count(self.carried) } else { 1 };
                    if let Some(stack) = split(self.carried, amount) {
                        self.dropped.push(stack);
                    }
                    return;
                }
                let Some(slot) = self.index(slot) else {
                    return;
                };
                if input == Input::QuickMove {
                    // пока в слоте остается тот же предмет, переносится снова
                    let mut moved = self.quick_move(slot);
                    while let Some(before) = moved {
                        if !self.slots[slot]
                            .as_ref()
                            .is_some_and(|s| s.item == before.item)
                        {
                            break;
                        }
                        moved = self.quick_move(slot);
                    }
                } else {
                    self.pickup(slot, button);
                }
            }
            Input::Swap if (0..9).contains(&button) || button == OFFHAND_BUTTON => {
                if let Some(slot) = self.index(slot) {
                    self.swap(slot, button);
                }
            }
            Input::Clone if creative && self.carried.is_none() => {
                if let Some(stack) = self.index(slot).and_then(|i| self.slots[i].as_ref()) {
                    *self.carried = Some(Stack {
                        count: (self.max_stack)(stack),
                        ..stack.clone()
                    });
                }
            }
            Input::Throw if self.carried.is_none() => {
                if let Some(slot) = self.index(slot) {
                    self.throw(slot, button);
                }
            }
            Input::PickupAll => {
                if let Some(slot) = self.index(slot) {
                    self.gather(slot, button);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use column_protocol::item::Patch;
    use std::collections::HashMap;

    /// `-` или `предмет,количество,вариант`; вариант 1 это стопка со своим именем.
    fn stack(text: &str) -> Option<Stack> {
        if text == "-" {
            return None;
        }
        let v: Vec<i32> = text.split(',').map(|s| s.parse().unwrap()).collect();
        let mut stack = Stack::new(v[0], v[1]);
        if v[2] == 1 {
            stack.components = Patch {
                added: vec![(5, b"a".to_vec())],
                removed: Vec::new(),
            };
        }
        Some(stack)
    }

    #[test]
    fn clicks_match_vanilla() {
        let golden = include_str!("../tests/golden/menus.txt");
        let mut lines = golden.lines();
        // `items номер:стопка:кладется_в_шалкер ...`
        let palette: HashMap<i32, (i32, bool)> = lines
            .next()
            .unwrap()
            .split(' ')
            .skip(1)
            .map(|entry| {
                let v: Vec<i32> = entry.split(':').map(|s| s.parse().unwrap()).collect();
                (v[0], (v[1], v[2] == 1))
            })
            .collect();
        let max_stack = |s: &Stack| palette[&s.item].0;
        let (mut checked, mut failures) = (0, Vec::new());
        for line in lines {
            // `случай вид ячейка | слоты o= c= | щелчок кнопка тип: изменения ; ...`
            let parts: Vec<&str> = line.split(" |").collect();
            let [head, start, clicks] = parts[..] else {
                panic!("строка эталона: {line}");
            };
            let head: Vec<usize> = head.split(' ').map(|s| s.parse().unwrap()).collect();
            let (case, kind, selected) = (head[0], head[1], head[2]);
            let container = [27, 54, 27, 5, 9][kind];
            let mut slots = vec![None; container + PLAYER_SLOTS];
            let (mut offhand, mut carried) = (None, None);
            for entry in start.split(' ').filter(|s| !s.is_empty()) {
                let (key, value) = entry.split_once('=').unwrap();
                match key {
                    "o" => offhand = stack(value),
                    "c" => carried = stack(value),
                    _ => slots[key.parse::<usize>().unwrap()] = stack(value),
                }
            }
            let accepts = |s: &Stack| kind != 2 || palette[&s.item].1;
            let mut drag = Drag::default();
            checked += 1;
            for (step, click) in clicks.split(" ;").filter(|s| !s.is_empty()).enumerate() {
                let (what, expected) = click.split_once(':').unwrap();
                let what: Vec<i32> = what.trim().split(' ').map(|s| s.parse().unwrap()).collect();
                let before = (slots.clone(), offhand.clone(), carried.clone());
                let mut menu = Menu {
                    slots: &mut slots,
                    container,
                    offhand: &mut offhand,
                    carried: &mut carried,
                    drag: &mut drag,
                    selected,
                    max_stack: &max_stack,
                    accepts: &accepts,
                    dropped: Vec::new(),
                };
                menu.click(what[0], what[1], Input::from_id(what[2]).unwrap(), true);
                let dropped = std::mem::take(&mut menu.dropped);
                let mut want = before.clone();
                let mut want_dropped = Vec::new();
                for entry in expected.split(' ').filter(|s| !s.is_empty()) {
                    let (key, value) = entry.split_once('=').unwrap();
                    match key {
                        "o" => want.1 = stack(value),
                        "c" => want.2 = stack(value),
                        "d" => want_dropped.extend(stack(value)),
                        _ => want.0[key.parse::<usize>().unwrap()] = stack(value),
                    }
                }
                let got = (slots.clone(), offhand.clone(), carried.clone());
                if got != want || dropped != want_dropped {
                    let diff: Vec<String> = (0..slots.len())
                        .filter(|&i| got.0[i] != want.0[i])
                        .map(|i| {
                            format!(
                                "  слот {i}: было {:?}, ваниль {:?}, сервер {:?}",
                                before.0[i], want.0[i], got.0[i]
                            )
                        })
                        .collect();
                    failures.push(format!(
                        "случай {case} меню {kind} щелчок {step} {what:?}\n{}\n  рука {:?} / {:?}, \
                         вторая {:?} / {:?}, выброшено {want_dropped:?} / {dropped:?}",
                        diff.join("\n"),
                        want.2,
                        got.2,
                        want.1,
                        got.1
                    ));
                    break;
                }
            }
        }
        assert!(
            failures.is_empty(),
            "расхождений {} из {checked}:\n{}",
            failures.len(),
            failures[..failures.len().min(5)].join("\n")
        );
    }
}
