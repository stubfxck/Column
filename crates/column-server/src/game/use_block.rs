//! Щелчок по блоку, которому нужен игрок, его вещь или добыча: торт и свечи, горшок, котел,
//! компостер, проигрыватель, ваза, полка, кусты ягод, тыква, улей, яйцо дракона, светящаяся
//! руда, статуя голема и блок света (`useItemOn`, `useWithoutItem` и `attack` блоков ванили).

use super::Game;
use super::actions::{HOTBAR, OFFHAND, chunk_of_block, in_height};
use super::containers::add_to_inventory;
use super::health::MAX_FOOD;
use super::holders::Holder;
use super::stats::Kind;
use super::survival::{ADVENTURE, SPECTATOR};
use crate::hopper::{Bin, Kind as BinKind};
use crate::items::Stack;
use crate::loot::{Broken, Held};
use crate::placement::{self, Pos};
use column_protocol::clientbound::play;
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::flag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

/// Куда пришелся щелчок.
#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub pos: Pos,
    pub face: Pos,
    /// Точка щелчка относительно `pos`.
    pub cursor: [f32; 3],
    /// Главная рука: пустой рукой и тем, чему блок не нужен, отвечает только она.
    pub main: bool,
}

/// Что в щелкнувшей руке.
struct Grip<'a> {
    slot: usize,
    stack: Option<Stack>,
    /// Имя предмета без `minecraft:`; пусто у пустой руки.
    name: &'a str,
}

/// Событие блока вазы: качнуться, удачно и неудачно.
const POT_WOBBLE: u8 = 1;
const WOBBLE_TAKEN: u8 = 0;
const WOBBLE_REFUSED: u8 = 1;
/// Сколько полок сцепляется в один ряд.
const SHELF_SLOTS: usize = 3;

