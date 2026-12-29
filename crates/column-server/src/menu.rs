//! Клики по слотам открытого окна (`AbstractContainerMenu.doClick`): хранилища, верстак, печи и
//! инвентарь самого игрока. Здесь только перестановка предметов: чей это сундук и кому слать
//! изменения, решает вызывающий.
//!
//! Слоты идут в порядке ванили, смотри [`Layout`].

use crate::brewing;
use crate::furnace::{self, Cooker};
use crate::items::Stack;
use crate::merchant::Trading;
use crate::stations::Forge;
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

/// Что носят на теле: лошади конскую броню, ламы ковры.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Horse,
    Llama,
}

impl Body {
    pub fn takes(self, item: &str) -> bool {
        match self {
            Self::Horse => item.ends_with("_horse_armor"),
            Self::Llama => item.ends_with("_carpet") && !item.ends_with("moss_carpet"),
        }
    }
}

/// Устройство окна.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Хранилище из стольких слотов, за ним инвентарь (27) и полоска (9).
    Storage(usize),
    /// `CraftingMenu`: итог, сетка 3x3, инвентарь, полоска.
    Table,
    /// `InventoryMenu`: итог, сетка 2x2, доспехи, инвентарь, полоска, вторая рука.
    Inventory,
    /// `AbstractFurnaceMenu`: сырье, топливо, итог, инвентарь, полоска.
    Furnace(Cooker),
    /// `StonecutterMenu`: сырье, итог, инвентарь, полоска.
    Stonecutter(Cut),
    /// `SmithingMenu`: шаблон, основа, добавка, итог, инвентарь, полоска.
    Smithing,
    /// `GrindstoneMenu`: верх, низ, итог, инвентарь, полоска.
    Grindstone,
    /// `AnvilMenu`: предмет, добавка, итог, инвентарь, полоска.
    Anvil(Forge),
    /// `LoomMenu`: знамя, краска, шаблон, итог, инвентарь, полоска.
    Loom(Weave),
    /// `CartographyTableMenu`: карта, добавка, итог, инвентарь, полоска.
    Cartography,
    /// `EnchantmentMenu`: вещь, лазурит, инвентарь, полоска. Чары накладывает кнопка окна.
    Enchanting,
    /// `BrewingStandMenu`: три пузырька, ингредиент, топливо, инвентарь, полоска.
    Brewing,
    /// `MerchantMenu`: две оплаты, товар, инвентарь, полоска.
    Merchant,
    /// `BeaconMenu`: плата, инвентарь, полоска. Эффекты выбирает отдельный пакет.
    Beacon,
    /// `AbstractMountInventoryMenu`: седло, тело, ячейки сундука, инвентарь, полоска. `size`
    /// считает все свои ячейки носильщика.
    Mount {
        size: usize,
        saddle: bool,
        body: Option<Body>,
    },
}

/// Что выбрано в ткацком станке.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Weave {
    /// Номер узора в списке кнопок, `-1`, если не выбрано.
    pub selected: i32,
    /// Шаблон, для которого составлен список. `None`: списка нет, не хватает знамени или краски.
    pub list: Option<Option<i32>>,
}

impl Default for Weave {
    fn default() -> Self {
        Self {
            selected: -1,
            list: None,
        }
    }
}

/// Что выбрано в камнерезе.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cut {
    /// Сырье, для которого составлен список рецептов.
    pub item: Option<i32>,
    /// Номер в этом списке, `-1`, если не выбрано.
    pub selected: i32,
}

impl Layout {
    /// Первый слот инвентаря игрока.
    fn main(self) -> usize {
        match self {
            Self::Storage(size) | Self::Mount { size, .. } => size,
            Self::Table => 10,
            Self::Inventory => 9,
            Self::Furnace(_) => furnace::SLOTS,
            Self::Stonecutter(_) | Self::Enchanting => 2,
            Self::Smithing | Self::Loom(_) => 4,
            Self::Grindstone | Self::Anvil(_) | Self::Merchant | Self::Cartography => 3,
            Self::Brewing => brewing::SLOTS,
            Self::Beacon => 1,
        }
    }

    /// Слот, где появляется изготовленное и откуда его берут только целиком.
    fn result(self) -> Option<usize> {
        match self {
            Self::Table | Self::Inventory => Some(0),
            Self::Stonecutter(_) => Some(1),
            Self::Smithing | Self::Loom(_) => Some(3),
            Self::Grindstone | Self::Anvil(_) | Self::Merchant | Self::Cartography => Some(2),
            Self::Storage(_)
            | Self::Furnace(_)
            | Self::Brewing
            | Self::Enchanting
            | Self::Beacon
            | Self::Mount { .. } => None,
        }
    }

    fn hotbar(self) -> usize {
        self.main() + HOTBAR_AT
    }

    /// Ширина сетки крафта.
    pub fn grid(self) -> Option<usize> {
        match self {
            Self::Table => Some(3),
            Self::Inventory => Some(2),
            _ => None,
        }
    }
}

