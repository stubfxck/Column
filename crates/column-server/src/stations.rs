//! Что получается на точиле и наковальне (`GrindstoneMenu`, `AnvilMenu`).

use column_protocol::text::Text;
use column_protocol::wire::{Reader, Writer};
use column_worldgen::nbt::Tag;

use crate::items::{Items, Stack};
use crate::language::Language;
use crate::loot::Loot;

/// Цена, с которой наковальня в выживании отказывается работать.
const TOO_EXPENSIVE: i32 = 40;

/// Что наковальня насчитала вместе с итогом.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Forge {
    /// Цена в уровнях; ноль: взять нечего.
    pub cost: i32,
    /// Сколько штук материала уйдет на починку.
    pub material: i32,
    /// Меняется только имя: добавка остается.
    pub rename_only: bool,
}

pub struct Stations<'a> {
    pub items: &'a Items,
    pub loot: &'a Loot,
    pub language: &'a Language,
}

/// Номер чар и их уровень.
type Levels = Vec<(usize, i32)>;

impl Stations<'_> {
    fn stored_name(&self) -> &'static str {
        "minecraft:stored_enchantments"
    }

    fn levels(&self, stack: &Stack, component: &str) -> Levels {
        let Some(kind) = self.items.component_kind(component) else {
            return Vec::new();
        };
        match self.items.component(stack, kind) {
            (Some(wire), _) => {
                let mut r = Reader::new(wire);
                let count = r.varint().unwrap_or(0);
                (0..count)
                    .map_while(|_| Some((r.varint().ok()?, r.varint().ok()?)))
                    .filter_map(|(id, level)| Some((usize::try_from(id).ok()?, level)))
                    .collect()
            }
            (None, Some(Tag::Compound(fields))) => fields
                .iter()
                .filter_map(|(name, level)| Some((self.number_of(name)?, level.as_int()?)))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn number_of(&self, name: &str) -> Option<usize> {
        (0..)
            .map_while(|i| self.loot.enchantment(i))
            .position(|e| e.name == name)
    }

    /// Где предмет хранит чары, над которыми работают столы.
    fn home(&self, stack: &Stack) -> &'static str {
        if stack.item == self.loot.enchanted_book() {
            self.stored_name()
        } else {
            "minecraft:enchantments"
        }
    }

    fn enchantments(&self, stack: &Stack) -> Levels {
        self.levels(stack, self.home(stack))
    }

    pub(crate) fn set_enchantments(&self, stack: &mut Stack, levels: &[(usize, i32)]) {
        let component = self.home(stack);
        let Some(kind) = self.items.component_kind(component) else {
            return;
        };
        let value = (!levels.is_empty()).then(|| {
            let mut wire = Writer::new();
            wire.varint(levels.len() as i32);
            let mut saved = Vec::new();
            for &(number, level) in levels {
                wire.varint(number as i32);
                wire.varint(level);
                if let Some(known) = self.loot.enchantment(number) {
                    saved.push((known.name.to_string(), Tag::Int(level)));
                }
            }
            (wire.into_vec(), Tag::Compound(saved))
        });
        self.items.set_component(stack, kind, value);
    }

    /// `ItemStack.enchant` для команды: `false`, если чары к предмету не подходят или спорят с
    /// уже наложенными.
    pub fn enchant(&self, stack: &mut Stack, number: usize, level: i32) -> bool {
        let Some(known) = self.loot.enchantment(number) else {
            return false;
        };
        let mut levels = self.enchantments(stack);
        let fits = levels
            .iter()
            .all(|&(other, _)| self.loot.together(other, number));
        if !known.supports(stack.item) || !fits {
            return false;
        }
        if level > 0 {
            levels.push((number, level));
            self.set_enchantments(stack, &levels);
        }
        true
    }

    fn any_enchantments(&self, stack: &Stack) -> bool {
        !self.levels(stack, "minecraft:enchantments").is_empty()
            || !self.levels(stack, self.stored_name()).is_empty()
    }

    fn damageable(&self, stack: &Stack) -> bool {
        self.items.durability(stack).is_some()
    }

    fn max_damage(&self, stack: &Stack) -> i32 {
        self.items.max_damage(stack.item)
    }

    /// Можно ли положить в точило.
    pub fn grindable(&self, stack: &Stack) -> bool {
        self.damageable(stack) || self.any_enchantments(stack)
    }

    /// Итог точила для двух входных слотов.
    pub fn grind(&self, top: Option<&Stack>, bottom: Option<&Stack>) -> Option<Stack> {
        if [top, bottom].iter().flatten().any(|s| s.count > 1) {
            return None;
        }
        match (top, bottom) {
            (Some(top), Some(bottom)) => self.merge(top, bottom),
            (one, other) => {
                let only = one.or(other)?;
                self.any_enchantments(only)
                    .then(|| self.cleanse(only.clone()))
            }
        }
    }

    fn merge(&self, top: &Stack, bottom: &Stack) -> Option<Stack> {
        if top.item != bottom.item {
            return None;
        }
        let whole = self.max_damage(top).max(self.max_damage(bottom));
        let left = |s: &Stack| self.max_damage(s) - self.items.damage(s);
        let remaining = left(top) + left(bottom) + whole * 5 / 100;
        let mut result = top.clone();
        result.count = 1;
        if !self.damageable(top) {
            if self.items.max_stack(top) < 2 || top != bottom {
                return None;
            }
            result.count = 2;
        }
        if self.damageable(&result) {
            self.items
                .set_damage(&mut result, (whole - remaining).max(0));
        }
        let mut levels = self.enchantments(&result);
        for (number, level) in self.enchantments(bottom) {
            let curse = self.loot.enchantment(number).is_some_and(|e| e.curse);
            match levels.iter_mut().find(|e| e.0 == number) {
                Some(held) if !curse => held.1 = held.1.max(level),
                Some(_) => {}
                None => levels.push((number, level.min(255))),
            }
        }
        self.set_enchantments(&mut result, &levels);
        Some(self.cleanse(result))
    }

    /// Снимает все, кроме проклятий.
    fn cleanse(&self, mut stack: Stack) -> Stack {
        let mut levels = self.enchantments(&stack);
        levels.retain(|&(number, _)| self.loot.enchantment(number).is_some_and(|e| e.curse));
        self.set_enchantments(&mut stack, &levels);
        if stack.item == self.loot.enchanted_book() && levels.is_empty() {
            stack.item = self.loot.book();
        }
        let cost = levels.iter().fold(0, |cost, _| increased(cost));
        self.items.set_repair_cost(&mut stack, cost);
        stack
    }

    /// Опыт, который точило возвращает за снятые чары: случайное от половины до целого.
    pub fn ground(&self, top: Option<&Stack>, bottom: Option<&Stack>) -> i32 {
        [top, bottom]
            .iter()
            .flatten()
            .flat_map(|stack| self.enchantments(stack))
            .filter_map(|(number, level)| {
                let known = self.loot.enchantment(number)?;
                (!known.curse).then(|| known.min_cost(level))
            })
            .sum()
    }

    /// Имя предмета, как его видно игроку.
    fn shown_name(&self, stack: &Stack) -> String {
        match self.items.custom_name(stack) {
            Some(tag) => self.plain(&tag),
            None => {
                let key = self.items.name_key(stack.item);
                self.language.render(&Text::translate(key, Vec::new()))
            }
        }
    }

    fn plain(&self, tag: &Tag) -> String {
        if let Tag::String(text) = tag {
            return text.clone();
        }
        let mut out = match (tag.get("text"), tag.get("translate")) {
            (Some(Tag::String(text)), _) => text.clone(),
            (_, Some(Tag::String(key))) => self
                .language
                .render(&Text::translate(key.clone(), Vec::new())),
            _ => String::new(),
        };
        if let Some(Tag::List(extra)) = tag.get("extra") {
            extra
                .iter()
                .for_each(|part| out.push_str(&self.plain(part)));
        }
        out
    }

    /// Итог наковальни. `name` это последнее имя из поля окна, `None`, пока клиент его не слал.
    pub fn forge(
        &self,
        input: Option<&Stack>,
        addition: Option<&Stack>,
        name: Option<&str>,
        creative: bool,
    ) -> (Option<Stack>, Forge) {
        let nothing = (None, Forge::default());
        let Some(input) = input else {
            return nothing;
        };
        let mut result = input.clone();
        let mut levels = self.enchantments(&result);
        let tax = i64::from(self.items.repair_cost(input))
            + addition.map_or(0, |a| i64::from(self.items.repair_cost(a)));
        let mut price: i32 = 0;
        let mut material = 0;
        if let Some(addition) = addition {
            let book = addition.item == self.loot.enchanted_book()
                || !self.levels(addition, self.stored_name()).is_empty();
            if self.damageable(&result) && self.items.repairs(input.item, addition.item) {
                let step = |damage: i32| damage.min(self.max_damage(input) / 4);
                let mut repair = step(self.items.damage(&result));
                if repair <= 0 {
                    return nothing;
                }
                while repair > 0 && material < addition.count {
                    let damage = self.items.damage(&result) - repair;
                    self.items.set_damage(&mut result, damage);
                    price += 1;
                    repair = step(damage);
                    material += 1;
                }
            } else {
                if !book && (result.item != addition.item || !self.damageable(&result)) {
                    return nothing;
                }
                if self.damageable(&result) && !book {
                    let whole = self.max_damage(&result);
                    let left = |s: &Stack| self.max_damage(s) - self.items.damage(s);
                    let remaining = left(input) + left(addition) + whole * 12 / 100;
                    let damage = (whole - remaining).max(0);
                    if damage < self.items.damage(&result) {
                        self.items.set_damage(&mut result, damage);
                        price += 2;
                    }
                }
                if !self.apply(input, addition, book, creative, &mut levels, &mut price) {
                    return nothing;
                }
            }
        }
        let mut naming = 0;
        match name.filter(|n| !blank(n)) {
            Some(name) => {
                if name != self.shown_name(input) {
                    naming = 1;
                    price = price.saturating_add(1);
                    self.items.set_custom_name(&mut result, Some(name));
                }
            }
            None => {
                if self.items.custom_name(input).is_some() {
                    naming = 1;
                    price = price.saturating_add(1);
                    self.items.set_custom_name(&mut result, None);
                }
            }
        }
        let mut cost = if price <= 0 {
            0
        } else {
            (tax + i64::from(price)).clamp(0, i64::from(i32::MAX)) as i32
        };
        let rename_only = naming == price && naming > 0;
        if rename_only && cost >= TOO_EXPENSIVE {
            cost = TOO_EXPENSIVE - 1;
        }
        let forge = Forge {
            cost,
            material,
            rename_only,
        };
        if price <= 0 || cost >= TOO_EXPENSIVE && !creative {
            return (None, forge);
        }
        let mut base = self.items.repair_cost(&result);
        base = base.max(addition.map_or(0, |a| self.items.repair_cost(a)));
        if naming != price || naming == 0 {
            base = increased(base);
        }
        self.items.set_repair_cost(&mut result, base);
        self.set_enchantments(&mut result, &levels);
        (Some(result), forge)
    }

    /// Переносит чары добавки. `false`, если не перешло ни одни из тех, что пытались.
    fn apply(
        &self,
        input: &Stack,
        addition: &Stack,
        book: bool,
        creative: bool,
        levels: &mut Levels,
        price: &mut i32,
    ) -> bool {
        let (mut taken, mut refused) = (false, false);
        for (number, offered) in self.enchantments(addition) {
            let Some(known) = self.loot.enchantment(number) else {
                continue;
            };
            let current = levels.iter().find(|e| e.0 == number).map_or(0, |e| e.1);
            let level = if current == offered {
                offered + 1
            } else {
                offered.max(current)
            };
            let mut fits =
                known.supports(input.item) || creative || input.item == self.loot.enchanted_book();
            for &(other, _) in levels.iter() {
                if other != number && !self.loot.together(number, other) {
                    fits = false;
                    *price += 1;
                }
            }
            if !fits {
                refused = true;
                continue;
            }
            taken = true;
            let level = level.min(known.max_level);
            match levels.iter_mut().find(|e| e.0 == number) {
                Some(held) => held.1 = level,
                None => levels.push((number, level)),
            }
            let fee = if book {
                (known.anvil_cost / 2).max(1)
            } else {
                known.anvil_cost
            };
            *price = price.saturating_add(fee.saturating_mul(level));
            if input.count > 1 {
                *price = TOO_EXPENSIVE;
            }
        }
        taken || !refused
    }
}

/// Надбавка после очередной работы (`calculateIncreasedRepairCost`).
fn increased(cost: i32) -> i32 {
    cost.saturating_mul(2).saturating_add(1)
}

/// `String.isBlank` Java: неразрывные пробелы пустотой не считаются.
fn blank(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}'))
}

/// Имя из поля наковальни после очистки; `None`, если оно длиннее положенного.
pub fn field_name(name: &str) -> Option<String> {
    let clean: String = name
        .chars()
        .filter(|&c| c != '§' && c >= ' ' && c != '\u{7f}')
        .collect();
    (clean.encode_utf16().count() <= 50).then_some(clean)
}