impl Game<'_> {
    /// `true`, если щелчок забрал блок и предмет из руки ничего больше не делает.
    pub(super) fn use_block(&mut self, id: u64, hit: Hit, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if player.game_mode == SPECTATOR {
            return false;
        }
        let hands = [HOTBAR + player.held, OFFHAND];
        if player.sneaking && hands.iter().any(|&i| player.inventory[i].is_some()) {
            return false;
        }
        let slot = if hit.main { hands[0] } else { OFFHAND };
        let stack = player.inventory[slot].clone();
        let shared = self.shared;
        let name = stack
            .as_ref()
            .map_or("", |s| short(shared.item_table.name(s.item)));
        let grip = Grip { slot, stack, name };
        let state = self.block(hit.pos);
        match short(shared.world.blocks.reg.name(state)) {
            "cake" => self.use_cake(id, hit, state, &grip, service),
            block if block.ends_with("candle_cake") => {
                self.use_candle_cake(id, hit, state, &grip, service)
            }
            block if block.ends_with("candle") => self.snuff(id, hit, state, &grip, service),
            "flower_pot" => self.use_flower_pot(id, hit, "", &grip, service),
            block if block.starts_with("potted_") => {
                self.use_flower_pot(id, hit, &block["potted_".len()..], &grip, service)
            }
            "composter" => self.use_composter(id, hit, state, &grip, service),
            "jukebox" => self.use_jukebox(id, hit, state, &grip, service),
            "decorated_pot" => self.use_pot(id, hit, &grip, service),
            block if block.ends_with("_shelf") => self.use_shelf(id, hit, state, &grip, service),
            block if block.ends_with("cauldron") => {
                self.use_cauldron(id, hit, state, block, &grip, service)
            }
            "sweet_berry_bush" => self.pick_berries(id, hit, state, &grip, service),
            "cave_vines" | "cave_vines_plant" => self.pick_vines(hit, state, service),
            "pumpkin" => self.carve(id, hit, state, &grip, service),
            "beehive" | "bee_nest" => self.use_hive(id, hit, state, &grip, service),
            "vault" => self.use_vault(id, hit.pos, grip.slot, service),
            "dragon_egg" => hit.main && self.teleport_egg(hit.pos, service),
            "redstone_ore" | "deepslate_redstone_ore" => {
                self.light_ore(hit.pos, state, service);
                // с блоком в руке щелчок достается ему
                !grip
                    .stack
                    .as_ref()
                    .is_some_and(|s| shared.items.contains_key(&s.item))
            }
            "light" => hit.main && self.dim_light(id, hit, state, service),
            "command_block" | "chain_command_block" | "repeating_command_block" => {
                // без прав щелчок проходит дальше, как по обычному блоку
                if !self.may_use_master_blocks(id) {
                    return false;
                }
                self.open_command_block(id, hit.pos);
                true
            }
            block if block.ends_with("golem_statue") => {
                self.pose_statue(hit, state, &grip, service)
            }
            _ => false,
        }
    }

    /// Удар по блоку (`BlockState.attack`): нота играет, руда загорается, яйцо убегает.
    pub(super) fn attack_block(&mut self, id: u64, pos: Pos, service: &ChunkService) {
        let shared = self.shared;
        let state = self.block(pos);
        match short(shared.world.blocks.reg.name(state)) {
            "note_block" => {
                let result = service.edit(chunk_of_block(pos), |view| {
                    placement::play_note(&shared.world.blocks, view, pos);
                });
                if let Some(((), edited)) = result {
                    self.publish(edited);
                }
                self.award_custom(id, "play_noteblock", 1);
            }
            "redstone_ore" | "deepslate_redstone_ore" => self.light_ore(pos, state, service),
            "dragon_egg" => {
                self.teleport_egg(pos, service);
            }
            _ => {}
        }
    }

    fn property(&self, state: StateId, name: &str) -> &str {
        let reg = &self.shared.world.blocks.reg;
        reg.property(state, name).unwrap_or("")
    }

    fn with(&self, state: StateId, name: &str, value: &str) -> StateId {
        let reg = &self.shared.world.blocks.reg;
        reg.with_property(state, name, value).unwrap_or(state)
    }

    fn default_of(&self, block: &str) -> Option<StateId> {
        let reg = &self.shared.world.blocks.reg;
        reg.default_state(&format!("minecraft:{block}"))
    }

    /// Меняет блок и приводит соседей в соответствие.
    pub(super) fn set_block(&mut self, pos: Pos, new: StateId, service: &ChunkService) {
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::replace(&shared.world.blocks, view, pos, new, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    fn item_stack(&self, name: &str) -> Option<Stack> {
        let item = self.shared.item_table.id(&format!("minecraft:{name}"))?;
        Some(Stack::new(item, 1))
    }

    /// Вещь пригодилась: в статистику.
    fn used_grip(&mut self, id: u64, grip: &Grip<'_>) {
        if let Some(stack) = &grip.stack {
            self.count_stat(id, Kind::Used, stack.item, 1);
        }
    }

    /// `Player.addItem`, а что не влезло, выпадает.
    fn give_item(&mut self, id: u64, stack: Stack) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if add_to_inventory(&self.shared.item_table, player, &stack) > 0 {
            self.throw(id, stack);
        }
        self.send_inventory(id);
    }

    /// Вещь, что выскакивает над блоком (проигрыватель, компостер).
    fn pop_above(&mut self, pos: Pos, stack: Stack) {
        let mut spread = || (f64::from(self.random.next_float()) - 0.5) * 0.7;
        let position = [
            f64::from(pos.0) + 0.5 + spread(),
            f64::from(pos.1) + 1.01,
            f64::from(pos.2) + 0.5 + spread(),
        ];
        let mut side = || self.random.next_double() * 0.2 - 0.1;
        let velocity = [side(), 0.2, side()];
        self.drop_item(position, velocity, stack, 10);
    }

    /// Добыча сбора с целого блока (`dropFromBlockInteractLootTable`).
    fn harvest(&mut self, id: u64, table: &str, state: StateId) -> Vec<Stack> {
        let shared = self.shared;
        let held = self.players.get(&id).map(|player| {
            let stack = player.inventory[HOTBAR + player.held].as_ref();
            Held {
                item: stack.map(|s| s.item),
                enchantments: stack.map_or_else(Vec::new, |s| shared.loot.enchantments(s)),
            }
        });
        let data = &shared.world.blocks;
        let broken = Broken {
            data,
            state,
            above: data.air,
            below: data.air,
            by: held.as_ref(),
            explosion: None,
            nbt: None,
        };
        let seed = shared.world.seed;
        shared
            .loot
            .harvest(&shared.item_table, table, &broken, seed)
    }

    fn use_cake(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        // свеча встает только на целый торт
        if self.property(state, "bites") == "0"
            && (grip.name == "candle" || grip.name.ends_with("_candle"))
            && let Some(new) = self.default_of(&format!("{}_cake", grip.name))
        {
            self.used_grip(id, grip);
            self.consume(id, grip.slot);
            self.block_sound(hit.pos, "minecraft:block.cake.add_candle");
            self.set_block(hit.pos, new, service);
            return true;
        }
        hit.main && self.eat_cake(id, hit.pos, state, service)
    }

    /// `CakeBlock.eat`: кусок за щелчок, на седьмом торта не остается.
    fn eat_cake(&mut self, id: u64, pos: Pos, cake: StateId, service: &ChunkService) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !player.creative() && player.vitals.food >= MAX_FOOD {
            return false;
        }
        player.vitals.eat(2, 0.4);
        self.award_custom(id, "eat_cake_slice", 1);
        let bites: u8 = self.property(cake, "bites").parse().unwrap_or(0);
        let new = if bites < 6 {
            self.with(cake, "bites", &(bites + 1).to_string())
        } else {
            self.shared.world.blocks.air
        };
        self.set_block(pos, new, service);
        true
    }

    fn use_candle_cake(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        if matches!(grip.name, "flint_and_steel" | "fire_charge") {
            return false;
        }
        if hit.cursor[1] > 0.5 && grip.stack.is_none() && self.property(state, "lit") == "true" {
            self.put_out(hit.pos, state, service);
            return true;
        }
        let shared = self.shared;
        let block = short(shared.world.blocks.reg.name(state));
        let candle = block.strip_suffix("_cake").unwrap_or(block);
        let Some(cake) = self.default_of("cake") else {
            return false;
        };
        if !hit.main || !self.eat_cake(id, hit.pos, cake, service) {
            return false;
        }
        if let Some(stack) = self.item_stack(candle) {
            self.pop_resource(hit.pos, stack);
        }
        true
    }

    pub(super) fn put_out(&mut self, pos: Pos, state: StateId, service: &ChunkService) {
        let new = self.with(state, "lit", "false");
        self.block_sound(pos, "minecraft:block.candle.extinguish");
        self.set_block(pos, new, service);
    }

    /// Пустая рука гасит свечи.
    fn snuff(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let may_build = self
            .players
            .get(&id)
            .is_some_and(|p| p.game_mode != ADVENTURE);
        if grip.stack.is_some() || !may_build || self.property(state, "lit") != "true" {
            return false;
        }
        self.put_out(hit.pos, state, service);
        true
    }

    /// `FlowerPotBlock`: `plant` это что уже растет, пусто у пустого горшка.
    fn use_flower_pot(
        &mut self,
        id: u64,
        hit: Hit,
        plant: &str,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let shared = self.shared;
        let data = &shared.world.blocks;
        let offered = grip.stack.as_ref().and_then(|s| {
            let block = short(data.reg.name(shared.items.get(&s.item)?.block));
            let potted = match block {
                "azalea" => "potted_azalea_bush".to_string(),
                "flowering_azalea" => "potted_flowering_azalea_bush".to_string(),
                other => format!("potted_{other}"),
            };
            self.default_of(&potted)
        });
        if let Some(potted) = offered {
            if plant.is_empty() {
                self.award_custom(id, "pot_flower", 1);
                self.consume(id, grip.slot);
                self.set_block(hit.pos, potted, service);
            }
            return true;
        }
        if !hit.main {
            return false;
        }
        if plant.is_empty() {
            return true;
        }
        // горшок с азалией называется по кусту, а предмет без `_bush`
        let plant = plant
            .strip_suffix("_bush")
            .filter(|p| p.ends_with("azalea"))
            .unwrap_or(plant);
        let (Some(stack), Some(empty)) = (self.item_stack(plant), self.default_of("flower_pot"))
        else {
            return true;
        };
        self.give_item(id, stack);
        self.set_block(hit.pos, empty, service);
        true
    }

    fn use_composter(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let level: u8 = self.property(state, "level").parse().unwrap_or(0);
        let shared = self.shared;
        let goods = &shared.goods;
        let fed = grip
            .stack
            .as_ref()
            .filter(|s| goods.compost.contains_key(&s.item))
            .map(|s| s.item);
        if let Some(item) = fed
            && level < 8
        {
            if level < 7 {
                let bin = Bin::new(BinKind::Compost, vec![Some(Stack::new(item, 1))]);
                self.used_grip(id, grip);
                self.consume(id, grip.slot);
                self.store_holder(Holder::Composter, hit.pos, bin, service);
            }
            return true;
        }
        if !hit.main || level != 8 {
            return false;
        }
        if let Some(meal) = self.item_stack("bone_meal") {
            self.pop_above(hit.pos, meal);
        }
        let empty = self.with(state, "level", "0");
        self.block_sound(hit.pos, "minecraft:block.composter.empty");
        self.set_block(hit.pos, empty, service);
        true
    }

    fn use_jukebox(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let playing = self.property(state, "has_record") == "true";
        let record = grip
            .stack
            .as_ref()
            .filter(|s| self.shared.goods.records.contains_key(&s.item));
        if !playing && let Some(record) = record {
            let mut one = record.clone();
            one.count = 1;
            let Some(mut bin) = self.holder_bin(Holder::Jukebox, hit.pos, service) else {
                return true;
            };
            bin.slots[0] = Some(one);
            self.award_custom(id, "play_record", 1);
            self.consume(id, grip.slot);
            self.store_holder(Holder::Jukebox, hit.pos, bin, service);
            return true;
        }
        if !playing || !hit.main {
            return false;
        }
        if let Some(mut bin) = self.holder_bin(Holder::Jukebox, hit.pos, service)
            && let Some(record) = bin.slots[0].take()
        {
            self.store_holder(Holder::Jukebox, hit.pos, bin, service);
            self.pop_above(hit.pos, record);
        }
        true
    }

    fn wobble(&self, pos: Pos, how: u8) {
        let name = self.shared.world.blocks.reg.name(self.block(pos));
        let block = self.shared.registries.id("block", name).unwrap_or(0);
        let packet = play::block_event(pos, POT_WOBBLE, how, block);
        self.send_to_viewers(chunk_of_block(pos), &packet, None);
    }

    /// Декоративная ваза берет по одной вещи за щелчок.
    fn use_pot(&mut self, id: u64, hit: Hit, grip: &Grip<'_>, service: &ChunkService) -> bool {
        let Some(mut bin) = self.holder_bin(Holder::Pot, hit.pos, service) else {
            return false;
        };
        let shared = self.shared;
        let table = &shared.item_table;
        let inside = bin.slots[0].as_ref();
        let fits = grip.stack.as_ref().filter(|held| {
            inside.is_none_or(|s| s.same(held) && s.count < table.max_stack(s))
        });
        if let Some(held) = fits {
            let mut stack = inside.cloned().unwrap_or_else(|| {
                let mut one = held.clone();
                one.count = 0;
                one
            });
            stack.count += 1;
            let fill = stack.count as f32 / table.max_stack(&stack) as f32;
            bin.slots[0] = Some(stack);
            self.used_grip(id, grip);
            self.consume(id, grip.slot);
            self.store_holder(Holder::Pot, hit.pos, bin, service);
            let pitch = 0.7 + 0.5 * fill;
            self.block_sound_pitched(hit.pos, "minecraft:block.decorated_pot.insert", pitch);
            self.wobble(hit.pos, WOBBLE_TAKEN);
            return true;
        }
        if !hit.main {
            return false;
        }
        self.block_sound(hit.pos, "minecraft:block.decorated_pot.insert_fail");
        self.wobble(hit.pos, WOBBLE_REFUSED);
        true
    }

    /// Полка: вещь из руки меняется с той, что на полке; запитанный ряд меняется с хотбаром.
    fn use_shelf(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        if !hit.main {
            return false;
        }
        let facing = self.property(state, "facing");
        let [x, _, z] = hit.cursor;
        // доля ширины слева направо, если смотреть на лицо полки
        let across = match (facing, hit.face) {
            ("north", (0, 0, -1)) => 1.0 - x,
            ("south", (0, 0, 1)) => x,
            ("west", (-1, 0, 0)) => z,
            ("east", (1, 0, 0)) => 1.0 - z,
            _ => return false,
        };
        if self.property(state, "powered") == "true" {
            return self.swap_row(id, hit, service);
        }
        let column = ((across * SHELF_SLOTS as f32).floor().max(0.0) as usize).min(SHELF_SLOTS - 1);
        let Some(mut bin) = self.holder_bin(Holder::Shelf, hit.pos, service) else {
            return false;
        };
        let removed = bin.slots[column].take();
        if removed.is_none() && grip.stack.is_none() {
            return false;
        }
        bin.slots[column] = grip.stack.clone();
        let taken = removed.is_some();
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        player.inventory[grip.slot] = if player.creative() && removed.is_none() {
            grip.stack.clone()
        } else {
            removed
        };
        self.send_inventory(id);
        self.store_holder(Holder::Shelf, hit.pos, bin, service);
        let sound = match (taken, grip.stack.is_some()) {
            (true, false) => "minecraft:block.shelf.take_item",
            (true, true) => "minecraft:block.shelf.single_swap",
            _ => "minecraft:block.shelf.place_item",
        };
        self.block_sound(hit.pos, sound);
        true
    }

    /// `swapHotbar`: ряд сцепленных полок меняется вещами с правым краем хотбара.
    fn swap_row(&mut self, id: u64, hit: Hit, service: &ChunkService) -> bool {
        let shared = self.shared;
        let row = service.edit(chunk_of_block(hit.pos), |view| {
            placement::shelf_row(&shared.world.blocks, view, hit.pos)
        });
        let Some((row, _)) = row else {
            return false;
        };
        let mut swapped = false;
        for (part, &pos) in row.iter().enumerate() {
            let Some(mut bin) = self.holder_bin(Holder::Shelf, pos, service) else {
                continue;
            };
            let first = 9 - (row.len() - part) * SHELF_SLOTS;
            let Some(player) = self.players.get_mut(&id) else {
                return false;
            };
            let mut changed = false;
            for (slot, shelf) in bin.slots.iter_mut().enumerate() {
                let mine = &mut player.inventory[HOTBAR + first + slot];
                if mine.is_some() || shelf.is_some() {
                    std::mem::swap(mine, shelf);
                    changed = true;
                }
            }
            if changed {
                swapped = true;
                self.store_holder(Holder::Shelf, pos, bin, service);
            }
        }
        if swapped {
            self.send_inventory(id);
            self.block_sound(hit.pos, "minecraft:block.shelf.multi_swap");
        }
        true
    }

    /// Котел: ведра, бутылки и стирка (`CauldronInteractions`).
    fn use_cauldron(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        block: &str,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let Some(held) = grip.stack.clone() else {
            return false;
        };
        let level: u8 = self.property(state, "level").parse().unwrap_or(0);
        let water = block == "water_cauldron";
        let full = level == 3;
        let soaked = || {
            let above = (hit.pos.0, hit.pos.1 + 1, hit.pos.2);
            self.shared.world.blocks.has(self.block(above), flag::WATER)
        };
        // наполнить из ведра можно любой котел
        let filled = match grip.name {
            "water_bucket" => Some(("water_cauldron", "3", "item.bucket.empty")),
            "lava_bucket" if soaked() => return true,
            "lava_bucket" => Some(("lava_cauldron", "", "item.bucket.empty_lava")),
            "powder_snow_bucket" if soaked() => return true,
            "powder_snow_bucket" => {
                Some(("powder_snow_cauldron", "3", "item.bucket.empty_powder_snow"))
            }
            _ => None,
        };
        if let Some((target, level, sound)) = filled {
            let (Some(new), Some(bucket)) = (self.default_of(target), self.item_stack("bucket"))
            else {
                return false;
            };
            let new = self.with(new, "level", level);
            self.award_custom(id, "fill_cauldron", 1);
            self.used_grip(id, grip);
            self.turn_into(id, grip.slot, bucket);
            self.block_sound(hit.pos, &format!("minecraft:{sound}"));
            self.set_block(hit.pos, new, service);
            return true;
        }
        match grip.name {
            "bucket" => {
                let (out, sound) = match block {
                    "water_cauldron" if full => ("water_bucket", "item.bucket.fill"),
                    "lava_cauldron" => ("lava_bucket", "item.bucket.fill_lava"),
                    "powder_snow_cauldron" if full => {
                        ("powder_snow_bucket", "item.bucket.fill_powder_snow")
                    }
                    _ => return false,
                };
                let (Some(stack), Some(empty)) = (self.item_stack(out), self.default_of("cauldron"))
                else {
                    return false;
                };
                self.award_custom(id, "use_cauldron", 1);
                self.used_grip(id, grip);
                self.turn_into(id, grip.slot, stack);
                self.block_sound(hit.pos, &format!("minecraft:{sound}"));
                self.set_block(hit.pos, empty, service);
                true
            }
            "glass_bottle" if water => {
                let shared = self.shared;
                let bottle = shared.recipes.brewing.water_bottle(&shared.item_table);
                self.award_custom(id, "use_cauldron", 1);
                self.used_grip(id, grip);
                self.turn_into(id, grip.slot, bottle);
                self.block_sound(hit.pos, "minecraft:item.bottle.fill");
                self.lower_water(hit.pos, state, service);
                true
            }
            "potion" if block == "cauldron" || water && !full => {
                let shared = self.shared;
                if !shared.recipes.brewing.is_water(&shared.item_table, &held) {
                    return false;
                }
                let new = match self.default_of("water_cauldron") {
                    Some(first) if block == "cauldron" => first,
                    _ => self.with(state, "level", &(level + 1).to_string()),
                };
                let Some(bottle) = self.item_stack("glass_bottle") else {
                    return false;
                };
                self.award_custom(id, "use_cauldron", 1);
                self.used_grip(id, grip);
                self.turn_into(id, grip.slot, bottle);
                self.block_sound(hit.pos, "minecraft:item.bottle.empty");
                self.set_block(hit.pos, new, service);
                true
            }
            _ if water => self.wash(id, hit, state, grip, held, service),
            _ => false,
        }
    }

    /// Котел потратил уровень на горящего (`handleEntityOnFireInside`); снег при этом тает.
    pub(super) fn quench(&mut self, pos: Pos, service: &ChunkService) {
        let mut state = self.block(pos);
        if self.shared.world.blocks.reg.name(state) == "minecraft:powder_snow_cauldron" {
            let Some(water) = self.default_of("water_cauldron") else {
                return;
            };
            let level = self.property(state, "level").to_string();
            state = self.with(water, "level", &level);
        }
        self.lower_water(pos, state, service);
    }

    fn lower_water(&mut self, pos: Pos, state: StateId, service: &ChunkService) {
        let level: u8 = self.property(state, "level").parse().unwrap_or(0);
        let new = match self.default_of("cauldron") {
            Some(empty) if level <= 1 => empty,
            _ => self.with(state, "level", &(level - 1).to_string()),
        };
        self.set_block(pos, new, service);
    }

    /// Стирка: краска с кожаных вещей, верхний узор флага, цвет шалкера.
    fn wash(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        held: Stack,
        service: &ChunkService,
    ) -> bool {
        let shared = self.shared;
        let table = &shared.item_table;
        let dyeable = grip.name.starts_with("leather_") || grip.name == "wolf_armor";
        if dyeable
            && let Some(dyed) = table.component_kind("minecraft:dyed_color")
            && !matches!(table.component(&held, dyed), (None, None))
        {
            let mut clean = held;
            table.set_component(&mut clean, dyed, None);
            if let Some(player) = self.players.get_mut(&id) {
                player.inventory[grip.slot] = Some(clean);
            }
            self.send_inventory(id);
            self.award_custom(id, "clean_armor", 1);
            self.lower_water(hit.pos, state, service);
            return true;
        }
        let (clean, stat) = if grip.name.ends_with("_banner") {
            let Some(clean) = table.without_top_pattern(&held) else {
                return false;
            };
            (clean, "clean_banner")
        } else if grip.name.ends_with("_shulker_box") {
            let Some(plain) = table.id("minecraft:shulker_box") else {
                return false;
            };
            let mut clean = held;
            clean.item = plain;
            clean.count = 1;
            (clean, "clean_shulker_box")
        } else {
            return false;
        };
        self.award_custom(id, stat, 1);
        self.turn_into(id, grip.slot, clean);
        self.lower_water(hit.pos, state, service);
        true
    }

    /// Спелые ягоды с куста; с незрелого костную муку забирает рост.
    fn pick_berries(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let age: u8 = self.property(state, "age").parse().unwrap_or(0);
        if !hit.main || age < 2 || age < 3 && grip.name == "bone_meal" {
            return false;
        }
        for stack in self.harvest(id, "minecraft:harvest/sweet_berry_bush", state) {
            self.pop_resource(hit.pos, stack);
        }
        let pitch = 0.8 + self.random.next_float() * 0.4;
        let sound = "minecraft:block.sweet_berry_bush.pick_berries";
        self.block_sound_pitched(hit.pos, sound, pitch);
        let picked = self.with(state, "age", "1");
        self.set_block(hit.pos, picked, service);
        true
    }

    fn pick_vines(&mut self, hit: Hit, state: StateId, service: &ChunkService) -> bool {
        if !hit.main || self.property(state, "berries") != "true" {
            return false;
        }
        let shared = self.shared;
        let data = &shared.world.blocks;
        let broken = Broken {
            data,
            state,
            above: data.air,
            below: data.air,
            by: None,
            explosion: None,
            nbt: None,
        };
        let seed = shared.world.seed;
        let table = "minecraft:harvest/cave_vine";
        for stack in shared
            .loot
            .harvest(&shared.item_table, table, &broken, seed)
        {
            self.pop_resource(hit.pos, stack);
        }
        let pitch = 0.8 + self.random.next_float() * 0.4;
        let sound = "minecraft:block.cave_vines.pick_berries";
        self.block_sound_pitched(hit.pos, sound, pitch);
        let picked = self.with(state, "berries", "false");
        self.set_block(hit.pos, picked, service);
        true
    }

    /// Ножницы вырезают лицо на тыкве, семечки летят в ту же сторону.
    fn carve(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        if grip.name != "shears" {
            return false;
        }
        let yaw = self.players.get(&id).map_or(0.0, |p| p.rotation.0);
        let side = match hit.face {
            (0, _, 0) => placement::opposite(placement::horizontal(yaw)),
            face => face,
        };
        let facing = match side {
            (0, 0, -1) => "north",
            (0, 0, 1) => "south",
            (-1, 0, 0) => "west",
            _ => "east",
        };
        let Some(carved) = self.default_of("carved_pumpkin") else {
            return false;
        };
        let carved = self.with(carved, "facing", facing);
        for stack in self.harvest(id, "minecraft:carve/pumpkin", state) {
            let position = [
                f64::from(hit.pos.0) + 0.5 + f64::from(side.0) * 0.65,
                f64::from(hit.pos.1) + 0.1,
                f64::from(hit.pos.2) + 0.5 + f64::from(side.2) * 0.65,
            ];
            let mut jitter = || self.random.next_double() * 0.02;
            let velocity = [
                0.05 * f64::from(side.0) + jitter(),
                0.05,
                0.05 * f64::from(side.2) + jitter(),
            ];
            self.drop_item(position, velocity, stack, 10);
        }
        self.block_sound(hit.pos, "minecraft:block.pumpkin.carve");
        self.used_grip(id, grip);
        self.wear(id, grip.slot, 1);
        self.set_block(hit.pos, carved, service);
        true
    }

    /// Полный улей отдает соты ножницам и мед в пузырек. Пчел в ядре еще нет.
    fn use_hive(
        &mut self,
        id: u64,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        let honey: u8 = self.property(state, "honey_level").parse().unwrap_or(0);
        if honey < 5 {
            return false;
        }
        match grip.name {
            "shears" => {
                for stack in self.harvest(id, "minecraft:harvest/beehive", state) {
                    self.pop_resource(hit.pos, stack);
                }
                self.block_sound(hit.pos, "minecraft:block.beehive.shear");
                self.used_grip(id, grip);
                self.wear(id, grip.slot, 1);
            }
            "glass_bottle" => {
                let Some(bottle) = self.item_stack("honey_bottle") else {
                    return false;
                };
                self.block_sound(hit.pos, "minecraft:item.bottle.fill");
                self.used_grip(id, grip);
                self.turn_into(id, grip.slot, bottle);
            }
            _ => return false,
        }
        let emptied = self.with(state, "honey_level", "0");
        self.set_block(hit.pos, emptied, service);
        if !self.smoked(hit.pos) {
            self.rob_hive(hit.pos, id, service);
        }
        true
    }

    /// `DragonEggBlock.teleport`: яйцо перескакивает на свободное место неподалеку.
    fn teleport_egg(&mut self, pos: Pos, service: &ChunkService) -> bool {
        let shared = self.shared;
        let data = &shared.world.blocks;
        let state = self.block(pos);
        for _ in 0..1000 {
            let mut spread = |bound: i32| {
                self.random.next_int_bounded(bound) - self.random.next_int_bounded(bound)
            };
            let target = (
                pos.0 + spread(16),
                pos.1 + spread(8),
                pos.2 + spread(16),
            );
            let below = (target.0, target.1 - 1, target.2);
            if !in_height(self.dimension, target)
                || !self.border.contains_block(target.0, target.2)
                || !data.is_air_state(self.block(target))
                || data.is_air_state(self.block(below))
            {
                continue;
            }
            self.set_block(target, state, service);
            self.set_block(pos, data.air, service);
            break;
        }
        true
    }

    fn light_ore(&mut self, pos: Pos, state: StateId, service: &ChunkService) {
        if self.property(state, "lit") == "false" {
            let lit = self.with(state, "lit", "true");
            self.set_block(pos, lit, service);
        }
    }

    /// `canUseGameMasterBlocks`: творческий с правами оператора.
    pub(super) fn may_use_master_blocks(&self, id: u64) -> bool {
        let player = self.players.get(&id);
        player.is_some_and(|p| p.creative() && self.permission(p.uuid) >= 2)
    }

    /// Оператор в творческом щелчком перебирает яркость блока света.
    fn dim_light(&mut self, id: u64, hit: Hit, state: StateId, service: &ChunkService) -> bool {
        if self.may_use_master_blocks(id) {
            let level: u8 = self.property(state, "level").parse().unwrap_or(0);
            let next = self.with(state, "level", &((level + 1) % 16).to_string());
            self.set_block(hit.pos, next, service);
        }
        true
    }

    fn pose_statue(
        &mut self,
        hit: Hit,
        state: StateId,
        grip: &Grip<'_>,
        service: &ChunkService,
    ) -> bool {
        if grip.name.ends_with("_axe") || grip.name == "honeycomb" {
            return false;
        }
        let next = match self.property(state, "copper_golem_pose") {
            "standing" => "sitting",
            "sitting" => "running",
            "running" => "star",
            _ => "standing",
        };
        let posed = self.with(state, "copper_golem_pose", next);
        self.block_sound(hit.pos, "minecraft:entity.copper_golem_become_statue");
        self.set_block(hit.pos, posed, service);
        true
    }
}

fn short(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}
