//! Действия игрока с блоками: копание и установка в творческом режиме, рассылка изменений блоков и
//! света тем, кто видит чанк.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use column_protocol::chunk::Light;
use column_protocol::clientbound::play;
use column_protocol::serverbound::{PlayerAction, UseItem, UseItemOn};
use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::FRandom;
use column_worldgen::features::level::{BlockView, Sound};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::random::{Random, XoroshiroRandom};
use column_worldgen::service::{ChunkPos, ChunkService, EditView, Edited, RandomCells};

use crate::advancements::Event;
use super::containers::{BLOCKS_SOURCE, add_to_inventory};
use super::signs;
use super::stats::Kind;
use super::survival::{ADVENTURE, CREATIVE, SPECTATOR};
use super::use_block::Hit;
use super::{Game, Player, near, ticking};
use crate::chunk::CachedChunk;
use crate::items::{Items, Stack};
use crate::placement::{self, Bucket, Effect, Eyes, Pos, Poured, Ticked, Tool, Tooled, ray};
use crate::profile;
use crate::rules::Rule;

/// Дальность действия в творческом режиме с запасом, как проверяет ваниль.
const REACH: f64 = 4.5 + 1.0;
/// В творческом дотягиваются дальше.
const CREATIVE_REACH: f64 = 0.5;
const EYE_HEIGHT: f64 = 1.62;
const SNEAK_EYE_HEIGHT: f64 = 1.27;
/// Ячейки инвентаря: броня, основная часть, пояс и вторая рука.
const ARMOR: usize = 5;
pub(super) const MAIN: usize = 9;
pub(super) const HOTBAR: usize = 36;
pub(super) const OFFHAND: usize = 45;
/// `LevelEvent`: звук и частицы разрушения блока.
const BLOCK_BROKEN: i32 = 2001;
/// Частицы роста от костной муки.
const BONE_MEAL_USED: i32 = 1505;
/// Открывшийся портал Края.
const PORTAL_OPENED: i32 = 1038;
/// Дальше этого звук блока не слышен.
const BLOCK_SOUND: f64 = 16.0;
/// Так далеко уходит пакет события блока.
const BLOCK_EVENT_RANGE: f64 = 64.0;
/// Дальше стольких блоков общее событие слышно с этой стороны.
const HEARD: f64 = 32.0;
/// `levelEvent` погашенного игроком огня.
const FIRE_EXTINGUISHED: i32 = 1009;
/// Больше стольких тиков блоков за тик не выполняется.
const MAX_BLOCK_TICKS: usize = 65_536;
/// Колонка под осадки выпадает с шансом один из стольких на каждый проход случайных тиков.
const PRECIPITATION_CHANCE: i32 = 48;

/// `GameMasterBlock`: ставит и ломает их только оператор в творческом.
pub(super) fn is_master_block(name: &str) -> bool {
    matches!(
        name,
        "minecraft:command_block"
            | "minecraft:chain_command_block"
            | "minecraft:repeating_command_block"
            | "minecraft:structure_block"
            | "minecraft:jigsaw"
            | "minecraft:test_block"
            | "minecraft:test_instance_block"
    )
}

pub(super) fn chunk_of_block(pos: Pos) -> ChunkPos {
    (pos.0 >> 4, pos.2 >> 4)
}

pub(super) fn in_height(dimension: &Dimension, pos: Pos) -> bool {
    let vert = dimension.vert;
    pos.1 >= vert.min_y && pos.1 < vert.min_y + vert.height
}

/// Где у игрока глаза.
pub(super) fn eye_position(player: &Player) -> [f64; 3] {
    let [x, y, z] = player.position;
    let height = if player.sneaking {
        SNEAK_EYE_HEIGHT
    } else {
        EYE_HEIGHT
    };
    [x, y + height, z]
}

/// `Mth.wrapDegrees`.
pub(super) fn wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// `createFilledResult` в творческом режиме: то, что в руке, остается, а набранное ведро ложится
/// в свободную ячейку, если такого у игрока еще нет.
fn keep(inventory: &mut [Option<Stack>; 46], made: Stack) {
    if inventory[ARMOR..].iter().flatten().any(|s| s.same(&made)) {
        return;
    }
    let free = (HOTBAR..OFFHAND)
        .chain(MAIN..HOTBAR)
        .find(|&slot| inventory[slot].is_none());
    if let Some(slot) = free {
        inventory[slot] = Some(made);
    }
}

/// Чем обошелся щелчок держащему.
#[derive(Clone, Copy)]
enum Spent {
    One,
    Wear,
}

/// Дотягивается ли игрок до клетки: расстояние от глаз до куба блока.
fn in_reach(player: &Player, pos: Pos) -> bool {
    let [x, y, z] = eye_position(player);
    let distance: f64 = [(x, pos.0), (y, pos.1), (z, pos.2)]
        .into_iter()
        .map(|(eye, block)| {
            let low = f64::from(block);
            let gap = (low - eye).max(eye - low - 1.0).max(0.0);
            gap * gap
        })
        .sum();
    let reach = REACH
        + if player.creative() {
            CREATIVE_REACH
        } else {
            0.0
        };
    distance < reach * reach
}

/// `ServerGamePacketListenerImpl.tryPickItem`: лежащий у игрока предмет берется в руку, а в
/// творческом недостающий появляется.
fn pick(
    table: &Items,
    inventory: &mut [Option<Stack>],
    held: &mut usize,
    stack: Stack,
    creative: bool,
) {
    // порядок ячеек `Inventory.items`: пояс, потом остальное
    let order = || (HOTBAR..HOTBAR + 9).chain(MAIN..HOTBAR);
    let found = order().find(|&s| inventory[s].as_ref().is_some_and(|h| h.same(&stack)));
    if let Some(slot) = found
        && slot >= HOTBAR
    {
        *held = slot - HOTBAR;
        return;
    }
    if found.is_none() && !creative {
        return;
    }
    // ячейка пояса: пустая начиная с выбранной, иначе без чар, иначе выбранная
    let start = *held;
    let around = || (0..9).map(move |n| HOTBAR + (start + n) % 9);
    let hand = around()
        .find(|&s| inventory[s].is_none())
        .or_else(|| around().find(|&s| inventory[s].as_ref().is_some_and(|h| !table.enchanted(h))))
        .unwrap_or(HOTBAR + start);
    *held = hand - HOTBAR;
    match found {
        Some(slot) => inventory.swap(hand, slot),
        None => {
            if inventory[hand].is_some()
                && let Some(free) = order().find(|&s| inventory[s].is_none())
            {
                inventory[free] = inventory[hand].take();
            }
            inventory[hand] = Some(stack);
        }
    }
}