/// Слоты доспехов и второй руки в инвентаре игрока.
const ARMOR: std::ops::Range<usize> = 5..9;
const OFFHAND_SLOT: usize = 45;

/// То, что меню не знает о предметах само.
pub trait Rules {
    fn max_stack(&self, stack: &Stack) -> i32;
    /// Можно ли положить в слот хранилища (в шалкер не кладут шалкер).
    fn accepts(&self, stack: &Stack) -> bool;
    /// Имя предмета: по нему разбираются седло и то, что носят на теле.
    fn named(&self, _stack: &Stack) -> &str {
        ""
    }
    /// Куда предмет надевается: слот доспехов или второй руки.
    fn equip_slot(&self, stack: &Stack) -> Option<usize>;
    /// Надетое в выживании не снять (проклятие несъемности).
    fn binds(&self, stack: &Stack) -> bool;
    /// Итог для сетки `width` на `width`.
    fn craft(&self, grid: &[Option<Stack>], width: usize) -> Option<Stack>;
    /// Что остается на месте израсходованного.
    fn remainder(&self, used: &Stack) -> Option<Stack>;
    /// Есть ли в этой печи рецепт из такого сырья.
    fn cooks(&self, cooker: Cooker, stack: &Stack) -> bool;
    fn fuel(&self, stack: &Stack) -> bool;
    fn bucket(&self, stack: &Stack) -> bool;
    /// Сколько рецептов камнереза берет такое сырье.
    fn cuts(&self, input: &Stack) -> usize;
    /// Итог того из них, что выбран.
    fn stonecut(&self, input: &Stack, selected: i32) -> Option<Stack>;
    /// Бывает ли предмет в этом слоте кузнечного стола: 0 шаблон, 1 основа, 2 добавка.
    fn smithing_part(&self, part: usize, stack: &Stack) -> bool;
    fn smith(&self, parts: &[Option<Stack>]) -> Option<Stack>;
    /// Можно ли положить в слот ткацкого станка: 0 знамя, 1 краска, 2 шаблон.
    fn loom_part(&self, _part: usize, _stack: &Stack) -> bool {
        false
    }
    /// Итог картографического стола.
    fn chart(&self, _map: &Stack, _extra: &Stack) -> Option<Stack> {
        None
    }
    /// Можно ли положить в слот картографического стола: 0 карта, 1 добавка.
    fn chart_part(&self, _part: usize, _stack: &Stack) -> bool {
        false
    }
    /// Лазурит для стола зачарований.
    fn lapis(&self, _stack: &Stack) -> bool {
        false
    }
    /// Годится ли стопка платой за эффекты маяка.
    fn pays_beacon(&self, _stack: &Stack) -> bool {
        false
    }
    /// Что делается с итогом в миг, когда его забирают (`onCraftedBy`).
    fn finish(&self, _stack: &mut Stack) {}
    /// Узоры, которые дает шаблон (без него доступные всегда), в порядке кнопок.
    fn patterns(&self, _item: Option<i32>) -> &[i32] {
        &[]
    }
    /// Сколько узоров уже на знамени.
    fn layers(&self, _banner: &Stack) -> usize {
        0
    }
    /// Знамя с еще одним узором.
    fn weave(&self, _banner: &Stack, _dye: &Stack, _pattern: i32) -> Option<Stack> {
        None
    }
    /// Можно ли положить в точило.
    fn grindable(&self, _stack: &Stack) -> bool {
        false
    }
    fn grind(&self, _top: Option<&Stack>, _bottom: Option<&Stack>) -> Option<Stack> {
        None
    }
    /// Что принимает слот варочной стойки.
    fn brews(&self, _slot: usize, _stack: &Stack) -> bool {
        false
    }
    /// Итог наковальни и его цена.
    fn forge(&self, _parts: &[Option<Stack>], _creative: bool) -> (Option<Stack>, Forge) {
        (None, Forge::default())
    }
    /// Хватает ли уровней на такую цену.
    fn affords(&self, _cost: i32) -> bool {
        true
    }
}

