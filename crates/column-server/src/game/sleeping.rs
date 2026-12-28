//! Кровати: сон, пропуск ночи и своя точка возрождения (`BedBlock.useWithoutItem`,
//! `ServerPlayer.startSleepInBed`, `SleepStatus`, `ServerLevel.tick`).

use column_protocol::clientbound::play::{self, EntityData};
use column_protocol::text::Text;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockView, flag};
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use crate::advancements::Event;
use super::actions::{HOTBAR, OFFHAND, chunk_of_block};

use super::containers::BLOCKS_SOURCE;
use super::health::Cause;
use super::survival::SPECTATOR;
use super::tnt::Boom;
use super::{Game, entities};
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Сколько тиков надо пролежать, чтобы ночь можно было пропустить.
const DEEP_SLEEP: u32 = 100;
/// После подъема счетчик досчитывает до этого и обнуляется.
const WOKEN: u32 = 110;
/// Снаружи темно, когда небесный свет убавлен хотя бы на столько.
const DARK: u8 = 4;
/// Высота лежащего над низом клетки кровати.
const LYING: f64 = 0.6875;
/// `ClientboundAnimatePacket`: встать с кровати.
const LEAVE_BED: u8 = 2;

/// Сон игрока: изголовье кровати и сколько тиков он в ней.
#[derive(Default)]
pub(super) struct Sleep {
    pub bed: Option<Pos>,
    pub counter: u32,
}

/// Своя точка возрождения (`ServerPlayer.RespawnConfig`): кровать или якорь.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Respawn {
    /// Номер измерения в [`Dimension::ALL`].
    pub dimension: usize,
    pub pos: Pos,
    pub yaw: f32,
    pub pitch: f32,
    pub forced: bool,
}

/// Сколько в мире тех, кто считается, и сколько из них лежит (`SleepStatus`).
#[derive(Default, Clone, Copy, PartialEq)]
pub(super) struct Sleepers {
    active: u32,
    sleeping: u32,
}

/// Взрыв кровати и якоря там, где они не работают.
fn bad_respawn(pos: Pos, flooded: Option<Pos>, decay: bool) -> Boom {
    Boom {
        center: [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5),
        radius: 5.0,
        fire: true,
        decay,
        cause: Cause::BadRespawn,
        flooded,
        harmless: false,
        spare_rails: false,
        gust: None,
        skull: None,
    }
}

