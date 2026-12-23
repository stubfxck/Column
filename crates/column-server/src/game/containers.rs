//! Открытые игроками хранилища: сундуки, бочки, шалкеры, раздатчики, воронки. Содержимое лежит в
//! данных блока-сущности чанка, клики меняют его сразу, а каждому смотрящему уходят отличия от
//! того, что он уже знает.

use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::{Game, Player};
use crate::items::{Items, Stack};
use crate::menu::{Drag, Input, Menu, PLAYER_SLOTS};
use crate::placement::{self, Pos};
use column_protocol::clientbound::play;
use column_protocol::serverbound::{Claim, ContainerClick};
use column_protocol::text::Text;
use column_worldgen::features::level::{BlockView, flag};
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkService, EditView};
use std::sync::Arc;

/// Первая ячейка основной части инвентаря в номерах `InventoryMenu`: она и полоска под ней идут в
/// окне сразу за хранилищем.
const MAIN: usize = 9;
/// `SoundSource.BLOCKS`.
const BLOCKS_SOURCE: i32 = 4;
/// Звуки хранилищ слышны за 16 блоков, событие крышки видно за 64.
const HEARD: f64 = 16.0;
const SEEN: f64 = 64.0;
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

/// Открытое окно игрока.
pub(super) struct Window {
    id: i32,
    storage: Storage,
    /// Клетки хранилища: у большого сундука две, сначала правая половина.
    blocks: Vec<Pos>,
    drag: Drag,
    /// Номер состояния окна, растет с каждым отправленным изменением.
    state: i32,
    /// Что клиент, насколько известно, видит в слотах. `None`: неизвестно, прислать заново.
    known: Vec<Option<Option<Stack>>>,
    known_carried: Option<Option<Stack>>,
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
fn send_changes(window: &mut Window, player: &Player, items: &[Option<Stack>]) {
    let slots = items
        .iter()
        .chain(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
    for (i, stack) in slots.enumerate() {
        if window.known[i].as_ref() == Some(stack) {
            continue;
        }
        let state = next_state(window);
        let wire = stack.as_ref().map(Stack::wire);
        player.out.packet(play::container_set_slot(
            window.id,
            state,
            i as i16,
            wire.as_ref(),
        ));
        window.known[i] = Some(stack.clone());
    }
    if window.known_carried.as_ref() != Some(&player.carried) {
        let wire = player.carried.as_ref().map(Stack::wire);
        player.out.packet(play::set_cursor_item(wire.as_ref()));
        window.known_carried = Some(player.carried.clone());
    }
}

/// `Inventory.add`: сначала в неполные стопки, потом в пустые ячейки. Возвращает, сколько не влезло.
pub(super) fn add_to_inventory(table: &Items, player: &mut Player, stack: &Stack) -> i32 {
    let order = std::iter::once(HOTBAR + player.held)
        .chain([OFFHAND])
        .chain(HOTBAR..HOTBAR + 9)
        .chain(MAIN..HOTBAR);
    let limit = table.max_stack(stack).min(99);
    let mut left = stack.count;
    for slot in order.clone() {
        if let Some(held) = player.inventory[slot].as_mut()
            && held.same(stack)
            && held.count < limit
        {
            let moved = left.min(limit - held.count);
            held.count += moved;
            left -= moved;
        }
    }
    for slot in order.skip(2) {
        if left > 0 && player.inventory[slot].is_none() {
            let moved = left.min(limit);
            player.inventory[slot] = Some(Stack {
                count: moved,
                ..stack.clone()
            });
            left -= moved;
        }
    }
    left
}

/// Отсылает окно целиком.
fn send_all(window: &mut Window, player: &Player, items: &[Option<Stack>]) {
    let slots: Vec<Option<Stack>> = items
        .iter()
        .chain(&player.inventory[MAIN..MAIN + PLAYER_SLOTS])
        .cloned()
        .collect();
    let wire: Vec<_> = slots.iter().map(|s| s.as_ref().map(Stack::wire)).collect();
    let carried = player.carried.as_ref().map(Stack::wire);
    let state = next_state(window);
    player.out.packet(play::container_set_content(
        window.id,
        state,
        &wire,
        carried.as_ref(),
    ));
    window.known = slots.into_iter().map(Some).collect();
    window.known_carried = Some(player.carried.clone());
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
fn write_items(table: &Items, view: &mut EditView, pos: Pos, items: &[Option<Stack>]) {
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
    fn kind_at(&self, pos: Pos) -> &str {
        placement::kind(&self.shared.world.blocks, self.block(pos))
    }

    fn property_at(&self, pos: Pos, name: &str) -> String {
        let reg = &self.shared.world.blocks.reg;
        reg.property(self.block(pos), name)
            .unwrap_or("")
            .to_string()
    }

    /// Две половины большого сундука, сначала правая, или один блок (`ChestBlock.combine`).
    fn chest_halves(&self, pos: Pos) -> Vec<Pos> {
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

    /// Записывает содержимое в данные блоков.
    fn store_contents(
        &mut self,
        storage: Storage,
        blocks: &[Pos],
        items: &[Option<Stack>],
        service: &ChunkService,
    ) {
        let table = &self.shared.item_table;
        let result = service.edit(chunk_of_block(blocks[0]), |view| {
            for (&pos, part) in blocks.iter().zip(items.chunks(storage.size())) {
                write_items(table, view, pos, part);
            }
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// `unpackLootTable`: добыча постройки раскладывается при первом открытии.
    fn unpack_loot(&mut self, pos: Pos, size: usize, service: &ChunkService) {
        let pending = self
            .slots
            .get(&chunk_of_block(pos))
            .and_then(|s| s.chunk.as_ref())
            .and_then(|c| c.full.chunk.loot.get(&pos));
        let shared = self.shared;
        if !pending.is_some_and(|(table, _)| shared.loot.has(table)) {
            return;
        }
        let fresh = self.random.next_long();
        let result = service.edit(chunk_of_block(pos), |view| {
            let Some((table, seed)) = view.take_loot(pos) else {
                return;
            };
            let seed = if seed == 0 { fresh } else { seed };
            let nbt = view.block_entity(pos);
            let mut slots = read_items(&shared.item_table, nbt.as_deref(), size);
            let biome = view.block_biome(pos.0, pos.1, pos.2).to_string();
            let items = &shared.item_table;
            shared
                .loot
                .fill(items, &table, seed, Some(&biome), &mut slots);
            write_items(items, view, pos, &slots);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Заголовок окна: свое имя хранилища или имя по виду.
    fn title(&self, storage: Storage, blocks: &[Pos]) -> Tag {
        let custom = blocks.iter().find_map(|&pos| {
            let slot = self.slots.get(&chunk_of_block(pos))?;
            let nbt = slot.chunk.as_ref()?.full.chunk.block_entity_nbt.get(&pos)?;
            nbt.get("CustomName").cloned()
        });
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
            self.unpack_loot(p, storage.size(), service);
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
        let mut window = Window {
            id: player.windows,
            storage,
            blocks: blocks.clone(),
            drag: Drag::default(),
            state: 0,
            known: Vec::new(),
            known_carried: None,
        };
        player
            .out
            .packet(play::open_screen(window.id, menu, &title));
        send_all(&mut window, player, &items);
        player.window = Some(window);
        for &p in &blocks {
            self.open_count_changed(storage, p, 1, service);
        }
        true
    }

    /// Сколько игроков держат хранилище открытым.
    fn viewers_of(&self, pos: Pos) -> usize {
        self.players
            .values()
            .filter(|p| p.window.as_ref().is_some_and(|w| w.blocks.contains(&pos)))
            .count()
    }

    fn send_near(&self, center: [f64; 3], range: f64, packet: &[u8]) {
        for player in self.players.values() {
            let [x, y, z] = player.position;
            let distance =
                (x - center[0]).powi(2) + (y - center[1]).powi(2) + (z - center[2]).powi(2);
            if distance < range * range {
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
        self.closing.push((window.storage, window.blocks));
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
    fn give(&mut self, id: u64, stack: Stack) {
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
    pub(super) fn send_inventory(&self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let wire: Vec<_> = player
            .inventory
            .iter()
            .map(|s| s.as_ref().map(Stack::wire))
            .collect();
        player
            .out
            .packet(play::container_set_content(0, 0, &wire, None));
    }

    /// Клиент закрыл окно с этим номером.
    pub(super) fn close_window_by(&mut self, id: u64, number: i32, service: &ChunkService) {
        let player = self.players.get(&id);
        if player.is_some_and(|p| p.window.as_ref().is_some_and(|w| w.id == number)) {
            self.close_window(id, service);
        }
    }

    /// Клик по слоту открытого окна.
    pub(super) fn container_click(
        &mut self,
        id: u64,
        click: ContainerClick,
        service: &ChunkService,
    ) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(window) = player.window.as_ref().filter(|w| w.id == click.container) else {
            return;
        };
        let creative = player.creative();
        let Some(input) = Input::from_id(click.input) else {
            return;
        };
        let (storage, blocks) = (window.storage, window.blocks.clone());
        let Some(mut items) = self.contents(player, storage, &blocks) else {
            return;
        };
        let container = items.len();
        let before = items.clone();
        let table = &self.shared.item_table;
        let max_stack = |s: &Stack| table.max_stack(s);
        let accepts =
            |s: &Stack| storage != Storage::ShulkerBox || table.fits_in_container_items(s.item);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(mut window) = player.window.take() else {
            return;
        };
        let mut slots = std::mem::take(&mut items);
        slots.extend_from_slice(&player.inventory[MAIN..MAIN + PLAYER_SLOTS]);
        let mut menu = Menu {
            slots: &mut slots,
            container,
            offhand: &mut player.inventory[OFFHAND],
            carried: &mut player.carried,
            drag: &mut window.drag,
            selected: player.held,
            max_stack: &max_stack,
            accepts: &accepts,
            dropped: Vec::new(),
        };
        menu.click(
            i32::from(click.slot),
            i32::from(click.button),
            input,
            creative,
        );
        let dropped = std::mem::take(&mut menu.dropped);
        player.inventory[MAIN..MAIN + PLAYER_SLOTS].clone_from_slice(&slots[container..]);
        slots.truncate(container);

        // клиент уже показывает свой вариант: то, в чем он прав, слать не надо
        for (slot, claim) in &click.changed {
            let Ok(slot) = usize::try_from(*slot) else {
                continue;
            };
            let actual = match slot.checked_sub(container) {
                None => slots.get(slot),
                Some(own) => player.inventory[MAIN..MAIN + PLAYER_SLOTS].get(own),
            };
            if let (Some(actual), Some(known)) = (actual, window.known.get_mut(slot)) {
                *known = matches(claim.as_ref(), actual.as_ref()).then(|| actual.clone());
            }
        }
        window.known_carried = matches(click.carried.as_ref(), player.carried.as_ref())
            .then(|| player.carried.clone());
        let stale = click.state != window.state;
        if stale {
            send_all(&mut window, player, &slots);
        }
        player.window = Some(window);

        if storage == Storage::EnderChest {
            player.ender = slots.clone();
        } else if slots != before {
            self.store_contents(storage, &blocks, &slots, service);
        }
        for stack in dropped {
            self.throw(id, stack);
        }
        self.refresh_windows(&blocks);
    }

    /// Досылает отличия всем, у кого открыто любое из этих блоков.
    fn refresh_windows(&mut self, blocks: &[Pos]) {
        let watching: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.window
                    .as_ref()
                    .is_some_and(|w| w.blocks.iter().any(|b| blocks.contains(b)))
            })
            .map(|(&id, _)| id)
            .collect();
        for id in watching {
            let player = &self.players[&id];
            let Some(window) = &player.window else {
                continue;
            };
            let Some(items) = self.contents(player, window.storage, &window.blocks) else {
                continue;
            };
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            let Some(mut window) = player.window.take() else {
                continue;
            };
            send_changes(&mut window, player, &items);
            player.window = Some(window);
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
            let intact = window.blocks.iter().all(|&pos| {
                Storage::of(self.kind_at(pos)) == Some(window.storage)
                    && distance_to_block(eye, pos) < REACH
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
