//! Бой с драконом в Краю (`EnderDragonFight`): полоса босса, арена, пока рядом есть игроки,
//! первый дракон, подиум с порталом, врата и яйцо после победы. Состояние лежит в
//! `data/minecraft/ender_dragon_fight.dat` измерения, поля ванильные.

mod revival;

use std::collections::BTreeSet;

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::features::end::spikes_for_seed;
use column_worldgen::features::level::Heightmap;
use column_worldgen::nbt::Tag;
use column_worldgen::random::{LegacyRandom, Random};
use column_worldgen::service::ChunkService;

use super::dragon::{Dragon, HEAD, Harm, Phase, squared};
use super::{Game, hold, ticking, unhold};
use crate::placement::{self, Pos};

/// Имя записи сохраняемых данных.
pub(super) const RECORD: &str = "ender_dragon_fight";
/// Тиков между обновлениями списка игроков.
const PLAYER_SCAN: i32 = 20;
const CRYSTAL_SCAN: i32 = 100;
/// Столько тиков без вестей от дракона, и его заводят заново.
const LOST_AFTER: i32 = 1200;
/// Арена в чанках от центра.
const ARENA: i32 = 8;
const SPAWN_HEIGHT: f64 = 128.0;
/// Кто дальше, боя не видит.
const REACH: f64 = 192.0;
const GATEWAYS: i32 = 20;
const GATEWAY_HEIGHT: i32 = 75;
const GATEWAY_OPENED: i32 = 3000;
/// Сколько здоровья снимает смерть кристалла, что лечил дракона.
const CRYSTAL_WOUND: f32 = 10.0;

pub(super) struct Fight {
    needs_scan: bool,
    killed: bool,
    previously: bool,
    dragon: Option<u128>,
    /// Начало подиума.
    portal: Option<Pos>,
    /// Номера еще не открытых врат, следующие с конца.
    gateways: Vec<i32>,
    /// Идущее воскрешение.
    revival: Option<revival::Revival>,
    /// На подиум только что поставили кристалл.
    wanted: bool,
    /// Кристалл воскрешения только что разбили.
    broken: bool,
    seed: i64,
    crystals: i32,
    unseen: i32,
    crystal_clock: i32,
    player_clock: i32,
    /// Кто в пределах боя.
    viewers: BTreeSet<u64>,
    /// У кого из них сейчас полоса.
    shown: BTreeSet<u64>,
    bar: u128,
    progress: f32,
    holding: bool,
}

/// UUID в записи: четыре числа.
pub(crate) fn uuid_of(tag: &Tag) -> Option<u128> {
    match tag {
        Tag::IntArray(words) if words.len() == 4 => Some(
            words
                .iter()
                .fold(0, |all, &word| all << 32 | u128::from(word as u32)),
        ),
        _ => None,
    }
}

pub(crate) fn uuid_tag(uuid: u128) -> Tag {
    let words = [96, 64, 32, 0].map(|shift| (uuid >> shift) as i32);
    Tag::IntArray(words.to_vec())
}

fn flag(record: Option<&Tag>, name: &str, default: bool) -> bool {
    record
        .and_then(|r| r.get(name))
        .and_then(Tag::as_int)
        .map_or(default, |v| v != 0)
}

impl Fight {
    pub(super) fn load(record: Option<&Tag>, seed: i64, bar: u128) -> Self {
        let dragon = record.and_then(|r| r.get("dragon_uuid")).and_then(uuid_of);
        let portal = match record.and_then(|r| r.get("exit_portal_location")) {
            Some(Tag::IntArray(at)) if at.len() == 3 => Some((at[0], at[1], at[2])),
            _ => None,
        };
        let mut gateways: Vec<i32> = record
            .and_then(|r| r.get("gateways"))
            .and_then(Tag::as_list)
            .map_or_else(Vec::new, |list| {
                list.iter().filter_map(Tag::as_int).collect()
            });
        if gateways.is_empty() {
            gateways = (0..GATEWAYS).collect();
            let mut random = LegacyRandom::new(seed);
            for i in (2..=gateways.len()).rev() {
                let other = random.next_int_bounded(i as i32) as usize;
                gateways.swap(i - 1, other);
            }
        }
        Self {
            needs_scan: flag(record, "needs_state_scanning", true),
            killed: flag(record, "dragon_killed", false),
            previously: flag(record, "previously_killed", false),
            dragon,
            portal,
            gateways,
            revival: record.and_then(revival::Revival::load),
            wanted: false,
            broken: false,
            seed,
            crystals: 0,
            unseen: 0,
            crystal_clock: 0,
            player_clock: PLAYER_SCAN,
            viewers: BTreeSet::new(),
            shown: BTreeSet::new(),
            bar,
            progress: 1.0,
            holding: false,
        }
    }

