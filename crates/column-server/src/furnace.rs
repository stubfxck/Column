//! Печь, доменная печь и коптильня (`AbstractFurnaceBlockEntity`): три слота, счетчики горения и
//! переплавки, тик. Про мир и окна знает `game::furnaces`.

use crate::items::{Items, Stack};
use crate::recipes::Recipes;
use column_worldgen::nbt::Tag;

pub const INPUT: usize = 0;
pub const FUEL: usize = 1;
pub const RESULT: usize = 2;
pub const SLOTS: usize = 3;
/// Время переплавки, когда рецепта для сырья нет.
const NO_RECIPE_TIME: i32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cooker {
    Furnace,
    Blast,
    Smoker,
}

impl Cooker {
    #[cfg(test)]
    pub const ALL: [Self; 3] = [Self::Furnace, Self::Blast, Self::Smoker];

    /// По имени блока без `minecraft:`.
    pub fn of(block: &str) -> Option<Self> {
        Some(match block {
            "furnace" => Self::Furnace,
            "blast_furnace" => Self::Blast,
            "smoker" => Self::Smoker,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Furnace => "furnace",
            Self::Blast => "blast_furnace",
            Self::Smoker => "smoker",
        }
    }
}

/// Содержимое и счетчики одной печи.
#[derive(Clone, Debug, PartialEq)]
pub struct Furnace {
    pub cooker: Cooker,
    pub items: [Option<Stack>; SLOTS],
    /// Сколько тиков переплавляется сырье и сколько надо.
    pub cooking: i32,
    pub total: i32,
    /// Сколько тиков еще гореть и на сколько хватало топлива.
    pub lit: i32,
    pub lit_total: i32,
    /// Отработавшие рецепты с числом раз: по ним выдается опыт.
    pub used: Vec<(String, i32)>,
}

impl Furnace {
    pub fn new(cooker: Cooker) -> Self {
        Self {
            cooker,
            items: [None, None, None],
            cooking: 0,
            total: 0,
            lit: 0,
            lit_total: 0,
            used: Vec::new(),
        }
    }

    pub fn load(cooker: Cooker, table: &Items, nbt: Option<&Tag>) -> Self {
        let mut furnace = Self::new(cooker);
        let Some(nbt) = nbt else {
            return furnace;
        };
        if let Some(Tag::List(list)) = nbt.get("Items") {
            for (slot, stack) in list.iter().filter_map(|t| table.read(t)) {
                if let Some(place) = furnace.items.get_mut(slot) {
                    *place = Some(stack);
                }
            }
        }
        let number = |name| nbt.get(name).and_then(Tag::as_int).unwrap_or(0);
        furnace.cooking = number("cooking_time_spent");
        furnace.total = number("cooking_total_time");
        furnace.lit = number("lit_time_remaining");
        furnace.lit_total = number("lit_total_time");
        if let Some(Tag::Compound(used)) = nbt.get("RecipesUsed") {
            furnace.used = used
                .iter()
                .filter_map(|(name, count)| Some((name.clone(), count.as_int()?)))
                .collect();
        }
        furnace
    }

