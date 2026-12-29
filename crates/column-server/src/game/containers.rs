//! Окна игроков: инвентарь, верстак, камнерез, кузнечный стол, печи и хранилища (сундуки, бочки,
//! шалкеры, раздатчики, воронки).
//! Содержимое хранилищ лежит в данных блока-сущности чанка, клики меняют его сразу, а каждому
//! смотрящему уходят отличия от того, что он уже знает.

mod enchanting;

use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use crate::advancements::Event;
use super::holders::{Holder, write_single};
use super::stats::Kind;
use super::survival::SPECTATOR;
use super::{Game, Outbox, Player};
use crate::brewing;
use crate::enchanting::Offer;
use crate::furnace::{self, Cooker};
use crate::items::{Items, Stack};
use crate::maps::Atlas;
use crate::menu::Rules;
use crate::menu::{Cut, Drag, Input, Layout, Menu, OUTSIDE, PLAYER_SLOTS, Weave};
use crate::merchant::{self, Market, Trading};
use crate::placement::{self, Pos};
use crate::recipes::Rulebook;
use crate::rules::Rule;
use crate::stations::{self, Forge, Stations};
use column_protocol::clientbound::play;
use column_protocol::serverbound::{Claim, ContainerClick};
use column_protocol::text::Text;
use column_worldgen::features::level::{BlockView, flag};
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkService, EditView};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Первая ячейка основной части инвентаря в номерах `InventoryMenu`: она и полоска под ней идут в
/// окне сразу за хранилищем.
const MAIN: usize = 9;
/// `SoundSource.BLOCKS`.
pub(super) const BLOCKS_SOURCE: i32 = 4;
/// Звуки хранилищ слышны за 16 блоков, событие крышки видно за 64.
const HEARD: f64 = 16.0;
/// Категория звуков игроков.
pub(super) const PLAYERS_SOURCE: i32 = 7;
pub(super) const SEEN: f64 = 64.0;
/// Событие мира при работе кузнечного стола.
const SMITHING_USED: i32 = 1044;
const GRINDSTONE_USED: i32 = 1042;
const ANVIL_USED: i32 = 1030;
const ANVIL_BROKE: i32 = 1029;
/// Наковальни по мере износа.
const ANVILS: [&str; 3] = ["anvil", "chipped_anvil", "damaged_anvil"];
/// Дальность взаимодействия в творческом режиме с запасом открытого окна (`canInteractWithBlock`).
const REACH: f64 = 5.0 + 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Storage {
    Chest,
    Barrel,
    ShulkerBox,
    Dispenser,
    Dropper,
    Hopper,
    EnderChest,
}

impl Storage {
    pub(super) fn of(kind: &str) -> Option<Self> {
        Some(match kind {
            "chest" | "trapped_chest" | "copper_chest" | "weathering_copper_chest" => Self::Chest,
            "barrel" => Self::Barrel,
            "shulker_box" => Self::ShulkerBox,
            "dispenser" => Self::Dispenser,
            "dropper" => Self::Dropper,
            "hopper" => Self::Hopper,
            "ender_chest" => Self::EnderChest,
            _ => return None,
        })
    }

    /// Слотов в одном блоке.
    pub(super) fn size(self) -> usize {
        match self {
            Self::Chest | Self::Barrel | Self::ShulkerBox | Self::EnderChest => 27,
            Self::Dispenser | Self::Dropper => 9,
            Self::Hopper => 5,
        }
    }
}

/// Что показывает окно.
pub(super) enum Screen {
    /// Инвентарь самого игрока, номер окна 0.
    Own,
    /// Верстак: итог и сетка 3x3 живут, пока окно открыто.
    Table {
        pos: [Pos; 1],
        grid: Vec<Option<Stack>>,
    },
    /// Клетки хранилища: у большого сундука две, сначала правая половина.
    Storage { storage: Storage, blocks: Vec<Pos> },
    /// Груз вагонетки или лодки по номеру сущности.
    Cargo { entity: i32 },
    /// Поклажа лошади или ламы.
    Mount { entity: i32 },
    /// Книга на кафедре: одна ячейка, своих вещей у игрока в окне нет.
    Lectern { pos: [Pos; 1] },
    /// Маяк: ячейка платы за выбор эффектов.
    Beacon {
        pos: [Pos; 1],
        slots: [Option<Stack>; 1],
    },
    /// Печь и числа ее полосок, известные клиенту.
    Furnace {
        pos: [Pos; 1],
        cooker: Cooker,
        data: [Option<i16>; 4],
    },
    /// Варочная стойка и числа ее полосок, известные клиенту.
    Brewing {
        pos: [Pos; 1],
        data: [Option<i16>; 2],
    },
    /// Торговля с жителем: две оплаты, товар и выбранная строка списка.
    Merchant {
        entity: i32,
        slots: [Option<Stack>; 3],
        selected: usize,
    },
    /// Камнерез: сырье, итог и выбранный рецепт.
    Stonecutter {
        pos: [Pos; 1],
        slots: [Option<Stack>; 2],
        cut: Cut,
    },
    /// Кузнечный стол: три входных слота и итог.
    Smithing {
        pos: [Pos; 1],
        slots: [Option<Stack>; 4],
    },
    /// Точило: два входных слота и итог.
    Grindstone {
        pos: [Pos; 1],
        slots: [Option<Stack>; 3],
    },
    /// Ткацкий станок: знамя, краска, шаблон, итог и тик последнего звука.
    Loom {
        pos: [Pos; 1],
        slots: [Option<Stack>; 4],
        weave: Weave,
        heard: i64,
    },
    /// Стол зачарований: вещь и лазурит, предложение и то, что из его полосок знает клиент.
    Enchanting {
        pos: [Pos; 1],
        slots: [Option<Stack>; 2],
        offer: Offer,
        data: [Option<i16>; 10],
    },
    /// Картографический стол: карта, добавка, итог и тик последнего звука.
    Cartography {
        pos: [Pos; 1],
        slots: [Option<Stack>; 3],
        heard: i64,
    },
    /// Наковальня: предмет, добавка, итог, цена и имя из поля.
    Anvil {
        pos: [Pos; 1],
        slots: [Option<Stack>; 3],
        forge: Forge,
        name: Option<String>,
    },
}

impl Screen {
    /// Число единственной полоски данных камнереза и кузнечного стола: выбранный рецепт и
    /// признак, что из трех предметов ничего не выходит.
    fn number(&self) -> Option<i16> {
        match self {
            Self::Stonecutter { cut, .. } => Some(cut.selected as i16),
            Self::Anvil { forge, .. } => Some(forge.cost as i16),
            Self::Loom { weave, .. } => Some(weave.selected as i16),
            Self::Smithing { slots, .. } => {
                let full = slots[..3].iter().all(Option::is_some);
                Some(i16::from(full && slots[3].is_none()))
            }
            _ => None,
        }
    }

    /// Входные слоты окна, живущие, пока оно открыто: при закрытии они возвращаются игроку.
    fn take_inputs(&mut self) -> Vec<Stack> {
        let inputs = match self {
            Self::Table { grid, .. } => &mut grid[1..],
            Self::Stonecutter { slots, .. } => &mut slots[..1],
            Self::Smithing { slots, .. } => &mut slots[..3],
            Self::Loom { slots, .. } => &mut slots[..3],
            Self::Grindstone { slots, .. }
            | Self::Anvil { slots, .. }
            | Self::Cartography { slots, .. } => &mut slots[..2],
            Self::Merchant { slots, .. } => &mut slots[..2],
            Self::Enchanting { slots, .. } => &mut slots[..],
            Self::Beacon { slots, .. } => &mut slots[..],
            _ => return Vec::new(),
        };
        inputs.iter_mut().filter_map(Option::take).collect()
    }
}

/// Открытое окно игрока.
pub(super) struct Window {
    id: i32,
    screen: Screen,
    drag: Drag,
    /// Номер состояния окна, растет с каждым отправленным изменением.
    state: i32,
    /// Что клиент, насколько известно, видит в слотах. `None`: неизвестно, прислать заново.
    known: Vec<Option<Option<Stack>>>,
    known_carried: Option<Option<Stack>>,
}

/// Что выйдет из окна, если щелчок заберет итог.
struct Making {
    recipe: String,
    /// Ячейки сырья и то, что в них лежало.
    inputs: std::ops::Range<usize>,
    grid: Vec<Option<Stack>>,
}

impl Game<'_> {
    /// При `doLimitedCrafting` крафтить можно только открытые рецепты.
    fn unlocked_recipes(&self, id: u64) -> Option<BTreeSet<String>> {
        if !self.shared.rules.on(Rule::LimitedCrafting) {
            return None;
        }
        self.players.get(&id).map(|p| p.book.known().clone())
    }

    /// Щелчок по ячейке итога: каким рецептом она заполнена.
    fn about_to_craft(&self, screen: &Screen, slot: i32, slots: &[Option<Stack>]) -> Option<Making> {
        let recipes = &self.shared.recipes;
        let (items, loot) = (&self.shared.item_table, &self.shared.loot);
        let (result, inputs) = match screen {
            Screen::Own => (0, 1..5),
            Screen::Table { .. } => (0, 1..10),
            Screen::Stonecutter { .. } => (1, 0..1),
            Screen::Smithing { .. } => (3, 0..3),
            _ => return None,
        };
        if usize::try_from(slot) != Ok(result) || slots.get(result)?.is_none() {
            return None;
        }
        let grid = slots.get(inputs.clone())?;
        let recipe = match screen {
            Screen::Own => recipes.matching(grid, 2, items, loot),
            Screen::Table { .. } => recipes.matching(grid, 3, items, loot),
            Screen::Stonecutter { cut, .. } => recipes.cut_name(grid[0].as_ref()?, cut.selected),
            _ => recipes.smith_name(grid),
        }?;
        Some(Making {
            recipe: recipe.to_string(),
            inputs,
            grid: grid.to_vec(),
        })
    }

    /// Итог забран: рецепт открывается в книге и засчитывается достижениям.
    fn crafted(&mut self, id: u64, made: Making) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let now = self.shown(player, player.window.as_ref().map_or(&player.own, |w| w).screen());
        let changed = now.is_some_and(|now| now.get(made.inputs.clone()) != Some(&made.grid[..]));
        if !changed {
            return;
        }
        let grid: Vec<i32> = made.grid.iter().flatten().map(|s| s.item).collect();
        self.award_recipes(id, std::slice::from_ref(&made.recipe));
        self.achieve(
            id,
            Event::Crafted {
                recipe: &made.recipe,
                grid: &grid,
            },
        );
    }
}