/// Все, чего касается один клик.
pub struct Menu<'a> {
    /// Сделки торговца в окне торговли.
    pub market: Option<&'a mut dyn Trading>,
    /// Все слоты окна по порядку.
    pub slots: &'a mut [Option<Stack>],
    pub layout: Layout,
    /// Вторая рука, когда своего слота в окне у нее нет.
    pub offhand: &'a mut Option<Stack>,
    pub carried: &'a mut Option<Stack>,
    pub drag: &'a mut Drag,
    /// Выбранная ячейка полоски: туда сначала докладывают возвращенное.
    pub selected: usize,
    /// Бесконечные материалы: копирование средней кнопкой, снятие проклятого.
    pub creative: bool,
    pub rules: &'a dyn Rules,
    /// Выброшенное из окна.
    pub dropped: Vec<Stack>,
    /// Итог камнереза или кузнечного стола забирали.
    pub crafted: bool,
    /// Взятые итоги, что ванили засчитываются изготовленными (`onCraftedBy`).
    pub made: Vec<Stack>,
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
    fn is_result(&self, slot: usize) -> bool {
        self.layout.result() == Some(slot)
    }

    /// Наибольшая стопка предмета в этом слоте: ограничение самого слота у ванили 99.
    fn limit(&self, slot: usize, stack: &Stack) -> i32 {
        let own = self.rules.max_stack(stack).min(99);
        let single = match self.layout {
            Layout::Inventory => ARMOR.contains(&slot),
            Layout::Furnace(_) => slot == furnace::FUEL && self.rules.bucket(stack),
            Layout::Brewing => slot < brewing::INGREDIENT,
            Layout::Enchanting | Layout::Beacon => slot == 0,
            Layout::Mount { .. } => slot < 2,
            _ => false,
        };
        if single { own.min(1) } else { own }
    }

    fn may_place(&self, slot: usize, stack: &Stack) -> bool {
        match self.layout {
            Layout::Storage(size) => slot >= size || self.rules.accepts(stack),
            Layout::Table => slot != 0,
            Layout::Mount { saddle, body, .. } => match slot {
                0 => saddle && self.rules.named(stack) == "minecraft:saddle",
                1 => body.is_some_and(|body| body.takes(self.rules.named(stack))),
                _ => true,
            },
            Layout::Inventory if ARMOR.contains(&slot) => {
                self.rules.equip_slot(stack) == Some(slot)
            }
            Layout::Inventory => slot != 0,
            Layout::Furnace(_) => match slot {
                furnace::FUEL => self.rules.fuel(stack) || self.rules.bucket(stack),
                furnace::RESULT => false,
                _ => true,
            },
            Layout::Stonecutter(_) => slot != 1,
            Layout::Smithing => match slot {
                0..3 => self.rules.smithing_part(slot, stack),
                3 => false,
                _ => true,
            },
            Layout::Grindstone => match slot {
                0 | 1 => self.rules.grindable(stack),
                2 => false,
                _ => true,
            },
            Layout::Anvil(_) | Layout::Merchant => slot != 2,
            Layout::Loom(_) => match slot {
                0..3 => self.rules.loom_part(slot, stack),
                3 => false,
                _ => true,
            },
            Layout::Brewing => slot >= brewing::SLOTS || self.rules.brews(slot, stack),
            Layout::Cartography => match slot {
                0 | 1 => self.rules.chart_part(slot, stack),
                2 => false,
                _ => true,
            },
            Layout::Enchanting => slot != 1 || self.rules.lapis(stack),
            Layout::Beacon => slot != 0 || self.rules.pays_beacon(stack),
        }
    }

    fn may_pickup(&self, slot: usize) -> bool {
        if let Layout::Anvil(forge) = self.layout
            && slot == 2
        {
            return forge.cost > 0 && (self.creative || self.rules.affords(forge.cost));
        }
        let worn = self.layout == Layout::Inventory && ARMOR.contains(&slot);
        !worn
            || self.creative
            || !self.slots[slot]
                .as_ref()
                .is_some_and(|s| self.rules.binds(s))
    }

    /// Пересчитывает итог по тому, что лежит во входных слотах (`slotsChanged`).
    pub fn recraft(&mut self) {
        if let Some(width) = self.layout.grid() {
            self.slots[0] = self.rules.craft(&self.slots[1..1 + width * width], width);
            return;
        }
        match &mut self.layout {
            Layout::Stonecutter(cut) => {
                let item = self.slots[0].as_ref().map(|s| s.item);
                if item != cut.item {
                    *cut = Cut { item, selected: -1 };
                }
                let input = self.slots[0].as_ref();
                self.slots[1] = input.and_then(|s| self.rules.stonecut(s, cut.selected));
            }
            Layout::Smithing => self.slots[3] = self.rules.smith(&self.slots[..3]),
            Layout::Merchant => {
                if let Some(market) = &self.market {
                    self.slots[2] = market.offered(self.slots);
                }
            }
            Layout::Grindstone => {
                self.slots[2] = self
                    .rules
                    .grind(self.slots[0].as_ref(), self.slots[1].as_ref());
            }
            Layout::Anvil(forge) => {
                (self.slots[2], *forge) = self.rules.forge(&self.slots[..2], self.creative);
            }
            Layout::Cartography => {
                self.slots[2] = match (&self.slots[0], &self.slots[1]) {
                    (Some(map), Some(extra)) => self.rules.chart(map, extra),
                    _ => None,
                };
            }
            Layout::Loom(weave) => {
                let (Some(banner), Some(dye)) = (&self.slots[0], &self.slots[1]) else {
                    *weave = Weave::default();
                    self.slots[3] = None;
                    return;
                };
                let item = self.slots[2].as_ref().map(|s| s.item);
                let before = weave.list.map_or(&[][..], |item| self.rules.patterns(item));
                let chosen = usize::try_from(weave.selected)
                    .ok()
                    .and_then(|i| before.get(i));
                let list = self.rules.patterns(item);
                // единственный узор выбирается сам, иначе выбранный ищется в новом списке
                let pick = match list.len() {
                    1 => Some(0),
                    _ => chosen.and_then(|c| list.iter().position(|p| p == c)),
                };
                let pick = pick.filter(|_| self.rules.layers(banner) < 6);
                *weave = Weave {
                    selected: pick.map_or(-1, |i| i as i32),
                    list: Some(item),
                };
                self.slots[3] = pick.and_then(|i| self.rules.weave(banner, dye, list[i]));
            }
            _ => {}
        }
    }

    /// Кнопка окна (`clickMenuButton`). `false`, если нажатие ничего не значит.
    pub fn button(&mut self, id: i32) -> bool {
        if let Layout::Loom(weave) = &mut self.layout {
            let list = weave.list.map_or(&[][..], |item| self.rules.patterns(item));
            let Some(&pattern) = usize::try_from(id).ok().and_then(|i| list.get(i)) else {
                return false;
            };
            // число узоров здесь не проверяется, как и в ванили
            weave.selected = id;
            if let (Some(banner), Some(dye)) = (&self.slots[0], &self.slots[1]) {
                self.slots[3] = self.rules.weave(banner, dye, pattern);
            }
            return true;
        }
        let Layout::Stonecutter(cut) = &mut self.layout else {
            return false;
        };
        if cut.selected == id {
            return false;
        }
        let count = self.slots[0].as_ref().map_or(0, |s| self.rules.cuts(s));
        if usize::try_from(id).is_ok_and(|i| i < count) {
            cut.selected = id;
            self.recraft();
        }
        true
    }

    /// Забирают из слота. Итог крафта отдается всегда целиком и расходует сетку.
    fn take(&mut self, slot: usize, amount: i32) -> Option<Stack> {
        if !self.is_result(slot) {
            return split(&mut self.slots[slot], amount);
        }
        let mut taken = self.slots[slot].take()?;
        self.consume();
        self.rules.finish(&mut taken);
        self.count_made(taken.clone());
        Some(taken)
    }

    /// Итог изготовленным считают верстак, камнерез, кузнечный и картографический столы
    /// и торговля; точило, наковальня и ткацкий станок нет.
    fn count_made(&mut self, stack: Stack) {
        let counted = self.layout.grid().is_some()
            || matches!(
                self.layout,
                Layout::Stonecutter(_) | Layout::Smithing | Layout::Cartography | Layout::Merchant
            );
        if counted && stack.count > 0 {
            self.made.push(stack);
        }
    }

    /// `ResultSlot.onTake`: из каждой занятой клетки уходит по предмету.
    fn consume(&mut self) {
        let Some(width) = self.layout.grid() else {
            match self.layout {
                Layout::Merchant => {
                    if let Some(market) = &mut self.market {
                        market.settle(self.slots);
                    }
                    self.crafted = true;
                    self.recraft();
                    return;
                }
                Layout::Grindstone => {
                    self.slots[..2].fill(None);
                    self.crafted = true;
                    self.recraft();
                    return;
                }
                Layout::Loom(_) | Layout::Cartography => {
                    split(&mut self.slots[0], 1);
                    split(&mut self.slots[1], 1);
                    self.crafted = true;
                    self.recraft();
                    return;
                }
                Layout::Anvil(forge) => {
                    if forge.material > 0 {
                        split(&mut self.slots[1], forge.material);
                    } else if !forge.rename_only {
                        self.slots[1] = None;
                    }
                    self.slots[0] = None;
                    self.crafted = true;
                    self.recraft();
                    return;
                }
                _ => {}
            }
            // камнерез и кузнечный стол тратят по предмету из каждого входного слота
            let inputs = if self.layout == Layout::Smithing {
                3
            } else {
                1
            };
            for slot in &mut self.slots[..inputs] {
                split(slot, 1);
            }
            self.crafted = true;
            self.recraft();
            return;
        };
        for cell in 1..1 + width * width {
            let Some(used) = split(&mut self.slots[cell], 1) else {
                continue;
            };
            let Some(rest) = self.rules.remainder(&used) else {
                continue;
            };
            match &mut self.slots[cell] {
                None => self.slots[cell] = Some(rest),
                Some(held) if held.same(&rest) => held.count += rest.count,
                Some(_) => self.add(rest),
            }
        }
        self.recraft();
    }

    /// `safeInsert`: кладет в слот до `amount` предметов, возвращает остаток.
    fn insert(&mut self, slot: usize, mut stack: Option<Stack>, amount: i32) -> Option<Stack> {
        let input = stack.as_ref()?;
        if !self.may_place(slot, input) {
            return stack;
        }
        let moved = amount
            .min(input.count)
            .min(self.limit(slot, input) - count(&self.slots[slot]));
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
        range: std::ops::Range<usize>,
        backwards: bool,
    ) -> bool {
        let (from, to) = (range.start, range.end);
        let order = |i: usize| if backwards { to - 1 - i } else { from + i };
        let mut changed = false;
        if stack.as_ref().is_some_and(|s| self.rules.max_stack(s) > 1) {
            for i in 0..to - from {
                let slot = order(i);
                let Some(moving) = stack.as_mut() else {
                    break;
                };
                let limit = self.slots[slot].as_ref().map_or(0, |t| self.limit(slot, t));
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
            let free = (0..to - from)
                .map(order)
                .find(|&slot| self.slots[slot].is_none() && self.may_place(slot, moving));
            if let Some(slot) = free {
                let limit = self.limit(slot, moving);
                self.slots[slot] = split(stack, limit);
                changed = true;
            }
        }
        changed
    }

    /// Куда уходит стопка из слота по щелчку с шифтом (`quickMoveStack` каждого меню).
    fn route(&mut self, slot: usize, stack: &mut Option<Stack>) -> bool {
        let main = self.layout.main();
        let hotbar = self.layout.hotbar();
        let end = hotbar + 9;
        match self.layout {
            Layout::Storage(size) if slot < size => self.move_to(stack, size..end, true),
            Layout::Storage(size) => self.move_to(stack, 0..size, false),
            Layout::Mount { .. } if slot < main => self.move_to(stack, main..end, true),
            Layout::Mount { .. } => {
                let fits = |menu: &Self, at: usize| {
                    let empty = menu.slots[at].is_none();
                    empty && stack.as_ref().is_some_and(|s| menu.may_place(at, s))
                };
                if fits(self, 1) {
                    self.move_to(stack, 1..2, false)
                } else if fits(self, 0) {
                    self.move_to(stack, 0..1, false)
                } else if main > 2 && self.move_to(stack, 2..main, false) {
                    true
                } else if slot >= hotbar {
                    self.move_to(stack, main..hotbar, false)
                } else {
                    self.move_to(stack, hotbar..end, false)
                }
            }
            Layout::Table | Layout::Inventory if slot == 0 => self.move_to(stack, main..end, true),
            Layout::Table if slot >= main => {
                self.move_to(stack, 1..main, false)
                    || if slot < hotbar {
                        self.move_to(stack, hotbar..end, false)
                    } else {
                        self.move_to(stack, main..hotbar, false)
                    }
            }
            Layout::Table => self.move_to(stack, main..end, false),
            Layout::Furnace(_) if slot == furnace::RESULT => self.move_to(stack, main..end, true),
            Layout::Furnace(_) if slot < main => self.move_to(stack, main..end, false),
            Layout::Furnace(cooker) => {
                let cooks = stack.as_ref().is_some_and(|s| self.rules.cooks(cooker, s));
                let burns = stack.as_ref().is_some_and(|s| self.rules.fuel(s));
                if cooks {
                    self.move_to(stack, furnace::INPUT..furnace::INPUT + 1, false)
                } else if burns {
                    self.move_to(stack, furnace::FUEL..furnace::FUEL + 1, false)
                } else if slot < hotbar {
                    self.move_to(stack, hotbar..end, false)
                } else {
                    self.move_to(stack, main..hotbar, false)
                }
            }
            Layout::Stonecutter(_) if slot == 1 => self.move_to(stack, main..end, true),
            Layout::Smithing if slot == 3 => self.move_to(stack, main..end, true),
            Layout::Stonecutter(_) | Layout::Smithing if slot < main => {
                self.move_to(stack, main..end, false)
            }
            Layout::Stonecutter(_) | Layout::Smithing => {
                let smithing = self.layout == Layout::Smithing;
                let goes_in = stack.as_ref().is_some_and(|s| {
                    if smithing {
                        // только если слот, для которого предмет годится, свободен
                        (0..3).any(|i| self.slots[i].is_none() && self.rules.smithing_part(i, s))
                    } else {
                        self.rules.cuts(s) > 0
                    }
                });
                if goes_in {
                    self.move_to(stack, 0..if smithing { 3 } else { 1 }, false)
                } else if slot < hotbar {
                    self.move_to(stack, hotbar..end, false)
                } else {
                    self.move_to(stack, main..hotbar, false)
                }
            }
            Layout::Merchant if slot == 2 => self.move_to(stack, main..end, true),
            Layout::Merchant if slot < main => self.move_to(stack, main..end, false),
            Layout::Merchant if slot < hotbar => self.move_to(stack, hotbar..end, false),
            Layout::Merchant => self.move_to(stack, main..hotbar, false),
            Layout::Grindstone | Layout::Anvil(_) if slot == 2 => {
                self.move_to(stack, main..end, true)
            }
            Layout::Grindstone | Layout::Anvil(_) if slot < main => {
                self.move_to(stack, main..end, false)
            }
            Layout::Enchanting if slot < main => self.move_to(stack, main..end, true),
            Layout::Enchanting => {
                if stack.as_ref().is_some_and(|s| self.rules.lapis(s)) {
                    self.move_to(stack, 1..2, true)
                } else if self.slots[0].is_none() {
                    // в стол уходит одна штука, остальное остается
                    self.move_to(stack, 0..1, false)
                } else {
                    false
                }
            }
            Layout::Beacon if slot == 0 => self.move_to(stack, main..end, true),
            Layout::Beacon => {
                let pays = stack.as_ref().is_some_and(|s| {
                    s.count == 1 && self.rules.pays_beacon(s)
                });
                if pays && self.slots[0].is_none() {
                    self.move_to(stack, 0..1, false)
                } else if slot < hotbar {
                    self.move_to(stack, hotbar..end, false)
                } else {
                    self.move_to(stack, main..hotbar, false)
                }
            }
            Layout::Cartography if slot == 2 => self.move_to(stack, main..end, true),
            Layout::Cartography if slot < main => self.move_to(stack, main..end, false),
            Layout::Cartography => {
                let part = stack
                    .as_ref()
                    .and_then(|s| (0..2).find(|&i| self.rules.chart_part(i, s)));
                match part {
                    Some(i) => self.move_to(stack, i..i + 1, false),
                    None if slot < hotbar => self.move_to(stack, hotbar..end, false),
                    None => self.move_to(stack, main..hotbar, false),
                }
            }
            Layout::Loom(_) if slot == 3 => self.move_to(stack, main..end, true),
            Layout::Loom(_) if slot < main => self.move_to(stack, main..end, false),
            Layout::Loom(_) => {
                let part = stack
                    .as_ref()
                    .and_then(|s| (0..3).find(|&i| self.rules.loom_part(i, s)));
                match part {
                    Some(i) => self.move_to(stack, i..i + 1, false),
                    None if slot < hotbar => self.move_to(stack, hotbar..end, false),
                    None => self.move_to(stack, main..hotbar, false),
                }
            }
            Layout::Brewing if slot < main => self.move_to(stack, main..end, true),
            Layout::Brewing => {
                let goes = |slot| stack.as_ref().is_some_and(|s| self.rules.brews(slot, s));
                let (burns, goes_in) = (goes(brewing::FUEL), goes(brewing::INGREDIENT));
                let bottle = goes(0);
                if burns {
                    // ушедшее в топливо ваниль считает концом: остаток этим щелчком не переносится
                    !self.move_to(stack, brewing::FUEL..brewing::SLOTS, false)
                        && goes_in
                        && self.move_to(stack, brewing::INGREDIENT..brewing::FUEL, false)
                } else if goes_in {
                    self.move_to(stack, brewing::INGREDIENT..brewing::FUEL, false)
                } else if bottle {
                    self.move_to(stack, 0..brewing::INGREDIENT, false)
                } else if slot < hotbar {
                    self.move_to(stack, hotbar..end, false)
                } else {
                    self.move_to(stack, main..hotbar, false)
                }
            }
            // у наковальни в инвентаре сдвиг всегда пробует только входные слоты
            Layout::Anvil(_) => self.move_to(stack, 0..2, false),
            Layout::Grindstone => {
                if self.slots[0].is_none() || self.slots[1].is_none() {
                    self.move_to(stack, 0..2, false)
                } else if slot < hotbar {
                    self.move_to(stack, hotbar..end, false)
                } else {
                    self.move_to(stack, main..hotbar, false)
                }
            }
            Layout::Inventory if slot < main => self.move_to(stack, main..end, false),
            Layout::Inventory => {
                let worn = stack.as_ref().and_then(|s| self.rules.equip_slot(s));
                // щелчок по самой второй руке уводит щит из нее, а не обратно
                match worn.filter(|&at| at != slot && self.slots[at].is_none()) {
                    Some(at) => self.move_to(stack, at..at + 1, false),
                    None if (main..hotbar).contains(&slot) => {
                        self.move_to(stack, hotbar..end, false)
                    }
                    None if (hotbar..end).contains(&slot) => {
                        self.move_to(stack, main..hotbar, false)
                    }
                    None => self.move_to(stack, main..end, false),
                }
            }
        }
    }

    /// Возвращает стопку, какой она была, если что-то переложено.
    fn quick_move(&mut self, slot: usize) -> Option<Stack> {
        let before = self.slots[slot].clone()?;
        let mut moving = self.slots[slot].take();
        if self.is_result(slot)
            && let Some(made) = &mut moving
        {
            self.rules.finish(made);
        }
        let changed = self.route(slot, &mut moving);
        if !self.is_result(slot) {
            self.slots[slot] = moving;
            return changed.then_some(before);
        }
        if !changed {
            self.slots[slot] = Some(before);
            return None;
        }
        let mut made = before.clone();
        made.count -= moving.as_ref().map_or(0, |left| left.count);
        self.count_made(made);
        // не влезший остаток итога падает, а сетка расходуется; у точила и наковальни он пропадает
        let lost = matches!(
            self.layout,
            Layout::Grindstone | Layout::Anvil(_) | Layout::Cartography
        );
        self.consume();
        if !lost {
            self.dropped.extend(moving);
        }
        Some(before)
    }

    /// `canItemQuickReplace` без учета размера: слот пуст или в нем такое же.
    fn can_replace(&self, slot: usize, stack: &Stack) -> bool {
        match &self.slots[slot] {
            Some(held) => stack.same(held) && held.count <= self.rules.max_stack(stack),
            None => true,
        }
    }

    fn quick_craft(&mut self, slot: i32, button: i32) {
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
                if self.drag.kind < 2 || self.drag.kind == 2 && self.creative {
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
                        self.click(only as i32, kind, Input::Pickup);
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
            _ => self.rules.max_stack(source),
        };
        let mut remaining = source.count;
        for slot in slots {
            if self.can_replace(slot, source)
                && self.may_place(slot, source)
                && (self.drag.kind == 2 || source.count >= size)
            {
                let carry = count(&self.slots[slot]);
                let placed = (each + carry).min(self.limit(slot, source));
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
        if !self.may_pickup(slot) {
            return;
        }
        let Some(carried) = self.carried.clone() else {
            let amount = if primary {
                clicked.count
            } else {
                (clicked.count + 1) / 2
            };
            *self.carried = self.take(slot, amount);
            return;
        };
        if self.may_place(slot, &carried) {
            if clicked.same(&carried) {
                let amount = if primary { carried.count } else { 1 };
                let held = self.carried.take();
                *self.carried = self.insert(slot, held, amount);
            } else if carried.count <= self.limit(slot, &carried) {
                *self.carried = self.slots[slot].replace(carried);
            }
        } else if clicked.same(&carried) {
            // из слота, куда класть нельзя, берут только всю стопку и только если влезает в руку
            let room = self.rules.max_stack(&carried) - carried.count;
            if room < clicked.count {
                return;
            }
            if let Some(taken) = self.take(slot, clicked.count.min(room))
                && let Some(held) = self.carried.as_mut()
            {
                held.count += taken.count;
            }
        }
    }

    /// Цифра или клавиша второй руки над слотом.
    fn swap(&mut self, slot: usize, button: i32) {
        let hand = if button == OFFHAND_BUTTON {
            (self.layout == Layout::Inventory).then_some(OFFHAND_SLOT)
        } else {
            Some(self.layout.hotbar() + button as usize)
        };
        let source = match hand {
            Some(at) => self.slots[at].clone(),
            None => self.offhand.clone(),
        };
        let target = self.slots[slot].clone();
        let set_hand = |menu: &mut Self, stack: Option<Stack>| match hand {
            Some(at) => menu.slots[at] = stack,
            None => *menu.offhand = stack,
        };
        let Some(source) = source else {
            if let Some(mut target) = target
                && self.may_pickup(slot)
            {
                if self.is_result(slot) {
                    self.rules.finish(&mut target);
                    self.count_made(target.clone());
                }
                set_hand(self, Some(target));
                self.slots[slot] = None;
                if self.is_result(slot) {
                    self.consume();
                }
            }
            return;
        };
        if target.is_some() && !self.may_pickup(slot) || !self.may_place(slot, &source) {
            return;
        }
        let limit = self.limit(slot, &source);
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

    /// `Inventory.add`: что не влезло, в творческом пропадает, а в выживании падает.
    fn add(&mut self, stack: Stack) {
        let limit = self.rules.max_stack(&stack).min(99);
        let hotbar = self.layout.hotbar();
        let all = (hotbar..hotbar + 9).chain(self.layout.main()..hotbar);
        let mut left = Some(stack);
        // сначала в такие же неполные стопки: выбранная ячейка, вторая рука, весь инвентарь
        let offhand = (self.layout == Layout::Inventory).then_some(OFFHAND_SLOT);
        for place in [Some(hotbar + self.selected), offhand]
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
        if !self.creative {
            self.dropped.extend(left);
        }
    }

    fn throw(&mut self, slot: usize, button: i32) {
        if !self.may_pickup(slot) {
            return;
        }
        let amount = if button == 0 {
            1
        } else {
            count(&self.slots[slot])
        };
        let Some(mut thrown) = self.take(slot, amount) else {
            return;
        };
        self.dropped.push(thrown.clone());
        if button == 1 {
            while self.slots[slot]
                .as_ref()
                .is_some_and(|s| s.item == thrown.item)
            {
                let Some(next) = self.take(slot, amount) else {
                    break;
                };
                thrown = next;
                self.dropped.push(thrown.clone());
            }
        }
    }

    /// Двойной щелчок: собирает в руку такие же предметы отовсюду, сначала неполные стопки.
    fn gather(&mut self, slot: usize, button: i32) {
        // в окне торговли двойной щелчок ничего не собирает (`canTakeItemForPickAll`)
        if self.layout == Layout::Merchant {
            return;
        }
        let Some(carried) = self.carried.as_ref() else {
            return;
        };
        if self.slots[slot].is_some() && self.may_pickup(slot) {
            return;
        }
        let mut carried = carried.clone();
        let limit = self.rules.max_stack(&carried);
        let len = self.slots.len();
        for pass in 0..2 {
            for i in 0..len {
                let at = if button == 0 { i } else { len - 1 - i };
                if carried.count >= limit {
                    break;
                }
                if self.is_result(at) || !self.may_pickup(at) {
                    continue;
                }
                let Some(found) = self.slots[at].as_ref() else {
                    continue;
                };
                if !carried.same(found) || found.count > limit || pass == 0 && found.count == limit
                {
                    continue;
                }
                let amount = found.count.min(limit - carried.count);
                if amount < found.count && !self.may_place(at, found) {
                    continue;
                }
                if let Some(taken) = split(&mut self.slots[at], amount) {
                    carried.count += taken.count;
                }
            }
        }
        *self.carried = Some(carried);
    }

    /// Один клик.
    pub fn click(&mut self, slot: i32, button: i32, input: Input) {
        // станок пересчитывает итог только когда задеты его входные слоты: выбранный кнопкой
        // седьмой узор живет, пока их не трогают (`slotsChanged`)
        let loom = matches!(self.layout, Layout::Loom(_)).then(|| self.slots[..3].to_vec());
        self.apply(slot, button, input);
        if let Some(before) = loom {
            // щелчок отмечает слот измененным, даже если в нем все по-старому, а обмен
            // только когда меняет местами две одинаковые стопки
            let marked = usize::try_from(slot).is_ok_and(|slot| match input {
                Input::Pickup => slot < 3,
                Input::Swap if slot < 3 => {
                    let source = match usize::try_from(button) {
                        Ok(40) => &*self.offhand,
                        Ok(key @ 0..9) => &self.slots[self.layout.hotbar() + key],
                        _ => &None,
                    };
                    source.is_some() && *source == self.slots[slot]
                }
                _ => false,
            });
            if !marked && before[..] == self.slots[..3] {
                return;
            }
        }
        self.recraft();
    }

    fn apply(&mut self, slot: i32, button: i32, input: Input) {
        if input == Input::QuickCraft {
            self.quick_craft(slot, button);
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
                    if !self.may_pickup(slot) {
                        return;
                    }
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
            Input::Clone if self.creative && self.carried.is_none() => {
                let at = self.index(slot);
                if let Some(stack) = at.and_then(|i| self.slots[i].as_ref()) {
                    let mut copy = Stack {
                        count: self.rules.max_stack(stack),
                        ..stack.clone()
                    };
                    // копию итога делает своей только картографический стол (`safeClone`)
                    if self.layout == Layout::Cartography && at == self.layout.result() {
                        self.rules.finish(&mut copy);
                    }
                    *self.carried = Some(copy);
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

    /// Правила для эталона хранилищ: крафта там нет.
    struct Plain(HashMap<i32, (i32, bool)>, bool);

    impl Rules for Plain {
        fn max_stack(&self, stack: &Stack) -> i32 {
            self.0[&stack.item].0
        }

        fn accepts(&self, stack: &Stack) -> bool {
            !self.1 || self.0[&stack.item].1
        }

        fn equip_slot(&self, _: &Stack) -> Option<usize> {
            None
        }

        fn binds(&self, _: &Stack) -> bool {
            false
        }

        fn craft(&self, _: &[Option<Stack>], _: usize) -> Option<Stack> {
            None
        }

        fn remainder(&self, _: &Stack) -> Option<Stack> {
            None
        }

        fn cooks(&self, _: Cooker, _: &Stack) -> bool {
            false
        }

        fn fuel(&self, _: &Stack) -> bool {
            false
        }

        fn bucket(&self, _: &Stack) -> bool {
            false
        }

        fn cuts(&self, _: &Stack) -> usize {
            0
        }

        fn stonecut(&self, _: &Stack, _: i32) -> Option<Stack> {
            None
        }

        fn smithing_part(&self, _: usize, _: &Stack) -> bool {
            false
        }

        fn smith(&self, _: &[Option<Stack>]) -> Option<Stack> {
            None
        }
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
            let rules = Plain(palette.clone(), kind == 2);
            let mut drag = Drag::default();
            checked += 1;
            for (step, click) in clicks.split(" ;").filter(|s| !s.is_empty()).enumerate() {
                let (what, expected) = click.split_once(':').unwrap();
                let what: Vec<i32> = what.trim().split(' ').map(|s| s.parse().unwrap()).collect();
                let before = (slots.clone(), offhand.clone(), carried.clone());
                let mut menu = Menu {
                    market: None,
                    slots: &mut slots,
                    layout: Layout::Storage(container),
                    offhand: &mut offhand,
                    carried: &mut carried,
                    drag: &mut drag,
                    selected,
                    creative: true,
                    rules: &rules,
                    dropped: Vec::new(),
                    crafted: false,
                    made: Vec::new(),
                };
                menu.click(what[0], what[1], Input::from_id(what[2]).unwrap());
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