    /// Свои поля в NBT блока, остальные остаются как были.
    pub fn store(&self, table: &Items, nbt: Option<&Tag>) -> Tag {
        let mut fields = match nbt {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        let items = self.items.iter().enumerate();
        let used = self.used.iter();
        let own = [
            (
                "Items",
                Tag::List(
                    items
                        .filter_map(|(i, s)| Some(table.write(i, s.as_ref()?)))
                        .collect(),
                ),
            ),
            ("cooking_time_spent", Tag::Short(self.cooking as i16)),
            ("cooking_total_time", Tag::Short(self.total as i16)),
            ("lit_time_remaining", Tag::Short(self.lit as i16)),
            ("lit_total_time", Tag::Short(self.lit_total as i16)),
            (
                "RecipesUsed",
                Tag::Compound(
                    used.map(|(name, count)| (name.clone(), Tag::Int(*count)))
                        .collect(),
                ),
            ),
        ];
        for (name, value) in own {
            fields.retain(|(n, _)| n != name);
            fields.push((name.to_string(), value));
        }
        Tag::Compound(fields)
    }

    /// Тикать ли ее: горит, остывает недоваренное или есть из чего начать.
    pub fn active(&self) -> bool {
        self.lit > 0
            || self.cooking > 0
            || self.items[INPUT].is_some() && self.items[FUEL].is_some()
    }

    /// `setItem`: другое сырье начинает переплавку заново.
    #[cfg(test)]
    pub fn set(&mut self, slot: usize, mut stack: Option<Stack>, recipes: &Recipes, items: &Items) {
        let same = matches!((&self.items[slot], &stack), (Some(old), Some(new)) if old.same(new));
        if let Some(new) = &mut stack {
            new.count = new.count.min(items.max_stack(new));
        }
        self.items[slot] = stack;
        if slot == INPUT && !same {
            self.input_changed(recipes);
        }
    }

    /// Слоты после щелчка по окну.
    pub fn replace(&mut self, slots: &[Option<Stack>], recipes: &Recipes) {
        let before = &self.items[INPUT];
        let kept = *before == slots[INPUT]
            || matches!((before, &slots[INPUT]), (Some(old), Some(new)) if old.same(new));
        self.items.clone_from_slice(&slots[..SLOTS]);
        if !kept {
            self.input_changed(recipes);
        }
    }

    fn input_changed(&mut self, recipes: &Recipes) {
        let found = self.items[INPUT]
            .as_ref()
            .and_then(|s| recipes.cooking(self.cooker, s));
        self.total = found.map_or(NO_RECIPE_TIME, |r| r.time);
        self.cooking = 0;
    }

    /// Один тик. `true`, если поменялись предметы.
    pub fn tick(&mut self, recipes: &Recipes, items: &Items) -> bool {
        let mut changed = false;
        let mut lit = false;
        if self.lit > 0 {
            self.lit -= 1;
            lit = self.lit > 0;
        }
        let ready = self.items[INPUT].is_some() && self.items[FUEL].is_some();
        if !lit && !ready {
            if self.cooking > 0 {
                self.cooking = (self.cooking - 2).clamp(0, self.total.max(0));
            }
            return changed;
        }
        let Some(input) = &self.items[INPUT] else {
            self.cooking = 0;
            return changed;
        };
        let Some(recipe) = recipes.cooking(self.cooker, input) else {
            return changed;
        };
        if !self.fits(&recipe.result, items) {
            self.cooking = 0;
            return changed;
        }
        if !lit {
            let time = self.items[FUEL]
                .as_ref()
                .map_or(0, |f| recipes.burn_time(self.cooker, f.item));
            self.lit = time;
            self.lit_total = time;
            if time > 0 {
                self.burn_fuel(recipes);
                lit = true;
                changed = true;
            }
        }
        if !lit {
            self.cooking = 0;
            return changed;
        }
        self.cooking += 1;
        if self.cooking == self.total {
            self.cooking = 0;
            self.total = recipe.time;
            self.smelt(&recipe.result, recipes);
            match self.used.iter_mut().find(|u| u.0 == recipe.name) {
                Some(used) => used.1 += 1,
                None => self.used.push((recipe.name.clone(), 1)),
            }
            changed = true;
        }
        changed
    }

    /// Влезет ли еще одна порция в слот итога.
    fn fits(&self, result: &Stack, items: &Items) -> bool {
        match &self.items[RESULT] {
            None => true,
            Some(held) => {
                held.same(result) && held.count + result.count <= items.max_stack(result).min(99)
            }
        }
    }

    fn burn_fuel(&mut self, recipes: &Recipes) {
        let Some(fuel) = &mut self.items[FUEL] else {
            return;
        };
        let item = fuel.item;
        fuel.count -= 1;
        if fuel.count == 0 {
            self.items[FUEL] = recipes.remainder(item);
        }
    }

    fn smelt(&mut self, result: &Stack, recipes: &Recipes) {
        match &mut self.items[RESULT] {
            Some(held) => held.count += result.count,
            None => self.items[RESULT] = Some(result.clone()),
        }
        let sponge = self.items[INPUT]
            .as_ref()
            .is_some_and(|s| s.item == recipes.wet_sponge);
        if sponge
            && self.items[FUEL]
                .as_ref()
                .is_some_and(|f| f.item == recipes.bucket)
        {
            self.items[FUEL] = Some(Stack::new(recipes.water_bucket, 1));
        }
        if let Some(input) = &mut self.items[INPUT] {
            input.count -= 1;
            if input.count == 0 {
                self.items[INPUT] = None;
            }
        }
    }
}