    pub(super) fn save(&self) -> Tag {
        let byte = |v: bool| Tag::Byte(i8::from(v));
        let mut fields = vec![
            ("needs_state_scanning".to_string(), byte(self.needs_scan)),
            ("dragon_killed".to_string(), byte(self.killed)),
            ("previously_killed".to_string(), byte(self.previously)),
        ];
        if let Some(uuid) = self.dragon {
            fields.push(("dragon_uuid".to_string(), uuid_tag(uuid)));
        }
        if let Some((x, y, z)) = self.portal {
            let at = Tag::IntArray(vec![x, y, z]);
            fields.push(("exit_portal_location".to_string(), at));
        }
        if !self.gateways.is_empty() {
            let list = self.gateways.iter().map(|&g| Tag::Int(g)).collect();
            fields.push(("gateways".to_string(), Tag::List(list)));
        }
        let time = revival::Revival::time(self.revival.as_ref());
        fields.push(("respawn_time".to_string(), Tag::Int(time)));
        if let Some(revival) = &self.revival {
            revival.save(&mut fields);
        }
        Tag::Compound(fields)
    }

    fn name() -> Text {
        Text::translate("entity.minecraft.ender_dragon", Vec::new())
    }
}

impl Game<'_> {
    pub(super) fn tick_fight(&mut self, service: &ChunkService) {
        let Some(mut fight) = self.fight.take() else {
            return;
        };
        fight.player_clock += 1;
        if fight.player_clock >= PLAYER_SCAN {
            fight.player_clock = 0;
            fight.viewers = self
                .players
                .iter()
                .filter(|(_, p)| {
                    p.vitals.alive()
                        && squared(p.position, [0.0, SPAWN_HEIGHT, 0.0]) <= REACH * REACH
                })
                .map(|(&id, _)| id)
                .collect();
        }
        self.show_bar(&mut fight);
        if fight.viewers.is_empty() {
            self.hold_arena(&mut fight, false);
            self.fight = Some(fight);
            return;
        }
        self.hold_arena(&mut fight, true);
        if !self.arena_loaded() {
            self.fight = Some(fight);
            return;
        }
        if fight.needs_scan {
            self.scan_arena(&mut fight, service);
            fight.needs_scan = false;
        }
        if std::mem::take(&mut fight.broken) && fight.revival.is_some() {
            self.abort_revival(&mut fight, service);
        }
        if std::mem::take(&mut fight.wanted) {
            self.try_revival(&mut fight, service);
        }
        self.tick_revival(&mut fight, service);
        if !fight.killed {
            fight.unseen += 1;
            if fight.dragon.is_none() || fight.unseen >= LOST_AFTER {
                self.find_or_make_dragon(&mut fight);
                fight.unseen = 0;
            }
            fight.crystal_clock += 1;
            if fight.crystal_clock >= CRYSTAL_SCAN {
                self.count_crystals(&mut fight);
            }
        }
        self.fight = Some(fight);
    }

    fn show_bar(&mut self, fight: &mut Fight) {
        let wanted: BTreeSet<u64> = if fight.killed {
            BTreeSet::new()
        } else {
            fight.viewers.clone()
        };
        for id in fight.shown.difference(&wanted) {
            if let Some(player) = self.players.get(id) {
                player.out.packet(play::boss_remove(fight.bar));
            }
        }
        for id in wanted.difference(&fight.shown) {
            if let Some(player) = self.players.get(id) {
                let packet = play::boss_add(fight.bar, &Fight::name(), fight.progress);
                player.out.packet(packet);
            }
        }
        fight.shown = wanted;
    }

    /// Игрок уходит из измерения или с сервера: полоса гаснет.
    pub(super) fn leave_fight(&mut self, id: u64) {
        let Some(fight) = &mut self.fight else {
            return;
        };
        fight.viewers.remove(&id);
        if fight.shown.remove(&id)
            && let Some(player) = self.players.get(&id)
        {
            player.out.packet(play::boss_remove(fight.bar));
        }
    }

    /// Пока в бою есть игроки, арена не выгружается.
    fn hold_arena(&mut self, fight: &mut Fight, wanted: bool) {
        if fight.holding == wanted {
            return;
        }
        fight.holding = wanted;
        for x in -ARENA..=ARENA {
            for z in -ARENA..=ARENA {
                if wanted {
                    hold(&mut self.slots, &mut self.dirty, (x, z));
                } else {
                    unhold(&mut self.slots, &mut self.dirty, (x, z));
                }
            }
        }
    }

    /// Ваниль проверяет один дальний ряд арены и середину.
    fn arena_loaded(&self) -> bool {
        (-ARENA..=ARENA).all(|x| ticking(&self.slots, (x, ARENA)))
            && (-1..=1).all(|x| (-1..=1).all(|z| ticking(&self.slots, (x, z))))
    }

    /// Открытый портал подиума лежит в двух клетках от его середины.
    fn has_open_podium(&self) -> bool {
        let data = &self.shared.world.blocks;
        let top = self.podium_top(Heightmap::MotionBlocking, 1, 0);
        (self.dimension.vert.min_y..=top + 1)
            .rev()
            .any(|y| placement::is_end_portal(data, self.block((1, y, 0))))
    }

    /// Есть ли уже подиум: столб из бедрока посередине.
    fn has_podium(&self) -> bool {
        let data = &self.shared.world.blocks;
        let bedrock = data.reg.default_state("minecraft:bedrock");
        let top = self.podium_top(Heightmap::MotionBlocking, 0, 0);
        let mut run = 0;
        (self.dimension.vert.min_y..=top).rev().any(|y| {
            run = if Some(self.block((0, y, 0))) == bedrock {
                run + 1
            } else {
                0
            };
            run >= 4
        })
    }

    /// Первый взгляд на мир без записи о бое (`scanState`).
    fn scan_arena(&mut self, fight: &mut Fight, service: &ChunkService) {
        let open = self.has_open_podium();
        fight.previously = open;
        if !open && !self.has_podium() {
            self.build_podium(fight, false, service);
        }
        match self.dragons.iter().next() {
            None => fight.killed = true,
            Some((&entity, dragon)) => {
                fight.dragon = Some(dragon.uuid);
                fight.killed = false;
                if !open {
                    self.discard_dragon(entity);
                    fight.dragon = None;
                }
            }
        }
        if !fight.previously && fight.killed {
            fight.killed = false;
        }
    }

    fn find_or_make_dragon(&mut self, fight: &mut Fight) {
        if let Some(dragon) = self.dragons.values().next() {
            fight.dragon = Some(dragon.uuid);
            return;
        }
        let uuid = self.new_uuid();
        let yaw = self.random.next_float() * 360.0;
        let dragon = Dragon::new(uuid, [0.0, SPAWN_HEIGHT, 0.0], yaw, Phase::Holding);
        self.add_dragon(dragon);
        fight.dragon = Some(uuid);
    }

    /// Кристаллы на вершинах шипов (`updateCrystalCount`).
    fn count_crystals(&mut self, fight: &mut Fight) {
        fight.crystal_clock = 0;
        fight.crystals = 0;
        let floor = f64::from(self.dimension.vert.min_y);
        for spike in spikes_for_seed(fight.seed) {
            let (x, z, r) = (spike.center_x, spike.center_z, spike.radius);
            let low = [f64::from(x - r), floor, f64::from(z - r)];
            let high = [f64::from(x + r), 2000.0, f64::from(z + r)];
            fight.crystals += self.crystals_around(low, high).len() as i32;
        }
    }

    pub(super) fn fight_crystals(&self) -> i32 {
        self.fight.as_ref().map_or(0, |f| f.crystals)
    }

    /// Убил ли кто-нибудь дракона раньше: от этого зависит опыт.
    pub(super) fn fight_previously_killed(&self) -> Option<bool> {
        self.fight.as_ref().map(|f| f.previously)
    }

    /// Дракон боя жив и сообщает о себе (`updateDragon`).
    pub(super) fn fight_progress(&mut self, dragon: &Dragon) {
        let Some(fight) = &mut self.fight else {
            return;
        };
        if fight.dragon != Some(dragon.uuid) {
            return;
        }
        fight.unseen = 0;
        let progress = dragon.portion();
        if fight.progress != progress {
            fight.progress = progress;
            for id in &fight.shown {
                if let Some(player) = self.players.get(id) {
                    player.out.packet(play::boss_progress(fight.bar, progress));
                }
            }
        }
    }

    /// Победа: открытый портал, новые врата, в первый раз еще и яйцо (`setDragonKilled`).
    pub(super) fn dragon_killed(&mut self, uuid: u128, service: &ChunkService) {
        let Some(mut fight) = self.fight.take() else {
            return;
        };
        if fight.dragon == Some(uuid) {
            fight.progress = 0.0;
            fight.killed = true;
            self.show_bar(&mut fight);
            self.build_podium(&mut fight, true, service);
            self.open_gateway(&mut fight, service);
            if !fight.previously {
                let top = self.podium_top(Heightmap::MotionBlocking, 0, 0);
                self.place_egg((0, top, 0), service);
            }
            fight.previously = true;
        }
        self.fight = Some(fight);
    }

    /// `spawnExitPortal`: место подиума запоминается с первого раза.
    fn build_podium(&mut self, fight: &mut Fight, open: bool, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let origin = *fight.portal.get_or_insert_with(|| {
            let bedrock = data.reg.default_state("minecraft:bedrock");
            let top = self.podium_top(Heightmap::MotionBlockingNoLeaves, 0, 0);
            let mut y = top - 1;
            while Some(self.block((0, y, 0))) == bedrock && y > 63 {
                y -= 1;
            }
            (0, y.max(self.dimension.vert.min_y + 1), 0)
        });
        let random = &mut self.random;
        let result = service.edit((0, 0), |view| {
            placement::podium(data, view, origin, open, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    fn open_gateway(&mut self, fight: &mut Fight, service: &ChunkService) {
        let Some(number) = fight.gateways.pop() else {
            return;
        };
        let pi = std::f64::consts::PI;
        let angle = 2.0 * (-pi + (pi / 20.0) * f64::from(number));
        let at = (
            (96.0 * angle.cos()).floor() as i32,
            GATEWAY_HEIGHT,
            (96.0 * angle.sin()).floor() as i32,
        );
        let event = play::level_event(GATEWAY_OPENED, at, 0);
        self.send_to_viewers((at.0 >> 4, at.2 >> 4), &event, None);
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit((at.0 >> 4, at.2 >> 4), |view| {
            placement::gateway(data, view, at, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    fn place_egg(&mut self, at: Pos, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let Some(egg) = data.reg.default_state("minecraft:dragon_egg") else {
            return;
        };
        let random = &mut self.random;
        let result = service.edit((0, 0), |view| {
            placement::replace(data, view, at, egg, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Поставленный кристалл может начать воскрешение.
    pub(super) fn crystal_placed(&mut self) {
        if let Some(fight) = &mut self.fight {
            fight.wanted = true;
        }
    }

    /// Кристалл разбит: пересчет, а дракон, которого он лечил, получает урон и злится. Кристалл
    /// воскрешения обрывает его.
    pub(super) fn crystal_destroyed(
        &mut self,
        crystal: i32,
        uuid: u128,
        at: [f64; 3],
        player: Option<u64>,
    ) {
        let Some(mut fight) = self.fight.take() else {
            return;
        };
        if fight.revival.as_ref().is_some_and(|r| r.holds(uuid)) {
            fight.broken = true;
            self.fight = Some(fight);
            return;
        }
        self.count_crystals(&mut fight);
        let dragon = self
            .dragons
            .iter()
            .find(|(_, d)| Some(d.uuid) == fight.dragon)
            .map(|(&id, _)| id);
        self.fight = Some(fight);
        let Some(id) = dragon else {
            return;
        };
        let player = player.filter(|&p| self.prey(p).is_some()).or_else(|| {
            self.players
                .keys()
                .filter_map(|&p| Some((p, squared(self.prey(p)?, at))))
                .filter(|&(_, far)| far <= 64.0 * 64.0)
                .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
                .map(|(p, _)| p)
        });
        let Some(mut dragon) = self.dragons.remove(&id) else {
            return;
        };
        if dragon.heals_from(crystal) {
            self.wound_dragon(id, &mut dragon, HEAD, CRYSTAL_WOUND, Harm::Explosion, None);
        }
        if dragon.phase == Phase::Holding
            && let Some(player) = player
        {
            self.dragon_strafes(&mut dragon, player);
        }
        self.dragons.insert(id, dragon);
    }

    /// Запись боя уходит в файл вместе с миром.
    pub(super) fn save_fight(&self) {
        let (Some(fight), Some(saved)) = (&self.fight, self.saved) else {
            return;
        };
        if let Err(e) = saved
            .dir
            .save_dimension_data(self.dimension, RECORD, fight.save())
        {
            eprintln!("{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fight_record_survives_a_round_trip() {
        let mut fight = Fight::load(None, 12345, 1);
        fight.dragon = Some(0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210);
        fight.portal = Some((0, 63, 0));
        fight.previously = true;
        fight.gateways.pop();
        let again = Fight::load(Some(&fight.save()), 12345, 2);
        assert_eq!(again.save(), fight.save());
        assert_eq!(again.gateways.len(), 19);
        assert_eq!(again.dragon, fight.dragon);
    }
}