impl Window {
    pub(super) fn screen(&self) -> &Screen {
        &self.screen
    }

    pub(super) fn screen_mut(&mut self) -> &mut Screen {
        &mut self.screen
    }
}

impl Player {
    /// Что показывает окно с этим номером, если оно открыто у игрока.
    pub(super) fn open_screen(&self, number: i32) -> Option<&Screen> {
        match &self.window {
            Some(window) => (window.id == number).then_some(&window.screen),
            None => (number == 0).then_some(&self.own.screen),
        }
    }

    /// Номер открытого окна маяка и место самого маяка.
    pub(super) fn beacon_window(&self) -> Option<(i32, Pos)> {
        match &self.window {
            Some(Window {
                id,
                screen: Screen::Beacon { pos, .. },
                ..
            }) => Some((*id, pos[0])),
            _ => None,
        }
    }
}

impl Window {
    fn new(id: i32, screen: Screen) -> Self {
        Self {
            id,
            screen,
            drag: Drag::default(),
            state: 0,
            known: Vec::new(),
            known_carried: None,
        }
    }

    pub(super) fn own() -> Self {
        Self::new(0, Screen::Own)
    }

    /// Блоки, без которых окно не может оставаться открытым.
    fn blocks(&self) -> &[Pos] {
        match &self.screen {
            Screen::Own
            | Screen::Cargo { .. }
            | Screen::Mount { .. }
            | Screen::Merchant { .. } => &[],
            Screen::Table { pos, .. }
            | Screen::Furnace { pos, .. }
            | Screen::Brewing { pos, .. }
            | Screen::Stonecutter { pos, .. }
            | Screen::Smithing { pos, .. }
            | Screen::Loom { pos, .. }
            | Screen::Grindstone { pos, .. }
            | Screen::Cartography { pos, .. }
            | Screen::Enchanting { pos, .. }
            | Screen::Lectern { pos }
            | Screen::Beacon { pos, .. }
            | Screen::Anvil { pos, .. } => pos,
            Screen::Storage { blocks, .. } => blocks,
        }
    }
}

/// Совпадает ли то, что клиент считает лежащим в слоте, с тем, что лежит.
fn matches(claim: Option<&Claim>, stack: Option<&Stack>) -> bool {
    match (claim, stack) {
        (None, None) => true,
        (Some(claim), Some(stack)) => {
            // значения компонентов клиент прислал хешами, поэтому такие стопки пересылаются всегда
            stack.saved.is_none()
                && stack.components == Default::default()
                && claim.added.is_empty()
                && claim.removed.is_empty()
                && (claim.item, claim.count) == (stack.item, stack.count)
        }
        _ => false,
    }
}

fn next_state(window: &mut Window) -> i32 {
    window.state = (window.state + 1) & 32767;
    window.state
}

/// Отсылает клиенту то, что в окне разошлось с известным ему.
fn send_changes(
    window: &mut Window,
    out: &Outbox,
    carried: &Option<Stack>,
    slots: &[Option<Stack>],
) {
    window.known.resize(slots.len(), None);
    for (i, stack) in slots.iter().enumerate() {
        if window.known[i].as_ref() == Some(stack) {
            continue;
        }
        let state = next_state(window);
        let wire = stack.as_ref().map(Stack::wire);
        out.packet(play::container_set_slot(
            window.id,
            state,
            i as i16,
            wire.as_ref(),
        ));
        window.known[i] = Some(stack.clone());
    }
    if window.known_carried.as_ref() != Some(carried) {
        let wire = carried.as_ref().map(Stack::wire);
        out.packet(play::set_cursor_item(wire.as_ref()));
        window.known_carried = Some(carried.clone());
    }
}

/// `Inventory.add`: сначала в неполные стопки, потом в пустые ячейки. Возвращает, сколько не влезло.
pub(super) fn add_to_inventory(table: &Items, player: &mut Player, stack: &Stack) -> i32 {
    add_to_slots(table, &mut player.inventory, player.held, stack)
}

/// То же самое для отдельного набора ячеек инвентаря с выбранной ячейкой пояса `held`.
pub(super) fn add_to_slots(
    table: &Items,
    inventory: &mut [Option<Stack>],
    held: usize,
    stack: &Stack,
) -> i32 {
    let order = std::iter::once(HOTBAR + held)
        .chain([OFFHAND])
        .chain(HOTBAR..HOTBAR + 9)
        .chain(MAIN..HOTBAR);
    let limit = table.max_stack(stack).min(99);
    let mut left = stack.count;
    for slot in order.clone() {
        if let Some(held) = inventory[slot].as_mut()
            && held.same(stack)
            && held.count < limit
        {
            let moved = left.min(limit - held.count);
            held.count += moved;
            left -= moved;
        }
    }
    for slot in order.skip(2) {
        if left > 0 && inventory[slot].is_none() {
            let moved = left.min(limit);
            inventory[slot] = Some(Stack {
                count: moved,
                ..stack.clone()
            });
            left -= moved;
        }
    }
    left
}

/// Отсылает окно целиком.
fn send_all(window: &mut Window, out: &Outbox, carried: &Option<Stack>, slots: Vec<Option<Stack>>) {
    let wire: Vec<_> = slots.iter().map(|s| s.as_ref().map(Stack::wire)).collect();
    let held = carried.as_ref().map(Stack::wire);
    let state = next_state(window);
    out.packet(play::container_set_content(
        window.id,
        state,
        &wire,
        held.as_ref(),
    ));
    window.known = slots.into_iter().map(Some).collect();
    window.known_carried = Some(carried.clone());
}

/// Слоты одного блока из списка `Items` его данных.
pub(super) fn read_items(table: &Items, nbt: Option<&Tag>, size: usize) -> Vec<Option<Stack>> {
    let mut items = vec![None; size];
    if let Some(Tag::List(list)) = nbt.and_then(|n| n.get("Items")) {
        for (slot, stack) in list.iter().filter_map(|t| table.read(t)) {
            if let Some(place) = items.get_mut(slot) {
                *place = Some(stack);
            }
        }
    }
    items
}

/// Записывает слоты блока в `Items`, остальные его данные не трогает.
pub(super) fn write_items(table: &Items, view: &mut EditView, pos: Pos, items: &[Option<Stack>]) {
    let stacks = items.iter().enumerate();
    let list = stacks
        .filter_map(|(i, s)| Some(table.write(i, s.as_ref()?)))
        .collect();
    let mut fields = match view.block_entity(pos).as_deref() {
        Some(Tag::Compound(fields)) => fields.clone(),
        _ => Vec::new(),
    };
    fields.retain(|(name, _)| name != "Items");
    fields.push(("Items".to_string(), Tag::List(list)));
    view.set_block_entity(pos, Arc::new(Tag::Compound(fields)));
}

fn distance_to_block(eye: [f64; 3], pos: Pos) -> f64 {
    let low = [pos.0, pos.1, pos.2].map(f64::from);
    (0..3)
        .map(|i| (low[i] - eye[i]).max(eye[i] - (low[i] + 1.0)).max(0.0))
        .map(|d| d * d)
        .sum::<f64>()
        .sqrt()
}