/// Точка щелчка по грани, отодвинутая от нее наружу.
fn clicked_point(click: &UseItemOn) -> [f64; 3] {
    let pos = click.position;
    let face = usize::try_from(click.face).ok();
    let face = face.and_then(|f| DIRECTIONS.get(f).copied()).unwrap_or_default();
    let pos = [pos.0, pos.1, pos.2];
    let face = [face.0, face.1, face.2];
    std::array::from_fn(|a| {
        f64::from(pos[a]) + f64::from(click.cursor[a]) + f64::from(face[a]) * 0.15
    })
}

impl Game<'_> {
    /// Колесико по блоку; в творческом с Ctrl предмет берет и данные блока.
    pub(super) fn pick_block(&mut self, id: u64, pos: Pos, include_data: bool) {
        let state = self.block(pos);
        let Some(&item) = self.shared.pick_items.get(&state) else {
            return;
        };
        let dimension = self.dimension;
        let data = self.block_entity_at(pos).flatten();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.won
            || !player.vitals.alive()
            || !in_height(dimension, pos)
            || !in_reach(player, pos)
        {
            return;
        }
        let creative = player.creative();
        let table = &self.shared.item_table;
        let mut stack = Stack::new(item, 1);
        if let Some(data) = data.filter(|_| include_data && creative) {
            table.collect(&data, &crate::block_data::carried(), &mut stack);
        }
        pick(
            table,
            &mut player.inventory,
            &mut player.held,
            stack,
            creative,
        );
        player.out.packet(play::set_held_slot(player.held as i32));
        self.send_inventory(id);
    }

    pub(super) fn dig(&mut self, id: u64, action: PlayerAction, service: &ChunkService) {
        // клавиши выброса и смены рук приходят тем же пакетом, клиент сделал это сам
        let watching = self
            .players
            .get(&id)
            .is_some_and(|p| p.game_mode == SPECTATOR);
        match action.action {
            3 | 4 | 6 if watching => return,
            3 => return self.throw_held(id, true),
            4 => return self.throw_held(id, false),
            6 => return self.swap_hands(id),
            7 => return self.jab(id, service),
            // отпустил кнопку: есть перестал, щит опустил, из лука выстрелил
            5 => {
                self.loose(id);
                if let Some(player) = self.players.get_mut(&id) {
                    player.vitals.eating = None;
                    player.combat.lower();
                }
                return;
            }
            _ => {}
        }
        let pos = action.position;
        // отладочной палкой блок не ломают: левой кнопкой она выбирает свойство
        if matches!(action.action, 0 | 2) && self.wields_debug_stick(id) {
            let held = self.players.get(&id).map(|p| (p.creative(), HOTBAR + p.held));
            if let Some((true, slot)) = held
                && action.action == 0
            {
                self.debug_stick(id, slot, pos, false, service);
            }
            self.resend(id, pos);
            if let Some(player) = self.players.get(&id) {
                player.out.packet(play::block_changed_ack(action.sequence));
            }
            return;
        }
        let inside = self.border.contains_block(pos.0, pos.2);
        if matches!(action.action, 0 | 2) && self.protected(id, pos) {
            self.resend(id, pos);
            if let Some(player) = self.players.get(&id) {
                player.out.packet(play::block_changed_ack(action.sequence));
            }
            return;
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if !player.creative() {
            if action.action <= 2
                && inside
                && player.teleport.is_none()
                && in_height(self.dimension, pos)
                && in_reach(player, pos)
            {
                self.dig_survival(id, action.action, pos, service);
            }
            if let Some(player) = self.players.get(&id) {
                player.out.packet(play::block_changed_ack(action.sequence));
            }
            return;
        }
        // 0: начал копать (в творческом блок ломается сразу), 2: закончил.
        let breaking = action.action == 0 || action.action == 2;
        let name = self.shared.world.blocks.reg.name(self.block(pos));
        if breaking && is_master_block(name) && !self.may_use_master_blocks(id) {
            self.resend(id, pos);
            if let Some(player) = self.players.get(&id) {
                player.out.packet(play::block_changed_ack(action.sequence));
            }
            return;
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if breaking
            && inside
            && player.teleport.is_none()
            && in_height(self.dimension, pos)
            && in_reach(player, pos)
        {
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            let result = service.edit(chunk_of_block(pos), |view| {
                let nbt = view.block_entity(pos);
                (placement::dig(data, view, pos, random), nbt)
            });
            if let Some(((broken, nbt), edited)) = result {
                let packed = broken
                    .iter()
                    .find(|&&(at, _)| at == pos)
                    .map(|&(_, old)| old);
                // копавший свои разрушения слышит сам, остальным они идут раньше изменений, а
                // шипение погасшего огня слышат все
                for (at, old) in broken {
                    let (event, except) = if placement::is_fire(data, old) {
                        (play::level_event(FIRE_EXTINGUISHED, at, 0), None)
                    } else {
                        let event = play::level_event(BLOCK_BROKEN, at, i32::from(old));
                        (event, Some(id))
                    };
                    self.send_to_viewers(chunk_of_block(at), &event, except);
                }
                self.publish(edited);
                if let Some(old) = packed {
                    if placement::kind(&self.shared.world.blocks, old) == "beehive"
                        && !self.silk_touched(id)
                    {
                        self.avenge_hive(pos, id);
                    }
                    self.drop_packed(pos, old, nbt.as_deref());
                }
            }
        }
        if breaking {
            self.resend(id, pos);
        }
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::block_changed_ack(action.sequence));
        }
    }

    pub(super) fn use_item_on(&mut self, id: u64, click: UseItemOn, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let pos = click.position;
        let face = usize::try_from(click.face)
            .ok()
            .and_then(|f| DIRECTIONS.get(f).copied());
        let valid = face.is_some()
            && click
                .cursor
                .iter()
                .all(|&c| (f64::from(c) - 0.5).abs() < 1.000_000_1)
            && player.teleport.is_none()
            && in_height(self.dimension, pos)
            && in_reach(player, pos)
            && self.border.contains_block(pos.0, pos.2);
        let valid = valid && !self.protected(id, pos);
        if let Some(face) = face {
            // верстак и хранилище открываются щелчком главной руки, ничего не ставя
            let opened = valid
                && click.hand == 0
                && (self.open_table(id, pos, service)
                    || self.open_station(id, pos, service)
                    || self.use_lectern(id, pos, service)
                    || self.use_bookshelf(id, pos, click.face, click.cursor, service)
                    || self.open_furnace(id, pos, service)
                    || self.open_stand(id, pos, service)
                    || self.open_storage(id, pos, service)
                    || self.use_bed(id, pos, service));
            // табличка отзывается на обе руки: вторая может держать краску
            let signed =
                valid && !opened && self.use_sign(id, pos, click.face, click.hand, service);
            // еда на костер ложится из любой руки
            let slot = match click.hand {
                0 => self.players.get(&id).map(|p| HOTBAR + p.held),
                _ => Some(OFFHAND),
            };
            let held = slot.and_then(|s| {
                let stack = self.players.get(&id)?.inventory[s].as_ref()?;
                Some(stack.item)
            });
            let by_block = opened
                || signed
                || valid && slot.is_some_and(|s| self.use_campfire(id, pos, s, service))
                || valid && self.use_anchor(id, pos, click.hand, service)
                || valid && self.tie_to_fence(id, pos, click.hand)
                || valid && {
                    let hit = Hit {
                        pos,
                        face,
                        cursor: click.cursor,
                        main: click.hand == 0,
                    };
                    self.use_block(id, hit, service)
                };
            // эти действуют самой вещью (`ItemStack.useOn`), и она идет в статистику
            let by_item = !by_block
                && (valid && slot.is_some_and(|s| self.mark_banner(id, s, pos))
                    || valid && slot.is_some_and(|s| self.use_compass(id, s, pos))
                    || valid && slot.is_some_and(|s| self.debug_stick(id, s, pos, true, service))
                    || valid && slot.is_some_and(|s| self.start_brushing(id, s)));
            if by_item && let Some(item) = held {
                self.count_stat(id, Kind::Used, item, 1);
            }
            let used = by_block || by_item;
            if used && !opened && let Some(item) = held {
                self.used_on_block(id, item, pos);
            }
            // рамки, картины и стойки ставятся сущностями, а не блоками
            let placed = valid
                && !used
                && slot.is_some_and(|s| {
                    let face = click.face as u8;
                    self.place_decor(id, s, pos, face).is_some()
                        || self.place_cart(id, s, pos)
                        || self.place_rocket(id, s, clicked_point(&click))
                });
            if placed && let Some(item) = held {
                self.count_stat(id, Kind::Used, item, 1);
            }
            if valid && !used && !placed {
                self.click(id, &click, face, service);
            }
            // Клиент уже нарисовал результат по своему предсказанию: вернуть ему настоящее.
            self.resend(id, pos);
            self.resend(id, placement::offset(pos, face));
        }
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::block_changed_ack(click.sequence));
        }
    }

    /// Щелчок предметом в воздух (`handleUseItem`): еда, питье и ведра.
    pub(super) fn use_item(&mut self, id: u64, used: UseItem, service: &ChunkService) {
        let player = self.players.get(&id);
        let slot = player
            .filter(|p| p.game_mode != SPECTATOR)
            .map(|p| match used.hand {
                0 => HOTBAR + p.held,
                _ => OFFHAND,
            });
        if let Some(player) = self.players.get_mut(&id)
            && player.teleport.is_none()
            && used.yaw.is_finite()
            && used.pitch.is_finite()
        {
            // бросают и стреляют туда, куда смотрят в миг щелчка
            player.rotation = (wrap_degrees(used.yaw), wrap_degrees(used.pitch));
        }
        if !slot.is_some_and(|slot| {
            self.start_eating(id, slot)
                || self.boost_ride(id, slot)
                || self.swap_in(id, slot)
                || self.use_rocket(id, slot)
                || self.open_written_book(id, used.hand, slot)
                || self.use_knowledge_book(id, slot)
                || self.blow_horn(id, slot)
                || self.place_on_water(id, &used, slot, service)
                || self.raise_shield(id, slot)
                || self.use_crossbow(id, slot)
                || self.draw_bow(id, slot)
                || self.use_trident(id, slot)
                || self.use_spear(id, slot)
                || self.use_spyglass(id, slot)
                || self.throw_item(id, slot)
                || self.use_ender_eye(id, slot)
                || self.use_empty_map(id, slot)
                || self.use_rod(id, slot)
                || self.launch_boat(id, slot)
        }) && !self.use_bottle(id, used.hand)
        {
            self.use_bucket(id, &used, service);
        }
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::block_changed_ack(used.sequence));
        }
    }

    /// Кувшинка и лягушачья икра ставятся взглядом на источник воды (`PlaceOnWaterBlockItem`).
    fn place_on_water(&mut self, id: u64, used: &UseItem, slot: usize, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = player.inventory[slot].as_ref();
        let afloat = held.is_some_and(|s| {
            let name = self.shared.item_table.name(s.item);
            matches!(name, "minecraft:lily_pad" | "minecraft:frogspawn")
        });
        if !afloat {
            return false;
        }
        let eyes = eye_position(player);
        let look = ray::view_vector(player.rotation.0, player.rotation.1);
        let reach = if player.creative() { 5.0 } else { 4.5 };
        let end: [f64; 3] = std::array::from_fn(|a| eyes[a] + look[a] * reach);
        let data = &self.shared.world.blocks;
        let Some((x, y, z)) = ray::source(data, |pos| self.block(pos), eyes, end) else {
            return true;
        };
        let click = UseItemOn {
            hand: used.hand,
            position: (x, y + 1, z),
            face: 1,
            cursor: [0.5, 0.0, 0.5],
            inside: false,
            sequence: used.sequence,
        };
        self.click(id, &click, DIRECTIONS[1], service);
        self.resend(id, click.position);
        true
    }

    fn use_bucket(&mut self, id: u64, used: &UseItem, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if matches!(player.game_mode, ADVENTURE | SPECTATOR) {
            return;
        }
        let slot = match used.hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return;
        };
        if player.teleport.is_some() || !used.yaw.is_finite() || !used.pitch.is_finite() {
            return;
        }
        player.rotation = (wrap_degrees(used.yaw), wrap_degrees(used.pitch));
        let registries = &self.shared.registries;
        // ведро с рыбой льется как водяное и выпускает ее
        let held = self.shared.item_table.name(item).to_string();
        let fishy = matches!(
            held.as_str(),
            "minecraft:cod_bucket"
                | "minecraft:salmon_bucket"
                | "minecraft:tropical_fish_bucket"
                | "minecraft:pufferfish_bucket"
                | "minecraft:axolotl_bucket"
                | "minecraft:tadpole_bucket"
        );
        let found = Bucket::ITEMS
            .iter()
            .find(|(name, _)| registries.id("item", name).is_ok_and(|i| i == item));
        let Some(bucket) = found
            .map(|&(_, bucket)| bucket)
            .or(fishy.then_some(Bucket::Water))
        else {
            return;
        };
        let eyes = Eyes {
            position: eye_position(player),
            yaw: player.rotation.0,
            pitch: player.rotation.1,
            sneaking: player.sneaking,
            reach: if player.creative() { 5.0 } else { 4.5 },
            stands: (
                player.position[0].floor() as i32,
                player.position[1].floor() as i32,
                player.position[2].floor() as i32,
            ),
        };
        let center = chunk_of_block((
            player.position[0].floor() as i32,
            0,
            player.position[2].floor() as i32,
        ));
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit(center, |view| {
            placement::use_bucket(data, view, bucket, &eyes, random)
        });
        let Some((poured, edited)) = result else {
            return;
        };
        match poured {
            Some(Poured::Filled(name)) => {
                if let Ok(filled) = registries.id("item", name) {
                    self.used_slot(id, slot);
                    self.fill_bucket(id, slot, filled);
                    self.achieve(id, Event::FilledBucket(filled));
                }
            }
            Some(Poured::Emptied(at)) => {
                self.used_slot(id, slot);
                self.empty_bucket(id, slot);
                self.publish_by(edited, Some(id));
                if fishy {
                    self.release_fish(&held, at);
                }
                return;
            }
            None => {}
        }
        self.publish_by(edited, Some(id));
    }

    /// Набранное ведро (`createFilledResult`): одиночное пустое им и становится, из стопки уходит одно.
    pub(super) fn fill_bucket(&mut self, id: u64, slot: usize, filled: i32) {
        self.turn_into(id, slot, Stack::new(filled, 1));
    }

    /// Предмет в руке превращается в `made`: из стопки уходит один, в творческом только
    /// добавляется копия, если такой еще нет.
    pub(super) fn turn_into(&mut self, id: u64, slot: usize, made: Stack) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.creative() {
            keep(&mut player.inventory, made);
            return self.send_inventory(id);
        }
        self.consume(id, slot);
        self.give_back(id, slot, made);
    }

    /// Кладет остаток на место потраченного, а если там что-то осталось, в инвентарь или на землю.
    pub(super) fn give_back(&mut self, id: u64, slot: usize, stack: Stack) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.inventory[slot].is_none() {
            player.inventory[slot] = Some(stack);
        } else if add_to_inventory(&self.shared.item_table, player, &stack) > 0 {
            self.throw(id, stack);
        }
        self.send_inventory(id);
    }

    /// Вылитое ведро вне творческого остается пустым.
    fn empty_bucket(&mut self, id: u64, slot: usize) {
        let Ok(bucket) = self.shared.registries.id("item", "minecraft:bucket") else {
            return;
        };
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if !player.creative() {
            player.inventory[slot] = Some(Stack::new(bucket, 1));
            self.send_inventory(id);
        }
    }

    /// Щелчок по блоку руками игрока: собирает, что в них, и правит чанки.
    fn click(&mut self, id: u64, click: &UseItemOn, face: Pos, service: &ChunkService) {
        let player = &self.players[&id];
        let mode = player.game_mode;
        if mode == SPECTATOR {
            return;
        }
        let slot = match click.hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        // в приключениях блоки откликаются на щелчок, но предметы мир не меняют
        let held = player.inventory[slot].as_ref().map(|s| s.item);
        let held = held.filter(|_| mode != ADVENTURE);
        let item = held.and_then(|item| self.shared.items.get(&item).copied());
        // блоки хозяина игры ставит только оператор в творческом
        let item = item.filter(|item| {
            let name = self.shared.world.blocks.reg.name(item.block);
            !is_master_block(name) || self.may_use_master_blocks(id)
        });
        let holds = |name: &str| {
            let id = self.shared.registries.id("item", name);
            held.is_some_and(|item| id.is_ok_and(|id| id == item))
        };
        let fertilizer = holds("minecraft:bone_meal");
        let striker = holds("minecraft:flint_and_steel");
        let igniter = striker || holds("minecraft:fire_charge");
        let eye = holds("minecraft:ender_eye");
        // вид, что родится из яйца; в мирной сложности монстры не выходят
        let egg = held
            .and_then(|item| self.shared.item_table.egg(item))
            .and_then(|name| self.shared.kinds.find(name))
            .filter(|&kind| !self.shared.kinds.get(kind).monster || self.shared.difficulty() > 0);
        // по клетке спавнера годится любое яйцо: оно задает, кто в ней родится
        let caged = held.and_then(|item| self.shared.item_table.egg(item));
        // с щитом во второй руке топор в первой блок не трогает, если не красться
        let shield = self.shared.registries.id("item", "minecraft:shield");
        let guarded = click.hand == 0
            && !player.sneaking
            && player.inventory[OFFHAND]
                .as_ref()
                .is_some_and(|s| shield.is_ok_and(|id| id == s.item));
        let tool = held
            .and_then(|item| self.tool_of(item))
            .filter(|&tool| tool != Tool::Axe || !guarded);
        let use_ = placement::Click {
            pos: click.position,
            face,
            inside: click.inside,
            cursor: click.cursor,
            yaw: player.rotation.0,
            pitch: player.rotation.1,
            sneaking: player.sneaking,
            holding: player.inventory[HOTBAR + player.held].is_some()
                || player.inventory[OFFHAND].is_some(),
        };
        let data = &self.shared.world.blocks;
        // щелчок по самому блоку, если присевший не строит
        let clicked_stat = (!(use_.sneaking && use_.holding))
            .then(|| {
                let state = self.block(click.position);
                placement::click_stat(data, state, face, click.cursor[1])
            })
            .flatten();
        let players = &self.players;
        let falling = &self.falling;
        let tnt = &self.tnt;
        let random = &mut self.random;
        // Блоку мешает любой игрок или падающий блок, чья коробка пересекает его коллизию.
        let blocked = |state: StateId, at: Pos| {
            let thrown = falling.iter().any(|t| {
                let (min, max) = t.bounds();
                placement::intersects(data, state, at, min, max)
            });
            thrown
                || tnt.values().any(|t| {
                    let (min, max) = t.bounds();
                    placement::intersects(data, state, at, min, max)
                })
                || players.values().filter(|p| !p.won).any(|p| {
                    let [x, y, z] = p.position;
                    let (width, height) = p.size();
                    let half = width / 2.0;
                    placement::intersects(
                        data,
                        state,
                        at,
                        [x - half, y, z - half],
                        [x + half, y + height, z + half],
                    )
                })
        };
        let facing = placement::horizontal(use_.yaw);
        let center = chunk_of_block(placement::offset(click.position, face));
        let mut opened = None;
        let mut tooled = None;
        let mut hatched = None;
        let mut set_cage = None;
        let result = service.edit(center, |view| {
            // динамит берет огонь на себя раньше, чем предмет в руке
            if igniter
                && !(use_.sneaking && use_.holding)
                && placement::light_tnt(data, view, use_.pos, random)
            {
                let how = if striker { Spent::Wear } else { Spent::One };
                return (false, Some(how));
            }
            if placement::use_on(data, view, item, &use_, blocked, random) {
                return (false, None);
            }
            let spent = |view: &EditView, how| view.changed().then_some(how);
            let (x, y, z) = use_.pos;
            if let Some(name) = caged
                && data.reg.name(view.get(x, y, z)) == "minecraft:spawner"
            {
                set_cage = Some(name);
                return (false, Some(Spent::One));
            }
            if let Some(egg) = egg {
                let (x, y, z) = use_.pos;
                // сквозь траву и цветы существо встает в саму клетку
                let open = data.collision.boxes(view.get(x, y, z), use_.pos).is_empty();
                let at = if open {
                    use_.pos
                } else {
                    placement::offset(use_.pos, face)
                };
                hatched = Some((egg, at));
                return (false, Some(Spent::One));
            }
            if eye {
                opened = placement::insert_eye(data, view, use_.pos, random).flatten();
                return (false, spent(view, Spent::One));
            }
            if igniter {
                placement::ignite(data, view, use_.pos, face, facing, striker, random);
                let how = if striker { Spent::Wear } else { Spent::One };
                return (false, spent(view, how));
            }
            if let Some(tool) = tool {
                let (x, y, z) = use_.pos;
                let old = view.get(x, y, z);
                let air = data.is_air_state(view.get(x, y + 1, z));
                if let Some(done) = placement::use_tool(data, tool, old, face.1 < 0, air) {
                    placement::replace(data, view, use_.pos, done.state, random);
                    tooled = Some((done, old));
                    let how = if tool == Tool::Honeycomb {
                        Spent::One
                    } else {
                        Spent::Wear
                    };
                    return (false, Some(how));
                }
            }
            if !fertilizer {
                return (false, spent(view, Spent::One));
            }
            let Some(fed) = placement::bone_meal(data, view, use_.pos, random) else {
                return (false, None);
            };
            let (x, y, z) = use_.pos;
            view.level_event((x, y, z), BONE_MEAL_USED, 15);
            (matches!(fed.0, Some(Effect::Grow)), Some(Spent::One))
        });
        if let Some(((sapling, spent), edited)) = result {
            // поставленный блок: что в клетке у щелчка стал тем, что ставит предмет
            let data = &self.shared.world.blocks;
            let clicked = [click.position, placement::offset(click.position, face)];
            let put = item.and_then(|item| {
                let blocks = [Some(item.block), item.wall.map(|wall| wall.0)];
                let blocks = blocks.map(|state| state.map(|s| data.reg.block_index_of(s)));
                edited.blocks.iter().find(|&&(pos, state)| {
                    clicked.contains(&pos) && blocks.contains(&Some(data.reg.block_index_of(state)))
                })
            });
            let put = put.map(|&(pos, _)| pos);
            let skull = edited.blocks.iter().find(|&&(pos, state)| {
                Some(pos) == put && super::construct::wither_skull(data.reg.name(state))
            });
            self.constructs.extend(skull.map(|&(pos, _)| pos));
            let carried = put.and_then(|_| self.players.get(&id)?.inventory[slot].clone());
            // поставленная табличка сразу открывается на правку
            let data = &self.shared.world.blocks;
            let placed = item.filter(|item| signs::is_sign(placement::kind(data, item.block)));
            let sign = placed.and_then(|_| {
                let clicked = [click.position, placement::offset(click.position, face)];
                edited.blocks.iter().find(|&&(pos, state)| {
                    clicked.contains(&pos) && signs::is_sign(placement::kind(data, state))
                })
            });
            let sign = sign.map(|&(pos, _)| pos);
            let changed = !edited.blocks.is_empty();
            self.publish_by(edited, Some(id));
            if let Some(stat) = clicked_stat {
                self.award_custom(id, stat, 1);
            }
            // предмет берется до расхода: после него в руке может быть пусто
            if (changed || spent.is_some())
                && let Some(held) = self.players.get(&id).and_then(|p| p.inventory[slot].as_ref())
            {
                let item = held.item;
                self.used_on_block(id, item, click.position);
                if spent.is_some() {
                    self.count_stat(id, Kind::Used, item, 1);
                }
            }
            if let Some(pos) = put {
                self.achieve_at(id, pos, None, true, None);
            }
            if let Some((pos, stack)) = put.zip(carried) {
                self.apply_item_data(pos, &stack, service);
            }
            if let Some(pos) = sign {
                self.open_sign_editor(id, pos, true);
            }
            if let Some(portal) = opened {
                self.heard.push((PORTAL_OPENED, portal));
            }
            if let Some(name) = set_cage {
                self.set_spawner(click.position, name, service);
            }
            if let Some((kind, (x, y, z))) = hatched {
                let at = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
                self.spawn_mob(kind, at, false);
            }
            if sapling {
                self.grow(service, click.position);
            }
            if let Some((done, old)) = tooled {
                // топор и соты засчитываются и по блоку, каким он был до них
                if let Some(item) = held {
                    self.achieve_at(id, click.position, Some(item), false, Some(old));
                }
                self.after_tool(id, click.position, face, old, done);
            }
            match spent {
                Some(Spent::One) => self.consume(id, slot),
                Some(Spent::Wear) => self.wear(id, slot, 1),
                // клиент мог уже потратить вещь у себя
                None if mode != CREATIVE => self.send_inventory(id),
                None => {}
            }
        }
    }

    /// Предмет пригодился на блоке (`ITEM_USED_ON_BLOCK`).
    fn used_on_block(&mut self, id: u64, item: i32, pos: Pos) {
        self.achieve_at(id, pos, Some(item), false, None);
    }

    /// Что за инструмент по блокам этот предмет.
    fn tool_of(&self, item: i32) -> Option<Tool> {
        let registries = &self.shared.registries;
        let tagged = |tag| {
            registries
                .tag("item", tag)
                .is_some_and(|t| t.contains(&item))
        };
        if tagged("minecraft:shovels") {
            Some(Tool::Shovel)
        } else if tagged("minecraft:hoes") {
            Some(Tool::Hoe)
        } else if tagged("minecraft:axes") {
            Some(Tool::Axe)
        } else {
            let comb = registries.id("item", "minecraft:honeycomb");
            comb.is_ok_and(|id| id == item).then_some(Tool::Honeycomb)
        }
    }

    /// Звук, частицы и выпавшее после инструмента; `old` это блок до него.
    /// Звук блока всем, кто рядом (`Level.playSound`).
    pub(super) fn block_sound(&mut self, pos: Pos, name: &str) {
        self.block_sound_except(None, pos, name, 1.0);
    }

    /// Звук блока со своей высотой тона.
    pub(super) fn block_sound_pitched(&mut self, pos: Pos, name: &str, pitch: f32) {
        self.block_sound_except(None, pos, name, pitch);
    }

    /// То же, кроме того, чей клиент уже сыграл звук сам.
    fn block_sound_except(&mut self, except: Option<u64>, pos: Pos, name: &str, pitch: f32) {
        let name = format!("minecraft:{name}");
        let Ok(sound) = self.shared.registries.id("sound_event", &name) else {
            return;
        };
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        let seed = self.random.next_long();
        let packet = play::sound(sound, BLOCKS_SOURCE, center, 1.0, pitch, seed);
        self.send_near_except(center, BLOCK_SOUND, except, &packet);
    }

    fn after_tool(&mut self, id: u64, pos: Pos, face: Pos, old: StateId, done: Tooled) {
        if let Some(name) = done.sound {
            self.block_sound_except(Some(id), pos, name, 1.0);
        }
        if let Some((event, everyone)) = done.event {
            let data = &self.shared.world.blocks;
            let double = data.reg.name(old).ends_with("chest")
                && data
                    .reg
                    .property(old, "type")
                    .is_some_and(|t| t != "single");
            // у большого сундука частицы над обеими половинами
            let other = double.then(|| placement::offset(pos, placement::chest_partner(data, old)));
            for pos in [Some(pos), other].into_iter().flatten() {
                let packet = play::level_event(event, pos, 0);
                self.send_to_viewers(chunk_of_block(pos), &packet, (!everyone).then_some(id));
            }
        }
        if let Some(item) = done.drop {
            self.pop_from_face(pos, face, item);
        }
    }

    pub(super) fn player_positions(&self) -> Vec<[f64; 3]> {
        let present = self.players.values().filter(|p| !p.won);
        present.map(|p| p.position).collect()
    }

    /// Чанки игроков: вокруг них идут тики.
    fn tick_centers(&self) -> Vec<ChunkPos> {
        self.players
            .values()
            .filter(|p| !p.won)
            .map(|p| {
                chunk_of_block((
                    p.position[0].floor() as i32,
                    0,
                    p.position[2].floor() as i32,
                ))
            })
            .collect()
    }

    /// Тикают ли в этом чанке сущности (`execute if loaded`).
    pub(super) fn entity_ticking(&self, chunk: ChunkPos) -> bool {
        let range = self.shared.config.simulation_distance;
        let forced = || self.forced_list().into_iter().any(|c| c == chunk);
        ticking(&self.slots, chunk) && (near(&self.tick_centers(), chunk, range) || forced())
    }

    /// Выполняет тики блоков, которым пора, в чанках рядом с игроками.
    pub(super) fn run_block_ticks(&mut self, service: &ChunkService) {
        let range = self.shared.config.simulation_distance + 1;
        let centers = self.tick_centers();
        if centers.is_empty() {
            return;
        }
        let due = service.due_ticks(MAX_BLOCK_TICKS, |chunk| {
            near(&centers, chunk, range) && ticking(&self.slots, chunk)
        });
        let players = self.player_positions();
        let started = self.shared.pulse.is_some().then(Instant::now);
        // подряд идущие тики одного чанка выполняются одной правкой, все правки одной пачкой
        let mut edits = 0;
        let (mut broken, mut fallen) = (Vec::new(), Vec::new());
        let mut session = service.session();
        for batch in due.chunk_by(|a, b| chunk_of_block(a.0) == chunk_of_block(b.0)) {
            edits += 1;
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            let falling = self.tuning.falling_blocks;
            let done = session.edit(chunk_of_block(batch[0].0), |view| {
                view.set_players(players.clone());
                view.set_in_tick();
                batch
                    .iter()
                    .filter_map(|&(pos, block)| {
                        view.ran_tick(pos, block);
                        if !falling && placement::falls(data, view.get(pos.0, pos.1, pos.2)) {
                            return None;
                        }
                        placement::tick(data, view, pos, block, random).map(|done| (pos, done))
                    })
                    .collect::<Vec<_>>()
            });
            for (pos, done) in done.into_iter().flatten() {
                match done {
                    Ticked::Broke(old) => broken.push((pos, old)),
                    Ticked::Fall(state) => fallen.push((pos, state)),
                }
            }
        }
        let edited = session.finish();
        self.broke(&broken);
        self.publish(edited);
        self.run_dispensers(service);
        for (pos, state) in fallen {
            self.drop_block(pos, state);
        }
        if let Some(took) = started.map(|s| s.elapsed()).filter(|&t| t > profile::SLOW) {
            let names = due
                .iter()
                .map(|&(_, block)| self.shared.world.blocks.reg.block(block).name.as_str());
            profile::ticked("блоков", took, due.len(), edits, names);
        }
    }

    /// События блоков: сработавшие клиенты получают пакетом раньше самих изменений и двигают
    /// блоки у себя (`ServerLevel.runBlockEvents`).
    pub(super) fn run_block_events(&mut self, service: &ChunkService) {
        let range = self.shared.config.simulation_distance + 1;
        let centers = self.tick_centers();
        if centers.is_empty() {
            return;
        }
        let players = self.player_positions();
        let mut kept = Vec::new();
        while let Some(event) = service.next_block_event() {
            let chunk = chunk_of_block(event.pos);
            if !near(&centers, chunk, range) || !ticking(&self.slots, chunk) {
                kept.push(event);
                continue;
            }
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            let result = service.edit(chunk, |view| {
                view.set_players(players.clone());
                view.set_in_tick();
                let state = view.get(event.pos.0, event.pos.1, event.pos.2);
                placement::run_event(data, view, event, random).then_some(state)
            });
            let Some((done, edited)) = result else {
                kept.push(event);
                continue;
            };
            if let Some(state) = done {
                let name = data.reg.name(state);
                let block = self.shared.registries.id("block", name).unwrap_or(0);
                let packet = play::block_event(event.pos, event.action, event.value, block);
                let center = [event.pos.0, event.pos.1, event.pos.2].map(f64::from);
                self.send_near(center, BLOCK_EVENT_RANGE, &packet);
            }
            self.publish(edited);
        }
        service.keep_block_events(kept);
    }

    /// Шаг едущих блоков: ваниль двигает их вместе с прочими блок-сущностями.
    pub(super) fn run_moving_blocks(&mut self, service: &ChunkService) {
        let range = self.shared.config.simulation_distance + 1;
        let centers = self.tick_centers();
        if centers.is_empty() {
            return;
        }
        let moving = service.moving_blocks();
        let players = self.player_positions();
        for batch in moving.chunk_by(|a, b| chunk_of_block(a.0) == chunk_of_block(b.0)) {
            let chunk = chunk_of_block(batch[0].0);
            if !near(&centers, chunk, range) || !ticking(&self.slots, chunk) {
                continue;
            }
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            let result = service.edit(chunk, |view| {
                view.set_players(players.clone());
                for &((x, y, z), number) in batch {
                    // убранное или замененное за этот тик ждет следующего
                    if view.moving(x, y, z).is_some_and(|m| m.number == number) {
                        placement::step_moving(data, view, (x, y, z), random);
                    }
                }
            });
            if let Some(((), edited)) = result {
                self.publish(edited);
            }
        }
    }

    /// Тики жидкостей: ваниль выполняет их после тиков блоков.
    pub(super) fn run_fluid_ticks(&mut self, service: &ChunkService) {
        // очередь не теряется: включат обратно, и вода потечет дальше
        if !self.tuning.fluid_flow {
            return;
        }
        let range = self.shared.config.simulation_distance + 1;
        let centers = self.tick_centers();
        if centers.is_empty() {
            return;
        }
        let due = service.due_fluid_ticks(MAX_BLOCK_TICKS, |chunk| {
            near(&centers, chunk, range) && ticking(&self.slots, chunk)
        });
        let started = self.shared.pulse.is_some().then(Instant::now);
        let mut edits = 0;
        let mut session = service.session();
        for batch in due.chunk_by(|a, b| chunk_of_block(a.0) == chunk_of_block(b.0)) {
            edits += 1;
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            session.edit(chunk_of_block(batch[0].0), |view| {
                for &(pos, fluid) in batch {
                    placement::fluid_tick(data, view, pos, fluid, random);
                }
            });
        }
        let edited = session.finish();
        self.publish(edited);
        if let Some(took) = started.map(|s| s.elapsed()).filter(|&t| t > profile::SLOW) {
            let names = due.iter().map(|&(_, id)| column_worldgen::fluid::name(id));
            profile::ticked("жидкостей", took, due.len(), edits, names);
        }
    }

    /// Случайные тики (`ServerChunkCache.tickChunks`) чанков в пределах дальности симуляции.
    pub(super) fn run_random_ticks(&mut self, service: &ChunkService) {
        let speed = self.shared.rules.get(Rule::RandomTickSpeed) as u32;
        let range = self.shared.config.simulation_distance;
        let mut chunks: Vec<ChunkPos> = self
            .tick_centers()
            .into_iter()
            .flat_map(|(cx, cz)| {
                (-range..=range)
                    .flat_map(move |dz| (-range..=range).map(move |dx| (cx + dx, cz + dz)))
            })
            .collect();
        chunks.extend(self.forced_list());
        chunks.sort_unstable();
        chunks.dedup();
        chunks.retain(|&pos| ticking(&self.slots, pos));
        self.thunder(&chunks, service);
        if speed == 0 || chunks.is_empty() {
            return;
        }
        let (seed, random) = (&mut self.cell_seed, &mut self.random);
        let picked = service.random_cells(
            &chunks,
            speed,
            &mut || random.next_int_bounded(PRECIPITATION_CHANCE) == 0,
            // `Level.getBlockRandomPos`
            &mut || {
                *seed = seed.wrapping_mul(3).wrapping_add(1_013_904_223);
                let value = *seed >> 2;
                (value & 15, value >> 16 & 15, value >> 8 & 15)
            },
        );
        let players = self.player_positions();
        let started = self.shared.pulse.is_some().then(Instant::now);
        let (mut count, mut edits, mut changed) = (0, 0, Vec::new());
        let mut broken = Vec::new();
        let mut session = service.session();
        for RandomCells {
            chunk,
            columns,
            cells,
        } in picked
        {
            count += cells.len();
            let data = &self.shared.world.blocks;
            let random = &mut self.random;
            let decay = self.tuning.leaf_decay;
            let effects = session.edit(chunk, |view| {
                view.set_players(players.clone());
                view.set_in_tick();
                for &column in &columns {
                    placement::precipitation(data, view, column, random);
                }
                cells
                    .iter()
                    .filter_map(|&pos| {
                        if !decay && data.is_leaves(view.get(pos.0, pos.1, pos.2)) {
                            return None;
                        }
                        placement::random_tick(data, view, pos, random).map(|effect| (pos, effect))
                    })
                    .collect::<Vec<_>>()
            });
            let mut saplings = Vec::new();
            for (pos, effect) in effects.into_iter().flatten() {
                match effect {
                    Effect::Broke(old) => broken.push((pos, old)),
                    Effect::Grow => saplings.push(pos),
                }
            }
            // дерево растет отдельной правкой и должно видеть все, что было до него
            if !saplings.is_empty() {
                let edited = session.finish();
                edits += edited.chunks.len();
                changed.extend(edited.blocks.iter().map(|&(_, state)| state));
                self.publish(edited);
                for pos in saplings {
                    self.grow(service, pos);
                }
                session = service.session();
            }
        }
        let edited = session.finish();
        edits += edited.chunks.len();
        changed.extend(edited.blocks.iter().map(|&(_, state)| state));
        self.broke(&broken);
        self.publish(edited);
        if let Some(took) = started.map(|s| s.elapsed()).filter(|&t| t > profile::SLOW) {
            let reg = &self.shared.world.blocks.reg;
            let names = changed.iter().map(|&state| reg.name(state));
            profile::ticked("случайные", took, count, edits, names);
        }
    }

    /// Растит дерево из созревшего саженца. Мир меняется, только если готовы все чанки под деревом.
    pub(super) fn grow(&mut self, service: &ChunkService, pos: Pos) {
        let (data, trees) = (&self.shared.world.blocks, &self.shared.world.trees);
        // фичам нужен свой вид генератора, его зерно берется из потока мира
        let mut random = FRandom::new(XoroshiroRandom::new(self.random.next_long()));
        let rules = placement::shape_rules();
        let edited = service.feature_edit(chunk_of_block(pos), rules, |level| {
            placement::grow_tree(data, trees, level, pos, &mut random);
        });
        for edited in edited.into_iter().flatten() {
            self.publish(edited);
        }
    }

    /// Звук и частицы разрушенных блоков.
    fn broke(&self, broken: &[(Pos, StateId)]) {
        for &(pos, old) in broken {
            let event = play::level_event(BLOCK_BROKEN, pos, i32::from(old));
            self.send_to_viewers(chunk_of_block(pos), &event, None);
        }
    }

    /// Рассылает изменения тем, кто видит чанки, и обновляет кадры чанков.
    pub(super) fn publish(&mut self, edited: Edited) {
        self.publish_by(edited, None);
    }

    /// То же для правки от щелчка: `actor` не получает звуки, что уже сыграл его клиент.
    fn publish_by(&mut self, edited: Edited, actor: Option<u64>) {
        for &(pos, state) in &edited.blocks {
            self.note_block(pos, state);
        }
        for full in edited.chunks {
            if let Some(slot) = self.slots.get_mut(&full.pos)
                && slot.chunk.is_some()
            {
                slot.chunk = Some(Arc::new(CachedChunk::new(full, self.dimension)));
            }
        }
        for (pos, event, data) in edited.events {
            let packet = play::level_event(event, pos, data);
            self.send_to_viewers(chunk_of_block(pos), &packet, None);
        }
        for sound in edited.sounds {
            self.world_sound(&sound, actor);
        }
        self.dispensing.extend(edited.dispensed);
        self.commanded.extend(edited.commanded);
        for primed in edited.tnt {
            self.spawn_tnt(primed);
        }
        let mut packets = self.block_packets(&edited.blocks);
        for (pos, sections) in edited.light {
            let Some(chunk) = self.slots.get(&pos).and_then(|s| s.chunk.clone()) else {
                continue;
            };
            let light = &chunk.full.light;
            let part = Light::from_sections(
                light.sky.pages(),
                light.block.pages(),
                sections.sky,
                sections.block,
            );
            packets.push((pos, play::light_update(pos.0, pos.1, &part)));
        }
        self.send_all_to_viewers(&packets);
        self.spill(edited.spilled);
        self.drop_loot(edited.destroyed, None);
    }

    /// Шлет смотрящим новые биомы чанков (`ChunkMap.resendBiomesForChunks`).
    pub(super) fn resend_biomes(&mut self, chunks: &[ChunkPos]) {
        for &pos in chunks {
            let Some(chunk) = self.slots.get(&pos).and_then(|s| s.chunk.clone()) else {
                continue;
            };
            let biomes = self.shared.encoder.biome_data(&chunk.full.chunk.biomes);
            let packet = play::chunks_biomes(&[(pos, biomes)]);
            self.send_to_viewers(pos, &packet, None);
        }
    }

    /// Пакеты об изменившихся блоках, как у ванили (`ChunkHolder.broadcastChanges`): одна
    /// клетка секции идет своим пакетом, несколько общим.
    fn block_packets(&self, blocks: &[(Pos, StateId)]) -> Vec<(ChunkPos, Vec<u8>)> {
        let moving = self
            .shared
            .world
            .blocks
            .reg
            .block_index("minecraft:moving_piston");
        let mut sections: BTreeMap<(i32, i32, i32), Vec<(Pos, u32)>> = BTreeMap::new();
        for &(pos, state) in blocks {
            // едущие блоки клиент расставляет сам по событию поршня, ваниль их не шлет
            if Some(self.shared.world.blocks.reg.block_index_of(state)) == moving {
                continue;
            }
            let section = (pos.0 >> 4, pos.1 >> 4, pos.2 >> 4);
            let change = (pos, u32::from(state));
            sections.entry(section).or_default().push(change);
        }
        sections
            .into_iter()
            .map(|(section, changes)| {
                let packet = match changes[..] {
                    [(pos, state)] => play::block_update(pos, state),
                    _ => play::section_blocks_update(section, &changes),
                };
                ((section.0, section.2), packet)
            })
            .collect()
    }

    /// Звук мира слышно на шестнадцать блоков, а громкий на столько же за каждую единицу
    /// громкости.
    fn world_sound(&mut self, sound: &Sound, actor: Option<u64>) {
        let Ok(id) = self.shared.registries.id("sound_event", &sound.name) else {
            return;
        };
        let (x, y, z) = sound.pos;
        let at = [x, y, z].map(|v| f64::from(v) + 0.5);
        let seed = self.random.next_long();
        let source = i32::from(sound.source);
        let packet = play::sound(id, source, at, sound.volume, sound.pitch, seed);
        let range = f64::from(sound.volume.max(1.0)) * BLOCK_SOUND;
        self.send_near_except(at, range, actor.filter(|_| sound.own), &packet);
    }

    /// Событие на весь сервер (`ServerLevel.globalLevelEvent`): в своем измерении звук приходит
    /// со стороны места `pos`, в чужом у самого игрока.
    pub(super) fn hear(&self, event: i32, pos: Pos, here: bool) {
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        for player in self.players.values() {
            let from = player.position;
            let mut sound = from;
            if here {
                let away: [f64; 3] = std::array::from_fn(|i| center[i] - from[i]);
                let length = away.iter().map(|v| v * v).sum::<f64>().sqrt();
                sound = if length < HEARD {
                    center
                } else {
                    std::array::from_fn(|i| from[i] + away[i] / length * HEARD)
                };
            }
            let [x, y, z] = sound.map(|v| v.floor() as i32);
            let packet = play::global_level_event(event, (x, y, z), 0);
            player.out.packet(packet);
        }
    }

    /// Пакет всем, кто уже получил этот чанк, кроме `except`.
    pub(super) fn send_to_viewers(&self, chunk: ChunkPos, packet: &[u8], except: Option<u64>) {
        for (&id, player) in &self.players {
            if Some(id) != except && player.tracker.has_sent(chunk) {
                player.out.packet(packet.to_vec());
            }
        }
    }

    /// Пакеты по чанкам всем, кто их получил, одной посылкой на игрока: иначе поток записи
    /// просыпается и уходит в сеть на каждый пакет отдельно.
    fn send_all_to_viewers(&self, packets: &[(ChunkPos, Vec<u8>)]) {
        for player in self.players.values() {
            let seen: Vec<Vec<u8>> = packets
                .iter()
                .filter(|(chunk, _)| player.tracker.has_sent(*chunk))
                .map(|(_, packet)| packet.clone())
                .collect();
            if !seen.is_empty() {
                player.out.packets(seen);
            }
        }
    }

    /// Отправляет игроку блок, что стоит сейчас в клетке.
    pub(super) fn resend(&self, id: u64, pos: Pos) {
        let chunk = chunk_of_block(pos);
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if !in_height(self.dimension, pos) || !player.tracker.has_sent(chunk) {
            return;
        }
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.as_ref()) else {
            return;
        };
        let index = (((pos.1 - self.dimension.vert.min_y) as usize) << 8)
            | (((pos.2 & 15) as usize) << 4)
            | (pos.0 & 15) as usize;
        let state = cached.full.chunk.blocks[index];
        player.out.packet(play::block_update(pos, u32::from(state)));
    }
}
