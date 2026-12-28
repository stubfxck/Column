//! Режимы игры: копание вне творческого (`ServerPlayerGameMode`), износ инструмента и расход вещей.

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkService, Destroyed};

use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::experience::block_reward;
use super::stats::Kind;
use super::{Game, Player};
use crate::items::Stack;
use crate::loot::Held;
use crate::mining::Digger;
use crate::placement::{self, Pos};
use crate::rules::Rule;

pub(crate) const SURVIVAL: u8 = 0;
pub(crate) const CREATIVE: u8 = 1;
pub(crate) const ADVENTURE: u8 = 2;
pub(crate) const SPECTATOR: u8 = 3;
/// Имена режимов по номерам.
pub(crate) const MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];

/// Расстояние до копаемого блока, в котором его еще слышно и видно треснувшим.
const CRACKS_SEEN: f64 = 1024.0;
/// Ячейка шлема в инвентаре.
const HEAD: usize = 5;
/// Звук разрушения и частицы.
const BLOCK_BROKEN: i32 = 2001;
const FIRE_EXTINGUISHED: i32 = 1009;
/// События сущности: сломалась вещь в главной и в другой руке.
const MAIN_HAND_BROKE: u8 = 47;
const OFF_HAND_BROKE: u8 = 48;

/// Что и с какого тика игрок копает.
#[derive(Default)]
pub(super) struct Digging {
    current: Option<(Pos, i64)>,
    /// Клиент счел блок сломанным раньше сервера: он доломается сам.
    delayed: Option<(Pos, i64)>,
    /// Разосланная зрителям стадия трещин.
    stage: i32,
}

/// Биты способностей режима (`GameType.updatePlayerAbilities`).
pub(super) fn abilities(mode: u8, flying: bool) -> u8 {
    match mode {
        CREATIVE => 0x0D | if flying { 0x02 } else { 0 },
        SPECTATOR => 0x07,
        _ => 0,
    }
}

impl Player {
    pub(super) fn creative(&self) -> bool {
        self.game_mode == CREATIVE
    }
}