impl Game<'_> {
    pub(super) fn kind_at(&self, pos: Pos) -> &str {
        placement::kind(&self.shared.world.blocks, self.block(pos))
    }

    fn property_at(&self, pos: Pos, name: &str) -> String {
        let reg = &self.shared.world.blocks.reg;
        reg.property(self.block(pos), name)
            .unwrap_or("")
            .to_string()
    }

    /// Две половины большого сундука, сначала правая, или один блок (`ChestBlock.combine`).
    pub(super) fn chest_halves(&self, pos: Pos) -> Vec<Pos> {
        let half = self.property_at(pos, "type");
        if half != "left" && half != "right" {
            return vec![pos];
        }
        let facing = self.property_at(pos, "facing");
        // к соседу: у левой половины по часовой стрелке от лицевой стороны
        let clockwise = half == "left";
        let step = match (facing.as_str(), clockwise) {
            ("north", true) | ("south", false) => (1, 0, 0),
            ("north", false) | ("south", true) => (-1, 0, 0),
            ("east", true) | ("west", false) => (0, 0, 1),
            _ => (0, 0, -1),
        };
        let other = placement::offset(pos, step);
        let reg = &self.shared.world.blocks.reg;
        let paired = reg.block_index_of(self.block(other)) == reg.block_index_of(self.block(pos))
            && self.property_at(other, "facing") == facing
            && self.property_at(other, "type") == if clockwise { "right" } else { "left" };
        match (paired, clockwise) {
            (false, _) => vec![pos],
            (true, true) => vec![other, pos],
            (true, false) => vec![pos, other],
        }
    }

    /// Крышке мешает блок: сундуку проводящий блок сверху, шалкеру что угодно перед крышкой.
    fn storage_blocked(&self, storage: Storage, pos: Pos) -> bool {
        let data = &self.shared.world.blocks;
        match storage {
            Storage::Chest | Storage::EnderChest => {
                let above = self.block((pos.0, pos.1 + 1, pos.2));
                data.flags(above) & flag::CONDUCTOR != 0
            }
            Storage::ShulkerBox => {
                let step = match self.property_at(pos, "facing").as_str() {
                    "up" => (0, 1, 0),
                    "down" => (0, -1, 0),
                    "north" => (0, 0, -1),
                    "south" => (0, 0, 1),
                    "west" => (-1, 0, 0),
                    _ => (1, 0, 0),
                };
                let front = placement::offset(pos, step);
                // крышка выдвигается на полблока в сторону лицевой грани
                let low = [pos.0, pos.1, pos.2].map(f64::from);
                let step = [step.0, step.1, step.2].map(f64::from);
                let min: [f64; 3] = std::array::from_fn(|i| {
                    low[i] + if step[i] > 0.0 { 1.0 } else { step[i] * 0.5 } + 1.0e-6
                });
                let max: [f64; 3] = std::array::from_fn(|i| {
                    let top = low[i] + 1.0;
                    top + if step[i] < 0.0 { -1.0 } else { step[i] * 0.5 } - 1.0e-6
                });
                placement::intersects(data, self.block(front), front, min, max)
            }
            _ => false,
        }
    }

    /// Слоты одного блока, как их считают команды; `None`, если хранить тут нечего.
    pub(super) fn container_items(&self, pos: Pos) -> Option<Vec<Option<Stack>>> {
        if let Some(furnace) = self.furnace_state(pos) {
            return Some(furnace.items.to_vec());
        }
        if let Some(stand) = self.stand_state(pos) {
            return Some(stand.items.to_vec());
        }
        let kind = self.kind_at(pos);
        let size = match Storage::of(kind) {
            Some(Storage::EnderChest) => return None,
            Some(storage) => storage.size(),
            None => match kind {
                "crafter" => 9,
                "chiseled_bookshelf" => 6,
                kind if kind.ends_with("_shelf") => 3,
                _ => return None,
            },
        };
        let nbt = self.block_entity_at(pos)?;
        Some(read_items(&self.shared.item_table, nbt.as_deref(), size))
    }

    /// Содержимое хранилища по его блокам. `None`, если чанк еще не готов.
    fn contents(
        &self,
        player: &Player,
        storage: Storage,
        blocks: &[Pos],
    ) -> Option<Vec<Option<Stack>>> {
        if storage == Storage::EnderChest {
            return Some(player.ender.clone());
        }
        let mut items = Vec::with_capacity(blocks.len() * storage.size());
        for &pos in blocks {
            let slot = self.slots.get(&chunk_of_block(pos))?;
            let chunk = &slot.chunk.as_ref()?.full.chunk;
            let nbt = chunk.block_entity_nbt.get(&pos).map(|t| &**t);
            items.extend(read_items(&self.shared.item_table, nbt, storage.size()));
        }
        Some(items)
    }

    /// Все слоты окна в порядке ванили. `None`, если чанк хранилища еще не готов.
    fn shown(&self, player: &Player, screen: &Screen) -> Option<Vec<Option<Stack>>> {
        let main = &player.inventory[MAIN..MAIN + PLAYER_SLOTS];
        Some(match screen {
            Screen::Own => player.inventory.to_vec(),
            Screen::Table { grid, .. } => grid.iter().chain(main).cloned().collect(),
            Screen::Stonecutter { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Smithing { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Loom { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Grindstone { slots, .. }
            | Screen::Anvil { slots, .. }
            | Screen::Cartography { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Enchanting { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Beacon { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Merchant { slots, .. } => slots.iter().chain(main).cloned().collect(),
            Screen::Storage { storage, blocks } => {
                let mut slots = self.contents(player, *storage, blocks)?;
                slots.extend_from_slice(main);
                slots
            }
            Screen::Mount { entity } => {
                let mut slots = self.pack_slots(*entity)?;
                slots.extend_from_slice(main);
                slots
            }
            Screen::Cargo { entity } => {
                let mut slots = self.cargo(*entity)?.items.clone();
                slots.extend_from_slice(main);
                slots
            }
            Screen::Furnace { pos, .. } => {
                let found = self.furnace_state(pos[0])?;
                found.items.iter().chain(main).cloned().collect()
            }
            Screen::Lectern { pos } => vec![Some(self.lectern_book(pos[0])?)],
            Screen::Brewing { pos, .. } => {
                let found = self.stand_state(pos[0])?;
                found.items.iter().chain(main).cloned().collect()
            }
        })
    }

    /// `PaymentSlot.remove(1)`: забирает плату из окна маяка. `false`, если платить нечем.
    pub(super) fn take_payment(&mut self, id: u64) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let Some(Window {
            screen: Screen::Beacon { slots, .. },
            known,
            ..
        }) = &mut player.window
        else {
            return false;
        };
        let Some(stack) = &mut slots[0] else {
            return false;
        };
        stack.count -= 1;
        if stack.count <= 0 {
            slots[0] = None;
        }
        // клиент должен увидеть новую ячейку
        if let Some(slot) = known.first_mut() {
            *slot = None;
        }
        self.sync_inventory(id);
        true
    }

    /// Окно книги на кафедре (`LecternMenu`): книга и номер открытой страницы.
    pub(super) fn open_lectern_window(&mut self, id: u64, pos: Pos) {
        let title = self
            .block_entity_at(pos)
            .flatten()
            .and_then(|nbt| nbt.get("CustomName").cloned())
            .unwrap_or_else(|| Text::translate("container.lectern", Vec::new()).tag());
        let menu = self.shared.registries.id("menu", "minecraft:lectern");
        let menu = menu.unwrap_or(0);
        let page = self.lectern_page(pos);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.windows = player.windows % 100 + 1;
        let mut window = Window::new(player.windows, Screen::Lectern { pos: [pos] });
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        let player = &self.players[&id];
        let Some(slots) = self.shown(player, &window.screen) else {
            return;
        };
        send_all(&mut window, &player.out, &player.carried, slots);
        player
            .out
            .packet(play::container_set_data(window.id, 0, page as i16));
        if let Some(player) = self.players.get_mut(&id) {
            player.window = Some(window);
        }
    }

    /// Новая страница видна всем, кто смотрит в эту кафедру.
    pub(super) fn send_lectern_page(&self, pos: Pos, page: i32) {
        for player in self.players.values() {
            if let Some(window) = &player.window
                && matches!(&window.screen, Screen::Lectern { pos: [at] } if *at == pos)
            {
                player
                    .out
                    .packet(play::container_set_data(window.id, 0, page as i16));
            }
        }
    }

    /// Щелчок по печи. `true`, если он потрачен на нее.
    pub(super) fn open_furnace(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        let Some(cooker) = Cooker::of(self.kind_at(pos)) else {
            return false;
        };
        if player.sneaking && holding {
            return false;
        }
        self.close_window(id, service);
        if !self.watch_furnace(pos) {
            return true;
        }
        let title = self
            .slots
            .get(&chunk_of_block(pos))
            .and_then(|s| s.chunk.as_ref())
            .and_then(|c| c.full.chunk.block_entity_nbt.get(&pos))
            .and_then(|nbt| nbt.get("CustomName").cloned())
            .unwrap_or_else(|| {
                let key = format!("container.{}", cooker.name());
                Text::translate(&key, Vec::new()).tag()
            });
        let menu = format!("minecraft:{}", cooker.name());
        let menu = self.shared.registries.id("menu", &menu).unwrap_or(0);
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        player.windows = player.windows % 100 + 1;
        let screen = Screen::Furnace {
            pos: [pos],
            cooker,
            data: [None; 4],
        };
        let mut window = Window::new(player.windows, screen);
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        let player = &self.players[&id];
        let Some(slots) = self.shown(player, &window.screen) else {
            return true;
        };
        send_all(&mut window, &player.out, &player.carried, slots);
        if let Some(player) = self.players.get_mut(&id) {
            player.window = Some(window);
        }
        self.send_furnace_data();
        self.award_custom(id, &format!("interact_with_{}", cooker.name()), 1);
        true
    }

    /// Щелчок по варочной стойке. `true`, если он потрачен на нее.
    pub(super) fn open_stand(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        if self.kind_at(pos) != "brewing_stand" || player.sneaking && holding {
            return false;
        }
        self.close_window(id, service);
        if !self.watch_stand(pos) {
            return true;
        }
        let title = self
            .block_entity_at(pos)
            .flatten()
            .and_then(|nbt| nbt.get("CustomName").cloned())
            .unwrap_or_else(|| Text::translate("container.brewing", Vec::new()).tag());
        let menu = self.shared.registries.id("menu", "minecraft:brewing_stand");
        let menu = menu.unwrap_or(0);
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        player.windows = player.windows % 100 + 1;
        let screen = Screen::Brewing {
            pos: [pos],
            data: [None; 2],
        };
        let mut window = Window::new(player.windows, screen);
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        let player = &self.players[&id];
        let Some(slots) = self.shown(player, &window.screen) else {
            return true;
        };
        send_all(&mut window, &player.out, &player.carried, slots);
        if let Some(player) = self.players.get_mut(&id) {
            player.window = Some(window);
        }
        self.send_stand_data();
        self.award_custom(id, "interact_with_brewingstand", 1);
        true
    }

    /// Досылает время варки и запас топлива всем, кто смотрит в стойку.
    pub(super) fn send_stand_data(&mut self) {
        let mut updates = Vec::new();
        for (&id, player) in &self.players {
            let Some(Window {
                screen: Screen::Brewing { pos, .. },
                ..
            }) = &player.window
            else {
                continue;
            };
            if let Some(found) = self.stand_state(pos[0]) {
                updates.push((id, [found.time, found.fuel].map(|v| v as i16)));
            }
        }
        for (id, values) in updates {
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            let Some(Window {
                id: number,
                screen: Screen::Brewing { data, .. },
                ..
            }) = &mut player.window
            else {
                continue;
            };
            for (i, value) in values.into_iter().enumerate() {
                if data[i].replace(value) != Some(value) {
                    player
                        .out
                        .packet(play::container_set_data(*number, i as i16, value));
                }
            }
        }
    }

    /// Смотрит ли кто-нибудь в эту стойку.
    pub(super) fn watched_stand(&self, pos: Pos) -> bool {
        self.players.values().any(|p| {
            p.window.as_ref().is_some_and(|w| {
                matches!(&w.screen, Screen::Brewing { .. }) && w.blocks().contains(&pos)
            })
        })
    }

    /// Досылает числа полосок всем, кто смотрит в печь.
    pub(super) fn send_furnace_data(&mut self) {
        let mut updates = Vec::new();
        for (&id, player) in &self.players {
            let Some(Window {
                screen: Screen::Furnace { pos, .. },
                ..
            }) = &player.window
            else {
                continue;
            };
            if let Some(found) = self.furnace_state(pos[0]) {
                let values = [found.lit, found.lit_total, found.cooking, found.total];
                updates.push((id, values.map(|v| v as i16)));
            }
        }
        for (id, values) in updates {
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            let Some(Window {
                id: number,
                screen: Screen::Furnace { data, .. },
                ..
            }) = &mut player.window
            else {
                continue;
            };
            for (i, value) in values.into_iter().enumerate() {
                if data[i].replace(value) != Some(value) {
                    player
                        .out
                        .packet(play::container_set_data(*number, i as i16, value));
                }
            }
        }
    }

    /// Смотрит ли кто-нибудь в эту печь.
    pub(super) fn watched_furnace(&self, pos: Pos) -> bool {
        self.players.values().any(|p| {
            p.window.as_ref().is_some_and(|w| {
                matches!(&w.screen, Screen::Furnace { .. }) && w.blocks().contains(&pos)
            })
        })
    }

    /// Записывает содержимое в данные блоков.
    fn store_contents(
        &mut self,
        storage: Storage,
        blocks: &[Pos],
        items: &[Option<Stack>],
        service: &ChunkService,
    ) {
        let table = &self.shared.item_table;
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(blocks[0]), |view| {
            for (&pos, part) in blocks.iter().zip(items.chunks(storage.size())) {
                write_items(table, view, pos, part);
                placement::contents_changed(data, view, pos, random);
            }
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// `unpackLootTable`: добыча постройки раскладывается при первом открытии.
    /// Возвращает таблицу, по которой разложена добыча.
    pub(super) fn unpack_loot(
        &mut self,
        pos: Pos,
        size: usize,
        service: &ChunkService,
    ) -> Option<String> {
        let pending = self
            .slots
            .get(&chunk_of_block(pos))
            .and_then(|s| s.chunk.as_ref())
            .and_then(|c| c.full.chunk.loot.get(&pos));
        let shared = self.shared;
        let table = pending.map(|p| p.0.clone()).filter(|t| shared.loot.has(t))?;
        let fresh = self.random.next_long();
        let explore = self.explorer([pos.0, pos.1, pos.2].map(f64::from));
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            let Some((table, seed)) = view.take_loot(pos) else {
                return;
            };
            let seed = if seed == 0 { fresh } else { seed };
            let nbt = view.block_entity(pos);
            let mut slots = read_items(&shared.item_table, nbt.as_deref(), size);
            // у вазы вещь лежит не в списке
            let state = view.get(pos.0, pos.1, pos.2);
            if let Some(holder) = Holder::of(placement::kind(&shared.world.blocks, state)) {
                slots = holder.read(&shared.item_table, nbt.as_deref());
            }
            let biome = view.block_biome(pos.0, pos.1, pos.2).to_string();
            let items = &shared.item_table;
            shared
                .loot
                .fill(items, &table, seed, Some(&biome), Some(&explore), &mut slots);
            let state = view.get(pos.0, pos.1, pos.2);
            match Holder::of(placement::kind(&shared.world.blocks, state))
                .and_then(Holder::single_field)
            {
                Some(field) => write_single(items, view, pos, field, slots[0].as_ref()),
                None => write_items(items, view, pos, &slots),
            }
            placement::contents_changed(&shared.world.blocks, view, pos, random);
        });
        let ((), edited) = result?;
        self.publish(edited);
        Some(table)
    }

    /// Заголовок окна: свое имя хранилища или имя по виду.
    fn title(&self, storage: Storage, blocks: &[Pos]) -> Tag {
        let custom = blocks.iter().find_map(|&pos| self.custom_name(pos));
        custom.unwrap_or_else(|| {
            let key = match storage {
                Storage::Chest if blocks.len() > 1 => "container.chestDouble",
                Storage::Chest => "container.chest",
                Storage::Barrel => "container.barrel",
                Storage::ShulkerBox => "container.shulkerBox",
                Storage::Dispenser => "container.dispenser",
                Storage::Dropper => "container.dropper",
                Storage::Hopper => "container.hopper",
                Storage::EnderChest => "container.enderchest",
            };
            Text::translate(key, Vec::new()).tag()
        })
    }

    /// Окно груза вагонетки или лодки.
    pub(super) fn open_cargo(&mut self, id: u64, entity: i32) {
        if self
            .players
            .get(&id)
            .is_none_or(|p| p.game_mode == SPECTATOR || !p.vitals.alive())
        {
            return;
        }
        let Some(title) = self.cargo_title(entity) else {
            return;
        };
        self.drop_window(id);
        self.unpack_cargo(entity);
        let Some(items) = self.cargo(entity).map(|cargo| cargo.items.clone()) else {
            return;
        };
        let menu = match items.len() {
            5 => "minecraft:hopper",
            _ => "minecraft:generic_9x3",
        };
        let menu = self.shared.registries.id("menu", menu).unwrap_or(0);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.windows = player.windows % 100 + 1;
        let mut window = Window::new(player.windows, Screen::Cargo { entity });
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        let mut slots = items;
        slots.extend_from_slice(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
        send_all(&mut window, &player.out, &player.carried, slots);
        player.window = Some(window);
    }

    /// Окно поклажи лошади или ламы (`openHorseInventory`).
    pub(super) fn open_mount(&mut self, id: u64, entity: i32) {
        if self
            .players
            .get(&id)
            .is_none_or(|p| p.game_mode == SPECTATOR || !p.vitals.alive())
        {
            return;
        }
        let Some((.., columns)) = self.pack_of(entity) else {
            return;
        };
        self.drop_window(id);
        let Some(mut slots) = self.pack_slots(entity) else {
            return;
        };
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.windows = player.windows % 100 + 1;
        let mut window = Window::new(player.windows, Screen::Mount { entity });
        player.out.packet(play::mount_screen_open(
            window.id,
            columns as i32,
            entity,
        ));
        slots.extend_from_slice(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
        send_all(&mut window, &player.out, &player.carried, slots);
        player.window = Some(window);
    }

    /// С кем торгует игрок.
    pub(super) fn trading_with(&self, player: &Player) -> Option<i32> {
        match player.window.as_ref()?.screen {
            Screen::Merchant { entity, .. } => Some(entity),
            _ => None,
        }
    }

    /// Окно торговли и список сделок (`openTradingScreen`).
    pub(super) fn open_trading(&mut self, id: u64, entity: i32, name: Text) {
        self.drop_window(id);
        let menu = self.shared.registries.id("menu", "minecraft:merchant");
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.windows = player.windows % 100 + 1;
        let screen = Screen::Merchant {
            entity,
            slots: Default::default(),
            selected: 0,
        };
        let mut window = Window::new(player.windows, screen);
        let title = name.tag();
        let menu = menu.unwrap_or(0);
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        let mut slots = vec![None; 3];
        slots.extend_from_slice(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
        send_all(&mut window, &player.out, &player.carried, slots);
        player.window = Some(window);
        self.send_offers(id, entity);
    }

    /// Список сделок тому, кто торгует.
    pub(super) fn send_offers(&mut self, id: u64, entity: i32) {
        let Some((offers, level, xp)) = self.offers_of(entity) else {
            return;
        };
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(window) = &player.window else {
            return;
        };
        // у бродячего торговца нет ни ступеней, ни пополнения запасов
        let settled = !self.wandering(entity);
        let packet = play::merchant_offers(window.id, &offers, level, xp, settled, settled);
        player.out.packet(packet);
    }

    /// Игрок выбрал строку: в слоты оплаты переезжает нужное из инвентаря (`tryMoveItems`).
    pub(super) fn select_trade(&mut self, id: u64, index: i32) {
        let items = &self.shared.item_table;
        let Some(entity) = self.players.get(&id).and_then(|p| self.trading_with(p)) else {
            return;
        };
        let trades = self.trades_of(entity);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // окно вынуто, чтобы инвентарь можно было менять целиком
        let Some(mut window) = player.window.take() else {
            return;
        };
        let trade = usize::try_from(index).ok().and_then(|i| trades.get(i));
        let (
            Screen::Merchant {
                slots, selected, ..
            },
            Some(trade),
        ) = (&mut window.screen, trade)
        else {
            player.window = Some(window);
            return;
        };
        *selected = index as usize;
        // прежняя оплата возвращается, и только если влезла вся
        for slot in &mut slots[..2] {
            let Some(stack) = slot.take() else {
                continue;
            };
            let left = add_to_inventory(items, player, &stack);
            if left > 0 {
                *slot = Some(Stack {
                    count: left,
                    ..stack
                });
            }
        }
        if slots[0].is_none() && slots[1].is_none() {
            let prices = [Some(&trade.deal.buy), trade.deal.buy_b.as_ref()];
            for (slot, price) in slots.iter_mut().zip(prices) {
                let Some(price) = price else {
                    continue;
                };
                for from in &mut player.inventory[MAIN..MAIN + PLAYER_SLOTS] {
                    let Some(stack) = from.as_mut().filter(|s| merchant::fits(price, s)) else {
                        continue;
                    };
                    if slot.as_ref().is_some_and(|held| !held.same(stack)) {
                        continue;
                    }
                    let held = slot.as_ref().map_or(0, |s| s.count);
                    let moved = (items.max_stack(stack) - held).min(stack.count);
                    stack.count -= moved;
                    *slot = Some(Stack {
                        count: held + moved,
                        ..stack.clone()
                    });
                    if stack.count == 0 {
                        *from = None;
                    }
                    if held + moved >= items.max_stack(&Stack::new(price.item, 1)) {
                        break;
                    }
                }
            }
        }
        let market = Market {
            items,
            trades,
            selected: index as usize,
            done: Vec::new(),
        };
        slots[2] = market.offered(slots);
        let shown: Vec<Option<Stack>> = slots
            .iter()
            .chain(&player.inventory[MAIN..MAIN + PLAYER_SLOTS])
            .cloned()
            .collect();
        send_changes(&mut window, &player.out, &player.carried, &shown);
        player.window = Some(window);
        self.send_inventory(id);
    }

    /// Кладет в груз новые слоты и досылает их смотрящим.
    pub(super) fn store_cargo(&mut self, entity: i32, items: Vec<Option<Stack>>) {
        let Some(cargo) = self.cargo_mut(entity) else {
            return;
        };
        if cargo.items == items {
            return;
        }
        cargo.items = items;
        let watching: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.window.as_ref().is_some_and(
                    |w| matches!(w.screen, Screen::Cargo { entity: seen } if seen == entity),
                )
            })
            .map(|(&id, _)| id)
            .collect();
        for id in watching {
            let player = &self.players[&id];
            let Some(window) = &player.window else {
                continue;
            };
            let Some(slots) = self.shown(player, &window.screen) else {
                continue;
            };
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            if let Some(window) = &mut player.window {
                send_changes(window, &player.out, &player.carried, &slots);
            }
        }
    }

    /// `useWithoutItem` хранилищ. `true`, если щелчок потрачен на него.
    pub(super) fn open_storage(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        // присевший с предметом в руке строит, а не открывает
        if player.sneaking && holding {
            return false;
        }
        let Some(storage) = Storage::of(self.kind_at(pos)) else {
            return false;
        };
        let blocks = match storage {
            Storage::Chest => self.chest_halves(pos),
            _ => vec![pos],
        };
        if blocks.iter().any(|&p| self.storage_blocked(storage, p)) {
            return true;
        }
        self.close_window(id, service);
        for &p in &blocks {
            if let Some(table) = self.unpack_loot(p, storage.size(), service) {
                self.achieve(id, Event::Loot(&table));
            }
        }
        let player = &self.players[&id];
        let Some(items) = self.contents(player, storage, &blocks) else {
            return true;
        };
        let title = self.title(storage, &blocks);
        let menu = match storage {
            Storage::Chest if blocks.len() > 1 => "minecraft:generic_9x6",
            Storage::Chest | Storage::Barrel | Storage::EnderChest => "minecraft:generic_9x3",
            Storage::ShulkerBox => "minecraft:shulker_box",
            Storage::Dispenser | Storage::Dropper => "minecraft:generic_3x3",
            Storage::Hopper => "minecraft:hopper",
        };
        let menu = self.shared.registries.id("menu", menu).unwrap_or(0);
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        player.windows = player.windows % 100 + 1;
        let screen = Screen::Storage {
            storage,
            blocks: blocks.clone(),
        };
        let mut window = Window::new(player.windows, screen);
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        let mut slots = items;
        slots.extend_from_slice(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
        send_all(&mut window, &player.out, &player.carried, slots);
        player.window = Some(window);
        for &p in &blocks {
            self.open_count_changed(storage, p, 1, service);
        }
        let reg = &self.shared.world.blocks.reg;
        let stat = match storage {
            Storage::Chest if reg.name(self.block(pos)) == "minecraft:trapped_chest" => {
                "trigger_trapped_chest"
            }
            Storage::Chest => "open_chest",
            Storage::Barrel => "open_barrel",
            Storage::EnderChest => "open_enderchest",
            Storage::ShulkerBox => "open_shulker_box",
            Storage::Dispenser => "inspect_dispenser",
            Storage::Dropper => "inspect_dropper",
            Storage::Hopper => "inspect_hopper",
        };
        self.award_custom(id, stat, 1);
        true
    }

    /// Щелчок по верстаку. `true`, если он потрачен на него.
    pub(super) fn open_table(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        if player.sneaking && holding || self.kind_at(pos) != "crafting_table" {
            return false;
        }
        self.close_window(id, service);
        let title = Text::translate("container.crafting", Vec::new()).tag();
        let menu = self.shared.registries.id("menu", "minecraft:crafting");
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        player.windows = player.windows % 100 + 1;
        let screen = Screen::Table {
            pos: [pos],
            grid: vec![None; 10],
        };
        let mut window = Window::new(player.windows, screen);
        player
            .out
            .packet(play::open_screen(window.id, menu.unwrap_or(0), &title));
        let slots = std::iter::repeat_n(None, 10)
            .chain(player.inventory[MAIN..MAIN + PLAYER_SLOTS].iter().cloned())
            .collect();
        send_all(&mut window, &player.out, &player.carried, slots);
        player.window = Some(window);
        self.award_custom(id, "interact_with_crafting_table", 1);
        true
    }

    /// Щелчок по камнерезу или кузнечному столу. `true`, если он потрачен на него.
    pub(super) fn open_station(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        let (menu, title, screen, slots) = match self.kind_at(pos) {
            "stonecutter" => (
                "minecraft:stonecutter",
                "container.stonecutter",
                Screen::Stonecutter {
                    pos: [pos],
                    slots: Default::default(),
                    cut: Cut::default(),
                },
                2,
            ),
            "smithing_table" => (
                "minecraft:smithing",
                "container.upgrade",
                Screen::Smithing {
                    pos: [pos],
                    slots: Default::default(),
                },
                4,
            ),
            "loom" => (
                "minecraft:loom",
                "container.loom",
                Screen::Loom {
                    pos: [pos],
                    slots: Default::default(),
                    weave: Weave::default(),
                    heard: -1,
                },
                4,
            ),
            "grindstone" => (
                "minecraft:grindstone",
                "container.grindstone_title",
                Screen::Grindstone {
                    pos: [pos],
                    slots: Default::default(),
                },
                3,
            ),
            "cartography_table" => (
                "minecraft:cartography_table",
                "container.cartography_table",
                Screen::Cartography {
                    pos: [pos],
                    slots: Default::default(),
                    heard: -1,
                },
                3,
            ),
            "enchantment_table" => (
                "minecraft:enchantment",
                "container.enchant",
                Screen::Enchanting {
                    pos: [pos],
                    slots: Default::default(),
                    offer: Offer::default(),
                    data: [None; 10],
                },
                2,
            ),
            "beacon" => (
                "minecraft:beacon",
                "container.beacon",
                Screen::Beacon {
                    pos: [pos],
                    slots: Default::default(),
                },
                1,
            ),
            kind if ANVILS.contains(&kind) => (
                "minecraft:anvil",
                "container.repair",
                Screen::Anvil {
                    pos: [pos],
                    slots: Default::default(),
                    forge: Forge::default(),
                    name: None,
                },
                3,
            ),
            _ => return false,
        };
        if player.sneaking && holding {
            return false;
        }
        self.close_window(id, service);
        let own_name = matches!(screen, Screen::Enchanting { .. } | Screen::Beacon { .. })
            .then(|| self.custom_name(pos))
            .flatten();
        let title = own_name.unwrap_or_else(|| Text::translate(title, Vec::new()).tag());
        let menu = self.shared.registries.id("menu", menu);
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        player.windows = player.windows % 100 + 1;
        let mut window = Window::new(player.windows, screen);
        player
            .out
            .packet(play::open_screen(window.id, menu.unwrap_or(0), &title));
        let slots = std::iter::repeat_n(None, slots)
            .chain(player.inventory[MAIN..MAIN + PLAYER_SLOTS].iter().cloned())
            .collect();
        send_all(&mut window, &player.out, &player.carried, slots);
        // у точила и картографического стола полосок нет, а лишняя роняет клиент; стол
        // зачарований шлет свои десять сам
        if !matches!(
            window.screen,
            Screen::Grindstone { .. }
                | Screen::Cartography { .. }
                | Screen::Enchanting { .. }
                | Screen::Beacon { .. }
        ) {
            player.out.packet(play::container_set_data(window.id, 0, 0));
        }
        let stat = match window.screen {
            Screen::Stonecutter { .. } => Some("interact_with_stonecutter"),
            Screen::Smithing { .. } => Some("interact_with_smithing_table"),
            Screen::Loom { .. } => Some("interact_with_loom"),
            Screen::Grindstone { .. } => Some("interact_with_grindstone"),
            Screen::Cartography { .. } => Some("interact_with_cartography_table"),
            Screen::Anvil { .. } => Some("interact_with_anvil"),
            Screen::Beacon { .. } => Some("interact_with_beacon"),
            _ => None,
        };
        player.window = Some(window);
        if let Some(stat) = stat {
            self.award_custom(id, stat, 1);
        }
        self.send_beacon_data();
        self.offer_table(id);
        true
    }

    /// Свое имя блока с данными.
    fn custom_name(&self, pos: Pos) -> Option<Tag> {
        let slot = self.slots.get(&chunk_of_block(pos))?;
        let nbt = slot.chunk.as_ref()?.full.chunk.block_entity_nbt.get(&pos)?;
        nbt.get("CustomName").cloned()
    }

    /// Кнопка окна: выбор рецепта камнереза или узора ткацкого станка.
    pub(super) fn container_button(
        &mut self,
        id: u64,
        container: i32,
        button: i32,
        service: &ChunkService,
    ) {
        let lectern = self.players.get(&id).and_then(|p| match &p.window {
            Some(Window {
                id: open,
                screen: Screen::Lectern { pos },
                ..
            }) if *open == container && p.game_mode != SPECTATOR => Some(pos[0]),
            _ => None,
        });
        if let Some(pos) = lectern {
            self.lectern_button(id, pos, button, service);
            return;
        }
        let table = self.players.get(&id).is_some_and(|p| {
            p.game_mode != SPECTATOR
                && p.window.as_ref().is_some_and(|w| {
                    w.id == container && matches!(w.screen, Screen::Enchanting { .. })
                })
        });
        if table {
            self.enchant_at_table(id, button);
            return;
        }
        let rules = Rulebook {
            items: &self.shared.item_table,
            loot: &self.shared.loot,
            recipes: &self.shared.recipes,
            shulker: false,
            language: &self.shared.language,
            field: None,
            levels: 0,
            atlas: Some(Atlas {
                items: &self.shared.item_table,
                maps: &self.shared.maps,
                dir: self.saved.map(|s| &s.dir),
            }),
            unlocked: None,
        };
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let creative = player.creative();
        let Some(window) = player.window.as_mut().filter(|w| w.id == container) else {
            return;
        };
        let (layout, inputs) = match &window.screen {
            Screen::Stonecutter { slots, cut, .. } => (Layout::Stonecutter(*cut), slots.to_vec()),
            Screen::Loom { slots, weave, .. } => (Layout::Loom(*weave), slots.to_vec()),
            _ => return,
        };
        let before = window.screen.number();
        let size = inputs.len();
        let mut shown = inputs;
        shown.extend_from_slice(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
        let mut menu = Menu {
            market: None,
            slots: &mut shown,
            layout,
            offhand: &mut None,
            carried: &mut player.carried,
            drag: &mut window.drag,
            selected: player.held,
            creative,
            rules: &rules,
            dropped: Vec::new(),
            crafted: false,
            made: Vec::new(),
        };
        if !menu.button(button) {
            return;
        }
        let after = menu.layout;
        match &mut window.screen {
            Screen::Stonecutter { slots, cut, .. } => {
                slots.clone_from_slice(&shown[..size]);
                if let Layout::Stonecutter(now) = after {
                    *cut = now;
                }
            }
            Screen::Loom { slots, weave, .. } => {
                slots.clone_from_slice(&shown[..size]);
                if let Layout::Loom(now) = after {
                    *weave = now;
                }
            }
            _ => return,
        }
        let selected = window.screen.number();
        send_changes(window, &player.out, &player.carried, &shown);
        if let Some(value) = selected.filter(|_| selected != before) {
            player
                .out
                .packet(play::container_set_data(container, 0, value));
        }
    }

    /// Звук камнереза и событие кузнечного стола, когда из них забрали изготовленное.
    fn station_used(&mut self, pos: Pos, smithing: bool) {
        if smithing {
            let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
            self.send_near(center, SEEN, &play::level_event(SMITHING_USED, pos, 0));
            return;
        }
        self.block_sound(pos, "ui.stonecutter.take_result");
    }

    /// Опыт за снятые чары и звук точила.
    fn grindstone_used(&mut self, pos: Pos, top: Option<&Stack>, bottom: Option<&Stack>) {
        let stations = Stations {
            items: &self.shared.item_table,
            loot: &self.shared.loot,
            language: &self.shared.language,
        };
        let amount = stations.ground(top, bottom);
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        if amount > 0 {
            let half = (amount + 1) / 2;
            let value = half + self.random.next_int_bounded(half);
            self.award(center, value);
        }
        self.send_near(center, SEEN, &play::level_event(GRINDSTONE_USED, pos, 0));
    }

    /// Списывает уровни, бьет наковальню и проигрывает ее звук.
    fn anvil_used(&mut self, id: u64, pos: Pos, cost: i32, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let creative = player.creative();
        if !creative {
            self.give_levels(id, -cost);
        }
        let state = self.block(pos);
        let kind = self.kind_at(pos).to_string();
        let data = &self.shared.world.blocks;
        let mut event = ANVIL_USED;
        // `AnvilBlock.damage`: двенадцать из ста, не в творческом
        if !creative && ANVILS.contains(&kind.as_str()) && self.random.next_float() < 0.12 {
            let next = ANVILS
                .iter()
                .skip_while(|&&name| name != kind.as_str())
                .nth(1)
                .and_then(|name| data.reg.block_index(&format!("minecraft:{name}")));
            let new = next.map_or(data.air, |block| data.reg.with_properties_of(block, state));
            if next.is_none() {
                event = ANVIL_BROKE;
            }
            let random = &mut self.random;
            let result = service.edit(chunk_of_block(pos), |view| {
                placement::replace(data, view, pos, new, random);
            });
            if let Some((_, edited)) = result {
                self.publish(edited);
            }
        }
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        self.send_near(center, SEEN, &play::level_event(event, pos, 0));
    }

    /// Новое имя из поля наковальни.
    pub(super) fn rename_item(&mut self, id: u64, name: &str) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let creative = player.creative();
        let levels = player.xp.level;
        let Some(window) = &mut player.window else {
            return;
        };
        let Screen::Anvil {
            slots,
            forge,
            name: held,
            ..
        } = &mut window.screen
        else {
            return;
        };
        let Some(name) = stations::field_name(name) else {
            return;
        };
        if held.as_deref() == Some(name.as_str()) {
            return;
        }
        let rules = Rulebook {
            items: &self.shared.item_table,
            loot: &self.shared.loot,
            recipes: &self.shared.recipes,
            shulker: false,
            language: &self.shared.language,
            field: Some(&name),
            levels,
            atlas: Some(Atlas {
                items: &self.shared.item_table,
                maps: &self.shared.maps,
                dir: self.saved.map(|s| &s.dir),
            }),
            unlocked: None,
        };
        let (result, now) = rules.forge(&slots[..2], creative);
        slots[2] = result;
        let changed = now.cost != forge.cost;
        *forge = now;
        *held = Some(name);
        let shown: Vec<_> = slots
            .iter()
            .chain(&player.inventory[MAIN..MAIN + PLAYER_SLOTS])
            .cloned()
            .collect();
        send_changes(window, &player.out, &player.carried, &shown);
        if changed {
            let cost = now.cost as i16;
            player
                .out
                .packet(play::container_set_data(window.id, 0, cost));
        }
    }

    /// Сколько игроков держат хранилище открытым.
    fn viewers_of(&self, pos: Pos) -> usize {
        self.players
            .values()
            .filter(|p| p.window.as_ref().is_some_and(|w| w.blocks().contains(&pos)))
            .count()
    }

    pub(super) fn send_near(&self, center: [f64; 3], range: f64, packet: &[u8]) {
        self.send_near_except(center, range, None, packet);
    }

    pub(super) fn send_near_except(
        &self,
        center: [f64; 3],
        range: f64,
        except: Option<u64>,
        packet: &[u8],
    ) {
        for (&id, player) in &self.players {
            let [x, y, z] = player.position;
            let distance =
                (x - center[0]).powi(2) + (y - center[1]).powi(2) + (z - center[2]).powi(2);
            if Some(id) != except && distance < range * range {
                player.out.packet(packet.to_vec());
            }
        }
    }

    /// Открыли или закрыли: крышка, звук и свойство `open` бочки. `delta` это изменение числа.
    fn open_count_changed(
        &mut self,
        storage: Storage,
        pos: Pos,
        delta: isize,
        service: &ChunkService,
    ) {
        if Storage::of(self.kind_at(pos)) != Some(storage) {
            return;
        }
        let now = self.viewers_of(pos);
        let before = now.saturating_add_signed(-delta);
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let name = data.reg.name(state).to_string();
        let center = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 0.5,
            f64::from(pos.2) + 0.5,
        ];
        if matches!(
            storage,
            Storage::Chest | Storage::ShulkerBox | Storage::EnderChest
        ) {
            let block = self.shared.registries.id("block", &name).unwrap_or(0);
            let packet = play::block_event(pos, 1, now.min(255) as u8, block);
            self.send_near(center, SEEN, &packet);
        }
        if (before == 0) == (now == 0) {
            return;
        }
        let action = if now > 0 { "open" } else { "close" };
        let (sound, at) = match storage {
            Storage::Chest => {
                // большой сундук звучит один раз, посередине
                let half = self.property_at(pos, "type");
                if half == "left" {
                    return;
                }
                let mut at = center;
                if half == "right" {
                    let other = self.chest_halves(pos);
                    if let Some(&second) = other.get(1) {
                        at[0] += f64::from(second.0 - pos.0) * 0.5;
                        at[2] += f64::from(second.2 - pos.2) * 0.5;
                    }
                }
                let metal = if !name.contains("copper_chest") {
                    "chest"
                } else if name.contains("oxidized") {
                    "copper_chest_oxidized"
                } else if name.contains("weathered") {
                    "copper_chest_weathered"
                } else {
                    "copper_chest"
                };
                (format!("minecraft:block.{metal}.{action}"), at)
            }
            Storage::Barrel => {
                let open = if now > 0 { "true" } else { "false" };
                let facing = self.property_at(pos, "facing");
                self.set_open(pos, open, service);
                let mut at = center;
                match facing.as_str() {
                    "up" => at[1] += 0.5,
                    "down" => at[1] -= 0.5,
                    "north" => at[2] -= 0.5,
                    "south" => at[2] += 0.5,
                    "west" => at[0] -= 0.5,
                    _ => at[0] += 0.5,
                }
                (format!("minecraft:block.barrel.{action}"), at)
            }
            Storage::ShulkerBox => (format!("minecraft:block.shulker_box.{action}"), center),
            Storage::EnderChest => (format!("minecraft:block.ender_chest.{action}"), center),
            Storage::Dispenser | Storage::Dropper | Storage::Hopper => return,
        };
        let Ok(sound) = self.shared.registries.id("sound_event", &sound) else {
            return;
        };
        let pitch = self.random.next_float() * 0.1 + 0.9;
        let seed = self.random.next_long();
        let packet = play::sound(sound, BLOCKS_SOURCE, at, 0.5, pitch, seed);
        self.send_near(at, HEARD, &packet);
    }

    fn set_open(&mut self, pos: Pos, open: &str, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        let Some(next) = data.reg.with_property(state, "open", open) else {
            return;
        };
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::replace(data, view, pos, next, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Снимает окно игрока: стопка из руки возвращается в инвентарь, а блоки узнают об этом в
    /// [`Self::finish_closing`].
    pub(super) fn drop_window(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(window) = player.window.take() else {
            return;
        };
        if let Some(carried) = player.carried.take() {
            self.give(id, carried);
        }
        if let Screen::Merchant { entity, .. } = window.screen {
            self.dismiss_customer(entity, id);
        }
        match window.screen {
            Screen::Storage { storage, blocks } => self.closing.push((storage, blocks)),
            mut screen => {
                for stack in screen.take_inputs() {
                    self.give(id, stack);
                }
            }
        }
    }

    /// Все, что лежит в сетках крафта: у ушедшего из игры это падает в мир.
    pub(super) fn take_crafting(&mut self, id: u64) -> Vec<Stack> {
        let Some(player) = self.players.get_mut(&id) else {
            return Vec::new();
        };
        let mut found: Vec<Stack> = player.inventory[1..5]
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        player.inventory[0] = None;
        if let Some(window) = &mut player.window {
            found.extend(window.screen.take_inputs());
        }
        found
    }

    /// Игрок закрыл свой инвентарь: стопка из руки и сетка 2x2 возвращаются на место.
    fn close_own(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.own.drag = Drag::default();
        let carried = player.carried.take();
        let grid = self.take_crafting(id);
        if carried.is_none() && grid.is_empty() {
            return;
        }
        for stack in carried.into_iter().chain(grid) {
            self.give(id, stack);
        }
    }

    fn finish_closing(&mut self, service: &ChunkService) {
        for (storage, blocks) in std::mem::take(&mut self.closing) {
            for pos in blocks {
                self.open_count_changed(storage, pos, -1, service);
            }
        }
    }

    fn close_window(&mut self, id: u64, service: &ChunkService) {
        self.drop_window(id);
        self.finish_closing(service);
    }

    /// `Inventory.placeItemBackInInventory`: что не влезло, падает перед игроком.
    pub(super) fn give(&mut self, id: u64, stack: Stack) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let left = add_to_inventory(&self.shared.item_table, player, &stack);
        self.send_inventory(id);
        if left > 0 {
            self.throw(
                id,
                Stack {
                    count: left,
                    ..stack
                },
            );
        }
    }

    /// Весь инвентарь игрока заново.
    pub(super) fn send_inventory(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let slots = player.inventory.to_vec();
        send_all(&mut player.own, &player.out, &player.carried, slots);
    }

    /// Досылает инвентарь и открытое окно после правки мимо щелчков.
    pub(super) fn sync_inventory(&mut self, id: u64) {
        self.send_inventory(id);
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(window) = &player.window else {
            return;
        };
        let Some(slots) = self.shown(player, &window.screen) else {
            return;
        };
        if let Some(player) = self.players.get_mut(&id)
            && let Some(window) = &mut player.window
        {
            send_changes(window, &player.out, &player.carried, &slots);
        }
    }

    /// `/give`: стопки по образцу кладутся в инвентарь, не влезшее падает перед получателем.
    pub(crate) fn grant_stack(&mut self, id: u64, one: &Stack, mut count: i32) {
        let most = self.shared.item_table.max_stack(one);
        let sized = |count| {
            let mut stack = one.clone();
            stack.count = count;
            stack
        };
        while count > 0 {
            let size = most.min(count).max(1);
            count -= size;
            let Some(player) = self.players.get_mut(&id) else {
                return;
            };
            let stack = sized(size);
            let left = add_to_inventory(&self.shared.item_table, player, &stack);
            // в творческом лишнее пропадает, как у `Inventory.add`
            if left == 0 || player.creative() {
                self.pickup_sound(id);
            } else {
                self.throw_after(id, sized(left), 0);
            }
        }
        self.sync_inventory(id);
    }

    fn pickup_sound(&mut self, id: u64) {
        let Ok(sound) = self
            .shared
            .registries
            .id("sound_event", "minecraft:entity.item.pickup")
        else {
            return;
        };
        let Some(position) = self.players.get(&id).map(|p| p.position) else {
            return;
        };
        let pitch = ((self.random.next_float() - self.random.next_float()) * 0.7 + 1.0) * 2.0;
        let seed = self.random.next_long();
        let packet = play::sound(sound, PLAYERS_SOURCE, position, 0.2, pitch, seed);
        self.send_near_except(position, HEARD, None, &packet);
    }

    /// `/clear` (`clearOrCountMatchingItems`): убирает или при нулевом пределе только считает.
    /// Возвращает, сколько предметов подошло.
    pub(crate) fn clear_items(
        &mut self,
        id: u64,
        matches: &dyn Fn(i32) -> bool,
        limit: Option<i32>,
    ) -> i32 {
        let Some(player) = self.players.get_mut(&id) else {
            return 0;
        };
        let counting = limit == Some(0);
        let mut found = 0;
        let mut take = |slot: &mut Option<Stack>| {
            let Some(stack) = slot.as_mut().filter(|s| matches(s.item)) else {
                return;
            };
            let amount = match limit {
                Some(limit) if !counting => stack.count.min(limit - found),
                _ => stack.count,
            };
            found += amount;
            if !counting {
                stack.count -= amount;
                if stack.count <= 0 {
                    *slot = None;
                }
            }
        };
        // порядок ванили: пояс, карман, броня снизу вверх, вторая рука, сетка крафта, курсор
        let order = (HOTBAR..HOTBAR + 9)
            .chain(MAIN..HOTBAR)
            .chain([8, 7, 6, 5, OFFHAND, 1, 2, 3, 4]);
        for slot in order {
            take(&mut player.inventory[slot]);
        }
        take(&mut player.carried);
        let (recipes, items) = (&self.shared.recipes, &self.shared.item_table);
        let grid = &player.inventory[1..5];
        let locked = self.shared.rules.on(Rule::LimitedCrafting)
            && recipes.locked(grid, 2, items, &self.shared.loot, player.book.known());
        player.inventory[0] = (!locked)
            .then(|| recipes.craft(grid, 2, items, &self.shared.loot))
            .flatten();
        self.sync_inventory(id);
        found
    }

    /// Клиент закрыл окно с этим номером.
    pub(super) fn close_window_by(&mut self, id: u64, number: i32, service: &ChunkService) {
        let player = self.players.get(&id);
        if number == 0 {
            self.close_own(id);
        } else if player.is_some_and(|p| p.window.as_ref().is_some_and(|w| w.id == number)) {
            self.close_window(id, service);
        }
    }

    /// Клик по слоту инвентаря или открытого окна.
    pub(super) fn container_click(
        &mut self,
        id: u64,
        click: ContainerClick,
        service: &ChunkService,
    ) {
        let Some(input) = Input::from_id(click.input) else {
            return;
        };
        let own = click.container == 0;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // окно вынимается на время щелчка
        let mut window = if own {
            std::mem::replace(&mut player.own, Window::own())
        } else {
            match player.window.take_if(|w| w.id == click.container) {
                Some(window) => window,
                None => return,
            }
        };
        let creative = player.creative();
        if let Screen::Furnace { pos, .. } = &window.screen {
            self.watch_furnace(pos[0]);
        }
        if let Screen::Brewing { pos, .. } = &window.screen {
            self.watch_stand(pos[0]);
        }
        let player = &self.players[&id];
        let Some(mut slots) = self.shown(player, &window.screen) else {
            if let Some(player) = self.players.get_mut(&id) {
                player.window = Some(window);
            }
            return;
        };
        if matches!(window.screen, Screen::Lectern { .. }) {
            // из книги на кафедре щелчками ничего не взять
            send_all(&mut window, &player.out, &player.carried, slots);
            if let Some(player) = self.players.get_mut(&id) {
                player.window = Some(window);
            }
            return;
        }
        let (layout, shulker) = match &window.screen {
            Screen::Own => (Layout::Inventory, false),
            Screen::Table { .. } => (Layout::Table, false),
            Screen::Storage { storage, .. } => (
                Layout::Storage(slots.len() - PLAYER_SLOTS),
                *storage == Storage::ShulkerBox,
            ),
            Screen::Cargo { .. } => (Layout::Storage(slots.len() - PLAYER_SLOTS), false),
            Screen::Mount { entity } => {
                let Some((saddle, body, ..)) = self.pack_of(*entity) else {
                    return;
                };
                let size = slots.len() - PLAYER_SLOTS;
                (Layout::Mount { size, saddle, body }, false)
            }
            Screen::Furnace { cooker, .. } => (Layout::Furnace(*cooker), false),
            Screen::Brewing { .. } => (Layout::Brewing, false),
            Screen::Stonecutter { cut, .. } => (Layout::Stonecutter(*cut), false),
            Screen::Smithing { .. } => (Layout::Smithing, false),
            Screen::Loom { weave, .. } => (Layout::Loom(*weave), false),
            Screen::Grindstone { .. } => (Layout::Grindstone, false),
            Screen::Cartography { .. } => (Layout::Cartography, false),
            Screen::Enchanting { .. } => (Layout::Enchanting, false),
            Screen::Beacon { .. } => (Layout::Beacon, false),
            Screen::Anvil { forge, .. } => (Layout::Anvil(*forge), false),
            Screen::Merchant { .. } => (Layout::Merchant, false),
            Screen::Lectern { .. } => return,
        };
        let mut market = match &window.screen {
            Screen::Merchant {
                entity, selected, ..
            } => Some(Market {
                items: &self.shared.item_table,
                trades: self.trades_of(*entity),
                selected: *selected,
                done: Vec::new(),
            }),
            _ => None,
        };
        let player_levels = self.players.get(&id).map_or(0, |p| p.xp.level);
        let field = match &window.screen {
            Screen::Anvil { name, .. } => name.clone(),
            _ => None,
        };
        let before = slots.clone();
        let made = self.about_to_craft(&window.screen, i32::from(click.slot), &before);
        let number = window.screen.number();
        let unlocked = self.unlocked_recipes(id);
        let rules = Rulebook {
            items: &self.shared.item_table,
            loot: &self.shared.loot,
            recipes: &self.shared.recipes,
            shulker,
            language: &self.shared.language,
            field: field.as_deref(),
            levels: player_levels,
            atlas: Some(Atlas {
                items: &self.shared.item_table,
                maps: &self.shared.maps,
                dir: self.saved.map(|s| &s.dir),
            }),
            unlocked: unlocked.as_ref(),
        };
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // в своем инвентаре вторая рука это слот окна
        let mut nowhere = None;
        let offhand = if own {
            &mut nowhere
        } else {
            &mut player.inventory[OFFHAND]
        };
        let mut menu = Menu {
            market: market.as_mut().map(|m| m as &mut dyn Trading),
            slots: &mut slots,
            layout,
            offhand,
            carried: &mut player.carried,
            drag: &mut window.drag,
            selected: player.held,
            creative,
            rules: &rules,
            dropped: Vec::new(),
            crafted: false,
            made: Vec::new(),
        };
        // остаток итога крафта при быстром переносе падает не из руки (`drop(stack, false)`)
        let by_hand = !matches!(input, Input::QuickMove) || i32::from(click.slot) == OUTSIDE;
        menu.click(i32::from(click.slot), i32::from(click.button), input);
        let dropped = std::mem::take(&mut menu.dropped);
        let taken_results = std::mem::take(&mut menu.made);
        let (after, crafted) = (menu.layout, menu.crafted);

        // клиент уже показывает свой вариант: то, в чем он прав, слать не надо
        window.known.resize(slots.len(), None);
        for (slot, claim) in &click.changed {
            let Ok(slot) = usize::try_from(*slot) else {
                continue;
            };
            if let (Some(actual), Some(known)) = (slots.get(slot), window.known.get_mut(slot)) {
                *known = matches(claim.as_ref(), actual.as_ref()).then(|| actual.clone());
            }
        }
        window.known_carried = matches(click.carried.as_ref(), player.carried.as_ref())
            .then(|| player.carried.clone());

        let mut changed_furnace = None;
        let mut smelted = None;
        let mut changed_stand = None;
        let mut changed_cargo = None;
        let mut changed_pack = None;
        let mut used_station = None;
        let (mut ground, mut forged, mut woven) = (None, None, None);
        let mut charted = None;
        let now = self.game_time;
        let traded = market
            .map(|m| (m.trades, m.done))
            .filter(|m| !m.1.is_empty());
        let bought = traded.is_some();
        // из стойки забрали бутылку с зельем
        let brewed = matches!(window.screen, Screen::Brewing { .. })
            && (0..brewing::SLOTS.min(3)).any(|i| before[i].is_some() && slots[i].is_none());
        let mut recount = false;
        let changed_storage = match &mut window.screen {
            Screen::Lectern { .. } => None,
            Screen::Merchant { slots: kept, .. } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                None
            }
            Screen::Own => {
                player.inventory.clone_from_slice(&slots);
                None
            }
            Screen::Table { grid, .. } => {
                let (kept, main) = slots.split_at(grid.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                grid.clone_from_slice(kept);
                None
            }
            Screen::Stonecutter {
                pos,
                slots: kept,
                cut,
            } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                if let Layout::Stonecutter(now) = after {
                    *cut = now;
                }
                used_station = crafted.then_some((pos[0], false));
                None
            }
            Screen::Smithing { pos, slots: kept } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                used_station = crafted.then_some((pos[0], true));
                None
            }
            Screen::Loom {
                pos,
                slots: kept,
                weave,
                heard,
            } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                if let Layout::Loom(after) = after {
                    *weave = after;
                }
                // звук не чаще раза в тик
                if crafted && *heard != now {
                    *heard = now;
                    woven = Some(pos[0]);
                }
                None
            }
            Screen::Cartography {
                pos,
                slots: kept,
                heard,
            } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                // звук не чаще раза в тик
                if crafted && *heard != now {
                    *heard = now;
                    charted = Some(pos[0]);
                }
                None
            }
            Screen::Enchanting { slots: kept, .. } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                // предложение пересчитывается, только когда задеты слоты стола
                recount = kept[..] != own[..];
                kept.clone_from_slice(own);
                None
            }
            Screen::Beacon { slots: kept, .. } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                None
            }
            Screen::Grindstone { pos, slots: kept } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                if crafted {
                    ground = Some((pos[0], [before[0].clone(), before[1].clone()]));
                }
                None
            }
            Screen::Anvil {
                pos,
                slots: kept,
                forge,
                ..
            } => {
                let (own, main) = slots.split_at(kept.len());
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(main);
                kept.clone_from_slice(own);
                if crafted {
                    forged = Some((pos[0], forge.cost));
                }
                if let Layout::Anvil(now) = after {
                    *forge = now;
                }
                None
            }
            Screen::Storage { storage, blocks } => {
                let size = slots.len() - PLAYER_SLOTS;
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(&slots[size..]);
                if *storage == Storage::EnderChest {
                    player.ender = slots[..size].to_vec();
                    None
                } else {
                    (slots[..size] != before[..size])
                        .then(|| (*storage, blocks.clone(), slots[..size].to_vec()))
                }
            }
            Screen::Mount { entity } => {
                let size = slots.len() - PLAYER_SLOTS;
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(&slots[size..]);
                changed_pack =
                    (slots[..size] != before[..size]).then(|| (*entity, slots[..size].to_vec()));
                None
            }
            Screen::Cargo { entity } => {
                let size = slots.len() - PLAYER_SLOTS;
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(&slots[size..]);
                changed_cargo =
                    (slots[..size] != before[..size]).then(|| (*entity, slots[..size].to_vec()));
                None
            }
            Screen::Furnace { pos, .. } => {
                let size = furnace::SLOTS;
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(&slots[size..]);
                changed_furnace = (slots[..size] != before[..size]).then(|| {
                    // взятый итог забирает и накопленный опыт
                    let (was, now) = (&before[furnace::RESULT], &slots[furnace::RESULT]);
                    let count = |s: &Option<Stack>| s.as_ref().map_or(0, |s| s.count);
                    let gone = count(was) - count(now);
                    smelted = was.as_ref().filter(|_| gone > 0).map(|w| (w.item, gone));
                    (pos[0], slots[..size].to_vec(), gone > 0)
                });
                None
            }
            Screen::Brewing { pos, .. } => {
                let size = brewing::SLOTS;
                player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(&slots[size..]);
                changed_stand =
                    (slots[..size] != before[..size]).then(|| (pos[0], slots[..size].to_vec()));
                None
            }
        };
        if click.state != window.state {
            send_all(&mut window, &player.out, &player.carried, slots);
        } else {
            send_changes(&mut window, &player.out, &player.carried, &slots);
        }
        if let Some(now) = window.screen.number().filter(|&n| number != Some(n)) {
            player
                .out
                .packet(play::container_set_data(window.id, 0, now));
        }
        let watched = window.blocks().to_vec();
        if own {
            player.own = window;
        } else {
            player.window = Some(window);
        }

        if recount {
            self.offer_table(id);
        }
        if let Some((entity, items)) = changed_cargo {
            self.store_cargo(entity, items);
        }
        if let Some((entity, items)) = changed_pack {
            self.set_pack_slots(entity, &items);
        }
        if let Some((trades, done)) = traded {
            self.finish_trades(id, trades, &done);
        }
        if let Some((storage, blocks, items)) = changed_storage {
            self.store_contents(storage, &blocks, &items, service);
        }
        if let Some(made) = made {
            self.crafted(id, made);
        }
        if brewed {
            self.achieve(id, Event::Brewed);
        }
        for stack in taken_results {
            self.count_stat(id, Kind::Crafted, stack.item, stack.count);
        }
        if bought {
            let height = self.players.get(&id).map_or(0.0, |p| p.position[1]);
            self.achieve(id, Event::Traded(height));
            self.award_custom(id, "traded_with_villager", 1);
        }
        if let Some((pos, items, taken)) = changed_furnace {
            let mut used = Vec::new();
            if let Some(live) = self.furnaces.get_mut(&pos) {
                live.furnace.replace(&items, &self.shared.recipes);
                if taken {
                    used = std::mem::take(&mut live.furnace.used);
                }
            }
            let names: Vec<String> = used.iter().map(|u| u.0.clone()).collect();
            self.award_recipes(id, &names);
            if let Some(at) = self.players.get(&id).map(|p| p.position) {
                self.furnace_reward(&used, at);
            }
            if let Some((item, count)) = smelted {
                self.count_stat(id, Kind::Crafted, item, count);
            }
            self.save_furnace(pos, None, service);
        }
        if let Some((pos, items)) = changed_stand {
            self.fill_stand(pos, &items, service);
        }
        for stack in dropped {
            if by_hand {
                self.toss(id, stack);
            } else {
                self.throw(id, stack);
            }
        }
        if let Some((pos, smithing)) = used_station {
            self.station_used(pos, smithing);
        }
        if let Some((pos, [top, bottom])) = ground {
            self.grindstone_used(pos, top.as_ref(), bottom.as_ref());
        }
        if let Some((pos, cost)) = forged {
            self.anvil_used(id, pos, cost, service);
        }
        if let Some(pos) = woven {
            self.block_sound(pos, "ui.loom.take_result");
        }
        if let Some(pos) = charted {
            self.block_sound(pos, "ui.cartography_table.take_result");
        }
        self.refresh_windows(&watched);
    }

    /// Досылает отличия всем, у кого открыто любое из этих блоков.
    pub(super) fn refresh_windows(&mut self, blocks: &[Pos]) {
        let watching: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.window
                    .as_ref()
                    .is_some_and(|w| w.blocks().iter().any(|b| blocks.contains(b)))
            })
            .map(|(&id, _)| id)
            .collect();
        for id in watching {
            let player = &self.players[&id];
            let Some(window) = &player.window else {
                continue;
            };
            let Some(slots) = self.shown(player, &window.screen) else {
                continue;
            };
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            if let Some(window) = &mut player.window {
                send_changes(window, &player.out, &player.carried, &slots);
            }
        }
    }

    /// `stillValid`: окно закрывается, если блок пропал или игрок ушел.
    pub(super) fn check_windows(&mut self, service: &ChunkService) {
        self.finish_closing(service);
        let mut lost = Vec::new();
        for (&id, player) in &self.players {
            let Some(window) = &player.window else {
                continue;
            };
            let [x, y, z] = player.position;
            let eye = [x, y + if player.crouching() { 1.27 } else { 1.62 }, z];
            // торговля закрывается самим жителем, когда игрок отходит
            if let Screen::Merchant { entity, .. } = window.screen {
                if !self.villager_serves(entity, id) {
                    lost.push((id, window.id));
                }
                continue;
            }
            if let Screen::Mount { entity } = window.screen {
                let near = self.pack_of(entity).is_some_and(|(.., at, _)| {
                    let square: f64 = (0..3).map(|a| (at[a] - eye[a]).powi(2)).sum();
                    square.sqrt() < REACH
                });
                if !near {
                    lost.push((id, window.id));
                }
                continue;
            }
            if let Screen::Cargo { entity } = window.screen {
                let near = self.cargo_bounds(entity).is_some_and(|(min, max)| {
                    let square: f64 = (0..3)
                        .map(|a| (min[a] - eye[a]).max(eye[a] - max[a]).max(0.0).powi(2))
                        .sum();
                    square.sqrt() < REACH
                });
                if !near {
                    lost.push((id, window.id));
                }
                continue;
            }
            let intact = window.blocks().iter().all(|&pos| {
                let kind = self.kind_at(pos);
                let same = match &window.screen {
                    Screen::Storage { storage, .. } => Storage::of(kind) == Some(*storage),
                    Screen::Furnace { cooker, .. } => Cooker::of(kind) == Some(*cooker),
                    Screen::Brewing { .. } => kind == "brewing_stand",
                    Screen::Stonecutter { .. } => kind == "stonecutter",
                    Screen::Smithing { .. } => kind == "smithing_table",
                    Screen::Loom { .. } => kind == "loom",
                    Screen::Grindstone { .. } => kind == "grindstone",
                    Screen::Cartography { .. } => kind == "cartography_table",
                    Screen::Enchanting { .. } => kind == "enchantment_table",
                    Screen::Beacon { .. } => kind == "beacon",
                    Screen::Anvil { .. } => ANVILS.contains(&kind),
                    Screen::Lectern { .. } => self.lectern_book(pos).is_some(),
                    _ => kind == "crafting_table",
                };
                same && distance_to_block(eye, pos) < REACH
            });
            if !intact {
                lost.push((id, window.id));
            }
        }
        for (id, window) in lost {
            if let Some(player) = self.players.get(&id) {
                player.out.packet(play::container_close(window));
            }
            self.close_window(id, service);
        }
    }
}
