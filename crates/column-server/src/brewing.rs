//! Варочная стойка (`BrewingStandBlockEntity`, `PotionBrewing`): три пузырька, ингредиент, топливо,
//! счетчики и тик. Про мир и окна знает `game::brewing`.

use crate::items::{Items, Stack};
use crate::registries::Registries;
use column_protocol::wire::{Reader, Writer};
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;

pub const INGREDIENT: usize = 3;
pub const FUEL: usize = 4;
pub const SLOTS: usize = 5;
/// Сколько тиков варится зелье.
const TIME: i32 = 400;
/// На сколько варок хватает одной порции топлива.
const CHARGES: i32 = 20;

/// Что стойка варит и чем топится. Порядок рецептов ванильный, выигрывает первый подходящий.
pub struct Mixes {
    /// Предметы, в которых зелье варится.
    bottles: Vec<i32>,
    /// Смена предмета: из, ингредиент, в.
    swaps: Vec<[i32; 3]>,
    /// Смена зелья: из, ингредиент, в (номера в реестре зелий).
    mixes: Vec<[i32; 3]>,
    fuel: FxHashSet<i32>,
    glass_bottle: i32,
    /// Имена зелий по номеру.
    potions: Vec<String>,
    /// Тип компонента `potion_contents`.
    contents: i32,
    /// Пузырек воды: предмет и зелье.
    water: (i32, i32),
}

impl Mixes {
    pub fn load(data: &DataDir, registries: &Registries) -> Result<Self, String> {
        let item = |name: &str| registries.id("item", name);
        let potion = |name: &str| registries.id("potion", name);
        let (mut bottles, mut swaps, mut mixes) = (Vec::new(), Vec::new(), Vec::new());
        for line in data.derived("brewing")?.lines() {
            match line.split(' ').collect::<Vec<_>>()[..] {
                ["bottle", name] => bottles.push(item(name)?),
                ["swap", from, with, to] => swaps.push([item(from)?, item(with)?, item(to)?]),
                ["mix", from, with, to] => mixes.push([potion(from)?, item(with)?, potion(to)?]),
                _ => return Err(format!("brewing.txt: {line}")),
            }
        }
        let fuel = registries.tag("item", "minecraft:brewing_fuel");
        let fuel = fuel.ok_or("нет тега топлива варочной стойки")?;
        let mut potions: Vec<(i32, &str)> = registries
            .entries("potion")
            .map(|(name, id)| (id, name))
            .collect();
        potions.sort_unstable();
        let potions = potions.iter().map(|p| p.1.to_string()).collect();
        Ok(Self {
            bottles,
            swaps,
            mixes,
            fuel: fuel.iter().copied().collect(),
            glass_bottle: item("minecraft:glass_bottle")?,
            potions,
            contents: registries.id("data_component_type", "minecraft:potion_contents")?,
            water: (item("minecraft:potion")?, potion("minecraft:water")?),
        })
    }

    fn ingredient(&self, item: i32) -> bool {
        self.swaps.iter().chain(&self.mixes).any(|m| m[1] == item)
    }

    fn burns(&self, item: i32) -> bool {
        self.fuel.contains(&item)
    }

    /// Что принимает слот стойки (`mayPlace` окна).
    pub fn takes(&self, slot: usize, item: i32) -> bool {
        match slot {
            INGREDIENT => self.ingredient(item),
            FUEL => self.burns(item),
            _ => item == self.glass_bottle || self.bottles.contains(&item),
        }
    }

    /// Пузырек воды.
    pub fn is_water(&self, table: &Items, stack: &Stack) -> bool {
        stack.item == self.water.0 && self.potion(table, stack) == Some(self.water.1)
    }

    pub fn water_bottle(&self, table: &Items) -> Stack {
        self.filled(table, self.water.0, self.water.1)
    }

    /// Зелье в предмете (`PotionContents.potion`).
    fn potion(&self, table: &Items, stack: &Stack) -> Option<i32> {
        match table.component(stack, self.contents) {
            (Some(wire), _) => {
                let mut r = Reader::new(wire);
                r.bool().ok()?.then(|| r.varint().ok()).flatten()
            }
            (None, saved) => {
                let saved = saved?;
                let name = saved.as_str().or_else(|| saved.get("potion")?.as_str())?;
                let at = self.potions.iter().position(|p| p == name)?;
                Some(at as i32)
            }
        }
    }

    /// Новый предмет с одним зельем, остальное с прежнего не переносится.
    fn filled(&self, table: &Items, item: i32, potion: i32) -> Stack {
        let mut w = Writer::new();
        w.bool(true);
        w.varint(potion);
        // ни своего цвета, ни своих эффектов, ни имени
        w.bool(false);
        w.varint(0);
        w.bool(false);
        let name = usize::try_from(potion)
            .ok()
            .and_then(|i| self.potions.get(i));
        let name = name.cloned().unwrap_or_default();
        let tag = Tag::Compound(vec![("potion".into(), Tag::String(name))]);
        let mut stack = Stack::new(item, 1);
        table.set_component(&mut stack, self.contents, Some((w.into_vec(), tag)));
        stack
    }

    /// Сварится ли из этого пузырька что-то с этим ингредиентом.
    fn has_mix(&self, table: &Items, source: &Stack, ingredient: i32) -> bool {
        if !self.bottles.contains(&source.item) {
            return false;
        }
        let swaps = |m: &[i32; 3]| m[0] == source.item && m[1] == ingredient;
        if self.swaps.iter().any(swaps) {
            return true;
        }
        let Some(potion) = self.potion(table, source) else {
            return false;
        };
        self.mixes
            .iter()
            .any(|m| m[0] == potion && m[1] == ingredient)
    }