impl Game<'_> {
    /// Темно ли настолько, что можно спать (`isDarkOutside`).
    pub(super) fn dark(&self) -> bool {
        let (rain, thunder) = self.weather.levels();
        let daytime = self.shared.world.blocks.daytime(self.day_time());
        daytime.sky_darken(rain, thunder) >= DARK
    }

    fn overlay(&self, id: u64, key: &str) {
        if let Some(player) = self.players.get(&id) {
            let text = Text::translate(key, Vec::new());
            player.out.packet(play::system_chat(&text, true));
        }
    }

    /// Щелчок по кровати главной рукой; `true`, если это кровать и предмет в руке не трогается.
    pub(super) fn use_bed(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        if player.sneaking && holding || player.game_mode == SPECTATOR || self.kind_at(pos) != "bed"
        {
            return false;
        }
        let data = &self.shared.world.blocks;
        let mut state = self.block(pos);
        let facing = placement::facing(data, state);
        let mut head = pos;
        if data.reg.property(state, "part") != Some("head") {
            head = placement::offset(pos, facing);
            let other = self.block(head);
            if data.reg.block_index_of(other) != data.reg.block_index_of(state) {
                return true;
            }
            state = other;
        }
        if self.dimension.index() != Dimension::OVERWORLD.index() {
            // ноги уберутся сами вслед за изголовьем
            self.remove_block(head, service);
            let decay = self.shared.rules.on(Rule::BlockExplosionDropDecay);
            self.explode(&bad_respawn(head, None, decay), service);
        } else if data.reg.property(state, "occupied") == Some("true") {
            self.overlay(id, "block.minecraft.bed.occupied");
        } else {
            self.lie_down(id, head, placement::facing(data, state), service);
        }
        true
    }

    /// Стоит ли якорь в воде: над ним вода или сбоку есть вода, которая потекла бы на его место.
    fn anchor_flooded(&self, pos: Pos) -> bool {
        let data = &self.shared.world.blocks;
        let water = |p: Pos| Fluid::of(data, self.block(p)).filter(|f| !f.lava);
        let flows = |p: Pos| {
            water(p)
                .is_some_and(|f| f.source || f.amount >= 2 && water((p.0, p.1 - 1, p.2)).is_none())
        };
        let sides = [(-1, 0), (1, 0), (0, -1), (0, 1)];
        sides
            .iter()
            .any(|&(dx, dz)| flows((pos.0 + dx, pos.1, pos.2 + dz)))
            || water((pos.0, pos.1 + 1, pos.2)).is_some()
    }

    fn remove_block(&mut self, pos: Pos, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::replace(data, view, pos, data.air, random);
        });
        if let Some((_, edited)) = result {
            self.publish(edited);
        }
    }

    pub(super) fn set_occupied(&mut self, head: Pos, occupied: bool, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let value = if occupied { "true" } else { "false" };
        let result = service.edit(chunk_of_block(head), |view| {
            let state = view.get(head.0, head.1, head.2);
            if let Some(next) = data.reg.with_property(state, "occupied", value) {
                placement::replace(data, view, head, next, random);
            }
        });
        if let Some((_, edited)) = result {
            self.publish(edited);
        }
    }

    /// `startSleepInBed`: проверки, точка возрождения и сам сон.
    fn lie_down(&mut self, id: u64, head: Pos, facing: Pos, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if player.sleep.bed.is_some() || !player.vitals.alive() {
            return;
        }
        let near = |bed: Pos| {
            let [x, y, z] = player.position;
            (x - (f64::from(bed.0) + 0.5)).abs() <= 3.0
                && (y - f64::from(bed.1)).abs() <= 2.0
                && (z - (f64::from(bed.2) + 0.5)).abs() <= 3.0
        };
        let foot = placement::offset(head, placement::opposite(facing));
        if !near(head) && !near(foot) {
            return self.overlay(id, "block.minecraft.bed.too_far_away");
        }
        let flags = &self.shared.world.blocks;
        let smothered =
            |p: Pos| flags.flags(self.block((p.0, p.1 + 1, p.2))) & flag::SUFFOCATING != 0;
        if smothered(head) || smothered(foot) {
            return self.overlay(id, "block.minecraft.bed.obstructed");
        }
        let (yaw, pitch) = (player.rotation.0, player.rotation.1.clamp(-90.0, 90.0));
        self.set_respawn(
            id,
            Respawn {
                dimension: self.dimension.index(),
                pos: head,
                yaw,
                pitch,
                forced: false,
            },
        );
        if !self.dark() {
            return self.overlay(id, "block.minecraft.bed.no_sleep");
        }
        let bed = [
            f64::from(head.0) + 0.5,
            f64::from(head.1),
            f64::from(head.2) + 0.5,
        ];
        let creative = self.players.get(&id).is_some_and(|p| p.creative());
        if !creative && self.monsters_near(bed) {
            return self.overlay(id, "block.minecraft.bed.not_safe");
        }
        self.drop_window(id);
        self.set_occupied(head, true, service);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.sleep = Sleep {
            bed: Some(head),
            counter: 0,
        };
        player.position = [
            f64::from(head.0) + 0.5,
            f64::from(head.1) + LYING,
            f64::from(head.2) + 0.5,
        ];
        player.sprinting = false;
        player.digging = Default::default();
        player.vitals.eating = None;
        player.vitals.fall = 0.0;
        self.tell_pose(id);
        self.reset_custom(id, "time_since_rest");
        self.award_custom(id, "sleep_in_bed", 1);
        self.achieve(id, Event::Slept);
    }

    fn set_respawn(&mut self, id: u64, respawn: Respawn) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let same = player
            .respawn
            .is_some_and(|r| (r.dimension, r.pos) == (respawn.dimension, respawn.pos));
        if !same {
            let text = Text::translate("block.minecraft.set_spawn", Vec::new());
            player.out.packet(play::system_chat(&text, false));
        }
        player.respawn = Some(respawn);
    }

    /// Поза и место сна самому игроку: зрители получают их с остальными отличиями.
    fn tell_pose(&self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let data = [
            EntityData::Pose(entities::pose(player)),
            EntityData::SleepingPos(player.sleep.bed),
        ];
        player
            .out
            .packet(play::set_entity_data(player.entity_id, &data));
    }

    /// `stopSleepInBed`: игрок встает с кровати. `forced` обнуляет счетчик сна сразу.
    pub(super) fn wake(&mut self, id: u64, forced: bool, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(head) = player.sleep.bed.take() else {
            return;
        };
        player.sleep.counter = if forced { 0 } else { DEEP_SLEEP };
        let leave = play::animate(player.entity_id, LEAVE_BED);
        player.out.packet(leave.clone());
        self.send_to_watchers(id, &leave);

        if self.kind_at(head) == "bed" {
            let data = &self.shared.world.blocks;
            let facing = placement::facing(data, self.block(head));
            self.set_occupied(head, false, service);
            let yaw = self.players.get(&id).map_or(0.0, |p| p.rotation.0);
            let found = service.edit(chunk_of_block(head), |view| {
                placement::bed_stand_up(data, view, head, facing, yaw)
            });
            let stand = found.and_then(|(stand, _)| stand).unwrap_or([
                f64::from(head.0) + 0.5,
                f64::from(head.1) + 1.0 + 0.1,
                f64::from(head.2) + 0.5,
            ]);
            if let Some(player) = self.players.get_mut(&id) {
                player.position = stand;
                player.rotation = (placement::look_yaw(stand, head), 0.0);
            }
        }
        self.tell_pose(id);
        if let Some(player) = self.players.get(&id) {
            let (position, rotation) = (player.position, player.rotation);
            self.teleport(id, position, rotation);
        }
    }

    /// Раз в тик: пропуск ночи, счетчики сна и тех, кому пора вставать.
    pub(super) fn tick_sleep(&mut self, service: &ChunkService) {
        let mut status = Sleepers::default();
        let mut deep = 0;
        for player in self.players.values() {
            if player.game_mode != SPECTATOR {
                status.active += 1;
                status.sleeping += u32::from(player.sleep.bed.is_some());
                deep += u32::from(player.sleep.bed.is_some() && player.sleep.counter >= DEEP_SLEEP);
            }
        }
        // `SleepStatus.sleepersNeeded`
        let percentage = self.shared.rules.get(Rule::SleepingPercentage);
        let needed = (status.active as f32 * percentage as f32 / 100.0)
            .ceil()
            .max(1.0) as u32;
        let asleep: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| p.sleep.bed.is_some())
            .map(|(&id, _)| id)
            .collect();
        let skip = self.dimension.index() == Dimension::OVERWORLD.index()
            && status.sleeping >= needed
            && deep >= needed;
        if skip {
            self.night_skipped = true;
            for &id in &asleep {
                self.wake(id, false, service);
            }
            status.sleeping = 0;
            self.sleepers = status;
            if self.shared.rules.on(Rule::AdvanceWeather) && self.weather.raining() {
                self.weather.reset();
            }
        } else if percentage <= 100 {
            self.announce_sleepers(status, needed);
        }

        let dark = self.dark();
        for id in asleep {
            let Some(head) = self.players.get(&id).and_then(|p| p.sleep.bed) else {
                continue;
            };
            if !dark {
                self.wake(id, false, service);
            } else if self.kind_at(head) != "bed" {
                self.wake(id, true, service);
            }
        }
        for player in self.players.values_mut() {
            let sleep = &mut player.sleep;
            if sleep.bed.is_some() {
                sleep.counter = (sleep.counter + 1).min(DEEP_SLEEP);
            } else if sleep.counter > 0 {
                sleep.counter = (sleep.counter + 1) % WOKEN;
            }
        }
    }

    /// `findRespawnAndUseSpawnBlock`: место у своей точки возрождения; `None`, если ее больше нет
    /// или встать там некуда. `use_charge` тратит заряд якоря.
    pub(super) fn find_respawn(
        &mut self,
        respawn: Respawn,
        use_charge: bool,
        service: &ChunkService,
    ) -> Option<([f64; 3], (f32, f32))> {
        let pos = respawn.pos;
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        let anchor = self.kind_at(pos) == "respawn_anchor";
        let bed = self.kind_at(pos) == "bed";
        let center = chunk_of_block(pos);
        let charges: u32 = data
            .reg
            .property(state, "charges")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let nether = self.dimension.index() == Dimension::NETHER.index();
        if anchor && nether && (respawn.forced || charges > 0) {
            let (stand, _) =
                service.edit(center, |view| placement::anchor_stand_up(data, view, pos))?;
            let stand = stand?;
            if !respawn.forced && use_charge {
                self.set_charges(pos, charges - 1, service);
            }
            return Some((stand, (placement::look_yaw(stand, pos), 0.0)));
        }
        if bed && self.dimension.index() == Dimension::OVERWORLD.index() {
            let facing = placement::facing(data, state);
            let (stand, _) = service.edit(center, |view| {
                placement::bed_stand_up(data, view, pos, facing, respawn.yaw)
            })?;
            return stand.map(|s| (s, (placement::look_yaw(s, pos), 0.0)));
        }
        // точка, заданная принудительно, держится и без блока
        let open = |p: Pos| {
            let state = self.block(p);
            let liquid = matches!(
                data.reg.name(state),
                "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
            );
            data.flags(state) & flag::SOLID == 0 && !liquid
        };
        (respawn.forced && open(pos) && open((pos.0, pos.1 + 1, pos.2))).then(|| {
            let stand = [
                f64::from(pos.0) + 0.5,
                f64::from(pos.1) + 0.1,
                f64::from(pos.2) + 0.5,
            ];
            (stand, (respawn.yaw, respawn.pitch))
        })
    }

    fn set_charges(&mut self, pos: Pos, charges: u32, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let value = charges.to_string();
        let result = service.edit(chunk_of_block(pos), |view| {
            let state = view.get(pos.0, pos.1, pos.2);
            if let Some(next) = data.reg.with_property(state, "charges", &value) {
                placement::replace(data, view, pos, next, random);
            }
        });
        if let Some((_, edited)) = result {
            self.publish(edited);
        }
    }

    /// Якорь возрождения (`RespawnAnchorBlock`): заряд светокамнем и точка возрождения; `true`,
    /// если щелчок достался якорю.
    pub(super) fn use_anchor(
        &mut self,
        id: u64,
        pos: Pos,
        hand: i32,
        service: &ChunkService,
    ) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        if player.sneaking && holding
            || player.game_mode == SPECTATOR
            || self.kind_at(pos) != "respawn_anchor"
        {
            return false;
        }
        let glowstone = self
            .shared
            .registries
            .id("item", "minecraft:glowstone")
            .ok();
        let holds = |slot: usize| {
            let item = player.inventory[slot].as_ref().map(|s| s.item);
            item.is_some() && item == glowstone
        };
        let slot = if hand == 0 {
            HOTBAR + player.held
        } else {
            OFFHAND
        };
        let (fuel, spare, creative) = (holds(slot), holds(OFFHAND), player.creative());
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let charges: u32 = data
            .reg
            .property(state, "charges")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if fuel && charges < 4 {
            self.set_charges(pos, charges + 1, service);
            if !creative {
                self.consume(id, slot);
                self.send_inventory(id);
            }
            self.block_sound(pos, "block.respawn_anchor.charge");
            return true;
        }
        // из второй руки светокамень зарядит следом; пустой якорь блоком не считается
        if hand != 0 || spare && charges < 4 || charges == 0 {
            return false;
        }
        if self.dimension.index() != Dimension::NETHER.index() {
            self.remove_block(pos, service);
            let flooded = self.anchor_flooded(pos).then_some(pos);
            let decay = self.shared.rules.on(Rule::BlockExplosionDropDecay);
            self.explode(&bad_respawn(pos, flooded, decay), service);
            return true;
        }
        let respawn = Respawn {
            dimension: self.dimension.index(),
            pos,
            yaw: 0.0,
            pitch: 0.0,
            forced: false,
        };
        let same = self.players.get(&id).and_then(|p| p.respawn);
        if same.is_none_or(|r| (r.dimension, r.pos) != (respawn.dimension, respawn.pos)) {
            self.set_respawn(id, respawn);
            self.block_sound(pos, "block.respawn_anchor.set_spawn");
        }
        true
    }

    /// Возродившийся у якоря слышит, как тот разрядился.
    pub(super) fn hear_anchor(&mut self, id: u64, pos: Pos) {
        if self.kind_at(pos) != "respawn_anchor" {
            return;
        }
        let name = "minecraft:block.respawn_anchor.deplete";
        let Ok(sound) = self.shared.registries.id("sound_event", name) else {
            return;
        };
        let at = [pos.0, pos.1, pos.2].map(f64::from);
        let seed = self.random.next_long();
        if let Some(player) = self.players.get(&id) {
            let packet = play::sound(sound, BLOCKS_SOURCE, at, 1.0, 1.0, seed);
            player.out.packet(packet);
        }
    }

    /// Сообщает, сколько человек спит, когда это число меняется.
    fn announce_sleepers(&mut self, status: Sleepers, needed: u32) {
        let before = std::mem::replace(&mut self.sleepers, status);
        if before == status || before.sleeping == 0 && status.sleeping == 0 {
            return;
        }
        let text = if status.sleeping >= needed {
            Text::translate("sleep.skipping_night", Vec::new())
        } else {
            let count = |n: u32| Text::literal(n.to_string());
            Text::translate(
                "sleep.players_sleeping",
                vec![count(status.sleeping), count(needed)],
            )
        };
        self.broadcast(&play::system_chat(&text, true));
    }
}
