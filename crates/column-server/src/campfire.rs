//! Костер (`CampfireBlockEntity`): четыре места под еду, у каждого свой счетчик. Про мир и игроков
//! знает `game::campfires`.

use crate::items::{Items, Stack};
use crate::recipes::Recipes;
use column_worldgen::nbt::Tag;

pub const SLOTS: usize = 4;
/// Насколько за тик остывает еда на потухшем костре.
const COOLING: i32 = 2;

/// Данные блока для клиента (`getUpdateTag`): ему видна только еда.
pub fn shown(nbt: Option<&Tag>) -> Tag {
    let items = nbt.and_then(|n| n.get("Items")).cloned();
    let items = items.unwrap_or_else(|| Tag::List(Vec::new()));
    Tag::Compound(vec![("Items".to_string(), items)])
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Campfire {
    pub items: [Option<Stack>; SLOTS],
    /// Сколько тиков жарится еда на каждом месте и сколько надо.
    pub progress: [i32; SLOTS],
    pub total: [i32; SLOTS],
}

impl Campfire {
    pub fn load(table: &Items, nbt: Option<&Tag>) -> Self {
        let mut fire = Self::default();
        let Some(nbt) = nbt else {
            return fire;
        };
        if let Some(Tag::List(list)) = nbt.get("Items") {
            for (slot, stack) in list.iter().filter_map(|t| table.read(t)) {
                if let Some(place) = fire.items.get_mut(slot) {
                    *place = Some(stack);
                }
            }
        }
        let numbers = |name, into: &mut [i32; SLOTS]| {
            if let Some(Tag::IntArray(values)) = nbt.get(name) {
                for (place, &value) in into.iter_mut().zip(values) {
                    *place = value;
                }
            }
        };
        numbers("CookingTimes", &mut fire.progress);
        numbers("CookingTotalTimes", &mut fire.total);
        fire
    }

    /// Свои поля в NBT блока, остальные остаются как были.
    pub fn store(&self, table: &Items, nbt: Option<&Tag>) -> Tag {
        let mut fields = match nbt {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        let own = [
            ("Items", self.list(table)),
            ("CookingTimes", Tag::IntArray(self.progress.to_vec())),
            ("CookingTotalTimes", Tag::IntArray(self.total.to_vec())),
        ];
        for (name, value) in own {
            fields.retain(|(n, _)| n != name);
            fields.push((name.to_string(), value));
        }
        Tag::Compound(fields)
    }

    fn list(&self, table: &Items) -> Tag {
        let items = self.items.iter().enumerate();
        Tag::List(
            items
                .filter_map(|(i, s)| Some(table.write(i, s.as_ref()?)))
                .collect(),
        )
    }

    /// Надо ли за ним присматривать: на нем лежит еда или остывает место.
    pub fn busy(&self) -> bool {
        self.items.iter().any(Option::is_some) || self.progress.iter().any(|&p| p > 0)
    }

    /// `placeFood`: кладет одну штуку на первое свободное место.
    pub fn place(&mut self, stack: &Stack, recipes: &Recipes) -> bool {
        let Some(slot) = self.items.iter().position(Option::is_none) else {
            return false;
        };
        let Some(recipe) = recipes.campfire_cooking(stack) else {
            return false;
        };
        let mut one = stack.clone();
        one.count = 1;
        self.items[slot] = Some(one);
        self.progress[slot] = 0;
        self.total[slot] = recipe.time;
        true
    }

    /// Один тик: горящий жарит, потухший остужает. Возвращает готовое, которое падает с костра.
    pub fn tick(&mut self, lit: bool, recipes: &Recipes) -> Vec<Stack> {
        let mut done = Vec::new();
        for slot in 0..SLOTS {
            if !lit {
                if self.progress[slot] > 0 {
                    let left = self.progress[slot] - COOLING;
                    self.progress[slot] = left.clamp(0, self.total[slot].max(0));
                }
                continue;
            }
            if self.items[slot].is_none() {
                continue;
            }
            self.progress[slot] += 1;
            if self.progress[slot] >= self.total[slot]
                && let Some(raw) = self.items[slot].take()
            {
                let cooked = recipes.campfire_cooking(&raw).map(|r| r.result.clone());
                done.push(cooked.unwrap_or(raw));
            }
        }
        done
    }
}