    fn mix(&self, table: &Items, ingredient: i32, source: &Stack) -> Stack {
        let Some(potion) = self.potion(table, source) else {
            return source.clone();
        };
        let swap = |m: &&[i32; 3]| m[0] == source.item && m[1] == ingredient;
        if let Some(found) = self.swaps.iter().find(swap) {
            return self.filled(table, found[2], potion);
        }
        let mix = |m: &&[i32; 3]| m[0] == potion && m[1] == ingredient;
        match self.mixes.iter().find(mix) {
            Some(found) => self.filled(table, source.item, found[2]),
            None => source.clone(),
        }
    }

    /// `isBrewable`: ингредиент годится хоть одному пузырьку.
    fn brewable(&self, table: &Items, slots: &[Option<Stack>; SLOTS]) -> bool {
        let Some(ingredient) = &slots[INGREDIENT] else {
            return false;
        };
        let mut bottles = slots[..INGREDIENT].iter().flatten();
        self.ingredient(ingredient.item) && bottles.any(|b| self.has_mix(table, b, ingredient.item))
    }
}

/// Содержимое и счетчики одной стойки.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stand {
    pub items: [Option<Stack>; SLOTS],
    /// Сколько тиков еще вариться.
    pub time: i32,
    /// Сколько варок осталось от топлива.
    pub fuel: i32,
    /// Что варится: смена ингредиента обрывает варку.
    pub(crate) brewing: Option<i32>,
}

/// Что сделал тик.
#[derive(Default)]
pub struct Ticked {
    /// Поменялись предметы.
    pub changed: bool,
    /// Зелья сварены.
    pub brewed: bool,
    /// Остаток ингредиента, которому не нашлось места.
    pub dropped: Option<Stack>,
}

impl Stand {
    pub fn load(table: &Items, nbt: Option<&Tag>) -> Self {
        let mut stand = Self::default();
        let Some(nbt) = nbt else {
            return stand;
        };
        if let Some(Tag::List(list)) = nbt.get("Items") {
            for (slot, stack) in list.iter().filter_map(|t| table.read(t)) {
                if let Some(place) = stand.items.get_mut(slot) {
                    *place = Some(stack);
                }
            }
        }
        let number = |name| nbt.get(name).and_then(Tag::as_int).unwrap_or(0);
        stand.time = number("BrewTime");
        stand.fuel = number("Fuel");
        if stand.time > 0 {
            stand.brewing = stand.items[INGREDIENT].as_ref().map(|s| s.item);
        }
        stand
    }

    /// Свои поля в NBT блока, остальные остаются как были.
    pub fn store(&self, table: &Items, nbt: Option<&Tag>) -> Tag {
        let mut fields = match nbt {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        let items = self.items.iter().enumerate();
        let items = items.filter_map(|(i, s)| Some(table.write(i, s.as_ref()?)));
        let own = [
            ("Items", Tag::List(items.collect())),
            ("BrewTime", Tag::Short(self.time as i16)),
            ("Fuel", Tag::Byte(self.fuel as i8)),
        ];
        for (name, value) in own {
            fields.retain(|(n, _)| n != name);
            fields.push((name.to_string(), value));
        }
        Tag::Compound(fields)
    }

    /// В каких ячейках стоят пузырьки: это видно на блоке.
    pub fn bottles(&self) -> [bool; INGREDIENT] {
        std::array::from_fn(|i| self.items[i].is_some())
    }

    /// Тикать ли ее: варит, может начать или ждет дозаправки.
    pub fn active(&self, table: &Items, mixes: &Mixes) -> bool {
        self.time > 0
            || self.fuel <= 0
                && self.items[FUEL]
                    .as_ref()
                    .is_some_and(|s| mixes.burns(s.item))
            || self.fuel > 0 && mixes.brewable(table, &self.items)
    }

    /// Один тик. `remainder` это то, что остается от ингредиента.
    pub fn tick(
        &mut self,
        table: &Items,
        mixes: &Mixes,
        remainder: impl Fn(i32) -> Option<Stack>,
    ) -> Ticked {
        let mut ticked = Ticked::default();
        if self.fuel <= 0
            && let Some(fuel) = &mut self.items[FUEL]
            && mixes.burns(fuel.item)
        {
            self.fuel = CHARGES;
            fuel.count -= 1;
            if fuel.count == 0 {
                self.items[FUEL] = None;
            }
            ticked.changed = true;
        }
        let brewable = mixes.brewable(table, &self.items);
        let ingredient = self.items[INGREDIENT].as_ref().map(|s| s.item);
        if self.time > 0 {
            self.time -= 1;
            if self.time == 0 && brewable {
                self.brew(table, mixes, remainder, &mut ticked);
            } else if !brewable || ingredient != self.brewing {
                self.time = 0;
            }
        } else if brewable && self.fuel > 0 {
            self.fuel -= 1;
            self.time = TIME;
            self.brewing = ingredient;
        }
        ticked
    }

    fn brew(
        &mut self,
        table: &Items,
        mixes: &Mixes,
        remainder: impl Fn(i32) -> Option<Stack>,
        ticked: &mut Ticked,
    ) {
        let Some(mut ingredient) = self.items[INGREDIENT].take() else {
            return;
        };
        for bottle in self.items[..INGREDIENT].iter_mut().flatten() {
            *bottle = mixes.mix(table, ingredient.item, bottle);
        }
        ingredient.count -= 1;
        // остаток ваниль спрашивает уже после траты: у кончившейся стопки предмет это воздух, и
        // пузырек из-под драконьего дыхания появляется, только пока в слоте есть еще
        if ingredient.count > 0 {
            ticked.dropped = remainder(ingredient.item);
            self.items[INGREDIENT] = Some(ingredient);
        }
        ticked.changed = true;
        ticked.brewed = true;
    }
}