impl Game<'_> {
    /// Меняет режим игрока; `false`, если он уже такой.
    pub(super) fn set_game_mode(&mut self, id: u64, mode: u8) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if player.game_mode == mode {
            return false;
        }
        player.game_mode = mode;
        player.digging = Digging::default();
        player.flying = mode == SPECTATOR || mode == CREATIVE && player.flying;
        player
            .out
            .packet(play::game_event(play::CHANGE_GAME_MODE, f32::from(mode)));
        let flags = abilities(mode, player.flying);
        player.out.packet(play::player_abilities(flags, 0.05, 0.1));
        let uuid = player.uuid;
        self.outgoing
            .push(play::player_info_game_mode(uuid, i32::from(mode)));
        true
    }

    /// Имя режима для сообщений.
    pub(super) fn mode_text(mode: u8) -> Text {
        let name = MODES[usize::from(mode.min(SPECTATOR))];
        Text::translate(format!("gameMode.{name}"), Vec::new())
    }

    /// Действия копания вне творческого: начал, бросил, закончил.
    pub(super) fn dig_survival(&mut self, id: u64, action: i32, pos: Pos, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        // в приключениях без разрешения на блок и в наблюдении мир не меняется,
        // блоки хозяина игры в выживании не поддаются
        let name = self.shared.world.blocks.reg.name(self.block(pos));
        if player.game_mode != SURVIVAL || super::actions::is_master_block(name) {
            return self.resend(id, pos);
        }
        let now = self.ticks;
        match action {
            0 => {
                self.attack_block(id, pos, service);
                let air = self.shared.world.blocks.is_air_state(self.block(pos));
                let progress = if air {
                    1.0
                } else {
                    self.destroy_progress(id, pos)
                };
                if !air && progress >= 1.0 {
                    self.break_block(id, pos, service);
                    return;
                }
                let Some(player) = self.players.get_mut(&id) else {
                    return;
                };
                let old = player.digging.current.replace((pos, now));
                let stage = (progress * 10.0) as i32;
                player.digging.stage = stage;
                if let Some((old, _)) = old {
                    self.resend(id, old);
                }
                self.show_cracks(id, pos, stage);
            }
            2 => {
                let Some((current, start)) = player.digging.current else {
                    return;
                };
                if current != pos || self.shared.world.blocks.is_air_state(self.block(pos)) {
                    return;
                }
                let progress = self.destroy_progress(id, pos) * (now - start + 1) as f32;
                let Some(player) = self.players.get_mut(&id) else {
                    return;
                };
                if progress >= 0.7 {
                    player.digging.current = None;
                    self.show_cracks(id, pos, -1);
                    self.break_block(id, pos, service);
                } else if player.digging.delayed.is_none() {
                    player.digging.current = None;
                    player.digging.delayed = Some((pos, start));
                }
            }
            _ => {
                let Some(player) = self.players.get_mut(&id) else {
                    return;
                };
                if let Some((old, _)) = player.digging.current.take()
                    && old != pos
                {
                    self.show_cracks(id, old, -1);
                }
                self.show_cracks(id, pos, -1);
            }
        }
    }

    /// Трещины растут с каждым тиком, а отложенный блок доламывается.
    pub(super) fn tick_digging(&mut self, service: &ChunkService) {
        let now = self.ticks;
        let working: Vec<(u64, Pos, i64, bool)> = self
            .players
            .iter()
            .filter_map(|(&id, p)| {
                let delayed = p.digging.delayed.map(|(pos, start)| (id, pos, start, true));
                delayed.or_else(|| {
                    p.digging
                        .current
                        .map(|(pos, start)| (id, pos, start, false))
                })
            })
            .collect();
        for (id, pos, start, delayed) in working {
            let gone = self.shared.world.blocks.is_air_state(self.block(pos));
            let progress = if gone {
                0.0
            } else {
                self.destroy_progress(id, pos) * (now - start + 1) as f32
            };
            let stage = if gone { -1 } else { (progress * 10.0) as i32 };
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            let changed = player.digging.stage != stage;
            player.digging.stage = stage;
            let done = delayed && progress >= 1.0;
            if gone || done {
                if delayed {
                    player.digging.delayed = None;
                } else {
                    player.digging.current = None;
                }
            }
            // отложенный блок стадию зрителям не меняет, если его уже убрали
            if changed && !(gone && delayed) {
                self.show_cracks(id, pos, stage);
            }
            if done {
                self.break_block(id, pos, service);
            }
        }
    }

    /// Трещины видят все, кроме самого копающего (`ServerLevel.destroyBlockProgress`).
    fn show_cracks(&self, id: u64, pos: Pos, stage: i32) {
        let Some(breaker) = self.players.get(&id) else {
            return;
        };
        let packet = play::block_destruction(breaker.entity_id, pos, stage);
        let center = [pos.0, pos.1, pos.2].map(f64::from);
        for (&other, player) in &self.players {
            let distance: f64 = (0..3)
                .map(|i| (player.position[i] - center[i]).powi(2))
                .sum();
            if other != id && distance < CRACKS_SEEN {
                player.out.packet(packet.clone());
            }
        }
    }

    /// `getDestroyProgress`: какую долю блока игрок ломает за тик.
    fn destroy_progress(&self, id: u64, pos: Pos) -> f32 {
        let Some(player) = self.players.get(&id) else {
            return 0.0;
        };
        let shared = self.shared;
        let block = shared.world.blocks.reg.name(self.block(pos));
        let held = player.inventory[HOTBAR + player.held].as_ref();
        let level = |slot: usize, name: &str| {
            let stack = player.inventory[slot].as_ref();
            let all = stack.map_or_else(Vec::new, |s| shared.loot.enchantments(s));
            all.iter().find(|e| e.0 == name).map_or(0, |e| e.1)
        };
        let haste = ["minecraft:haste", "minecraft:conduit_power"]
            .iter()
            .filter_map(|name| self.amplifier(player, name))
            .max();
        let digger = Digger {
            haste,
            fatigue: self.amplifier(player, "minecraft:mining_fatigue"),
            efficiency: level(HOTBAR + player.held, "minecraft:efficiency"),
            submerged: self.eyes_in_water(player) && level(HEAD, "minecraft:aqua_affinity") == 0,
            on_ground: player.on_ground,
        };
        shared.mining.progress(held.map(|s| s.item), block, &digger)
    }

    pub(super) fn eyes_in_water(&self, player: &Player) -> bool {
        let [x, y, z] = player.position;
        let eyes = y + if player.lying() {
            player.eye_height()
        } else if player.sneaking {
            1.27
        } else {
            1.62
        };
        let cell = (x.floor() as i32, eyes.floor() as i32, z.floor() as i32);
        let water = |pos| {
            let fluid = Fluid::of(&self.shared.world.blocks, self.block(pos));
            fluid.filter(|f| !f.lava)
        };
        let Some(fluid) = water(cell) else {
            return false;
        };
        let full = water((cell.0, cell.1 + 1, cell.2)).is_some();
        let height = if full {
            1.0
        } else {
            f64::from(f32::from(fluid.amount) / 9.0)
        };
        eyes < f64::from(cell.1) + height
    }

    /// `ServerPlayerGameMode.destroyBlock` в выживании: блок уходит, инструмент изнашивается,
    /// добыча выпадает.
    fn break_block(&mut self, id: u64, pos: Pos, service: &ChunkService) {
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        if data.is_air_state(state) {
            return;
        }
        let above = self.block((pos.0, pos.1 + 1, pos.2));
        let below = self.block((pos.0, pos.1 - 1, pos.2));
        let name = data.reg.name(state);
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            let nbt = view.block_entity(pos);
            placement::disturb_tnt(data, view, pos, random);
            (placement::remove(data, view, pos, false, random), nbt)
        });
        let Some(((Some(_), nbt), edited)) = result else {
            return self.resend(id, pos);
        };
        if let Some(player) = self.players.get_mut(&id) {
            player.vitals.exhaust(0.005);
        }
        if placement::is_fire(data, state) {
            let event = play::level_event(FIRE_EXTINGUISHED, pos, 0);
            self.send_to_viewers(chunk_of_block(pos), &event, None);
        } else {
            let event = play::level_event(BLOCK_BROKEN, pos, i32::from(state));
            self.send_to_viewers(chunk_of_block(pos), &event, Some(id));
        }
        self.publish(edited);

        let Some(player) = self.players.get(&id) else {
            return;
        };
        let slot = HOTBAR + player.held;
        let held = player.inventory[slot].as_ref();
        let item = held.map(|s| s.item);
        let enchantments = held.map_or_else(Vec::new, |s| self.shared.loot.enchantments(s));
        let harvest = self.shared.mining.harvests(item, name);
        let silk = enchantments
            .iter()
            .any(|(e, _)| e == "minecraft:silk_touch");
        // сердце скрипуна отдает опыт и без подходящего инструмента, но только природное
        let natural = data.reg.property(state, "natural") == Some("true");
        let heart = name == "minecraft:creaking_heart" && natural;
        let wear = item.and_then(|item| self.shared.mining.damage(item));
        // `mineBlock`: инструмент идет в статистику, даже если блок ломается мгновенно
        if let (Some(item), Some(_)) = (item, wear) {
            self.count_stat(id, Kind::Used, item, 1);
        }
        // мгновенно ломаемое инструмент не портит
        if let Some(wear) = wear.filter(|_| self.shared.mining.block(name).0 != 0.0) {
            self.wear(id, slot, wear);
        }
        if harvest {
            let destroyed = Destroyed {
                pos,
                state,
                above,
                below,
                nbt,
            };
            self.drop_loot(vec![destroyed], Some(&Held { item, enchantments }));
            // `playerDestroy`: добытым считается только блок, что отдал бы добычу
            if let Ok(block) = self.shared.registries.id("block", name) {
                self.count_stat(id, Kind::Mined, block, 1);
            }
        }
        // из зараженного камня без шелкового касания вылезает чешуйница
        if !silk
            && name.starts_with("minecraft:infested_")
            && self.shared.rules.on(Rule::BlockDrops)
            && let Some(kind) = self.shared.kinds.find("minecraft:silverfish")
        {
            let (x, y, z) = pos;
            let at = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            self.spawn_mob(kind, at, false);
        }
        let reward = if heart {
            20 + self.random.next_int_bounded(5)
        } else if harvest {
            block_reward(name, silk, &mut self.random)
        } else {
            0
        };
        self.pop_experience(pos, reward);
    }

    /// Износ самой стопки; `true`, если одна вещь из нее сломалась. Сломанная последняя
    /// оставляет стопку пустой.
    pub(super) fn damage_stack(&mut self, stack: &mut Stack, amount: i32) -> bool {
        let shared = self.shared;
        let Some(durability) = shared.item_table.durability(stack) else {
            return false;
        };
        let unbreaking = shared.loot.enchantments(stack);
        let unbreaking = unbreaking
            .iter()
            .find(|e| e.0 == "minecraft:unbreaking")
            .map_or(0, |e| e.1);
        let random = &mut self.random;
        let lost = (0..amount)
            .filter(|_| {
                let kept = unbreaking as f32 / (unbreaking + 1) as f32;
                unbreaking == 0 || random.next_float() >= kept
            })
            .count() as i32;
        if lost == 0 {
            return false;
        }
        let damage = shared.item_table.damage(stack) + lost;
        let broke = damage >= durability;
        if broke {
            stack.count -= 1;
            if stack.count > 0 {
                shared.item_table.set_damage(stack, 0);
            }
        } else {
            shared.item_table.set_damage(stack, damage);
        }
        broke
    }

    /// `hurtAndBreak`: изнашивает вещь в ячейке, прочность зачарованием бережется.
    pub(super) fn wear(&mut self, id: u64, slot: usize, amount: i32) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.creative() {
            return;
        }
        let Some(mut stack) = player.inventory[slot].take() else {
            return;
        };
        let item = stack.item;
        let before = (stack.count, self.shared.item_table.damage(&stack));
        let broke = self.damage_stack(&mut stack, amount);
        let after = (stack.count, self.shared.item_table.damage(&stack));
        if let Some(player) = self.players.get_mut(&id) {
            player.inventory[slot] = (stack.count > 0).then_some(stack);
        }
        if before == after && !broke {
            return;
        }
        self.send_inventory(id);
        if broke {
            self.broke_in_hand(id, slot == OFFHAND);
            self.count_stat(id, Kind::Broken, item, 1);
        }
    }

    /// Все вокруг видят и слышат сломавшуюся в руке вещь.
    fn broke_in_hand(&self, id: u64, off_hand: bool) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let event = if off_hand {
            OFF_HAND_BROKE
        } else {
            MAIN_HAND_BROKE
        };
        let packet = play::entity_event(player.entity_id, event);
        player.out.packet(packet.clone());
        for watcher in &player.watchers {
            if let Some(other) = self.players.get(watcher) {
                other.out.packet(packet.clone());
            }
        }
    }

    /// Тратит одну вещь из ячейки; в творческом не тратится.
    pub(super) fn consume(&mut self, id: u64, slot: usize) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.creative() {
            return;
        }
        if let Some(stack) = player.inventory[slot].as_mut() {
            stack.count -= 1;
            if stack.count <= 0 {
                player.inventory[slot] = None;
            }
        }
        self.send_inventory(id);
    }
}
