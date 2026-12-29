//! Набеги: дурное знамение в деревне, волны разбойников с полосой и награда защитнику.
//! Здесь же досаждатели заклинателя и его клыки. Набег живет в памяти и не переживает перезапуск.

use std::collections::BTreeSet;

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Game, Mob, Wish, cell, facing, squared, turn};
use crate::effects::Instance;
use crate::game::health::Cause;
use crate::mobs::Kind;

const EVOKER: &str = "minecraft:evoker";
pub(super) const VEX: &str = "minecraft:vex";
pub(super) const PILLAGER: &str = "minecraft:pillager";
pub(super) const VINDICATOR: &str = "minecraft:vindicator";
const RAVAGER: &str = "minecraft:ravager";
/// Кто приходит набегом и сколько их в каждой волне (`RaiderType`).
const WAVES: [(&str, [i32; 8]); 5] = [
    (VINDICATOR, [0, 0, 2, 0, 1, 4, 2, 5]),
    (EVOKER, [0, 0, 0, 0, 0, 1, 1, 2]),
    (PILLAGER, [0, 4, 3, 3, 4, 4, 4, 2]),
    ("minecraft:witch", [0, 0, 0, 0, 3, 0, 0, 1]),
    (RAVAGER, [0, 0, 0, 1, 0, 1, 0, 2]),
];
/// Отдых перед волной, срок набега и сколько длится празднование.
const PAUSE: i32 = 300;
const TIMEOUT: i64 = 48_000;
const CHEER: i32 = 600;
/// Сколько идет предзнаменование и награда.
const OMEN: i32 = 600;
const HERO: i32 = 48_000;
/// Докуда видна полоса и где кончается набег.
const SIGHT: f64 = 96.0;
/// Где ищут жителей, чтобы счесть место деревней.
const VILLAGE: f64 = 64.0;
/// Полоса: красная, десять делений.
const RED: i32 = 2;
const NOTCHED: i32 = 2;
/// `SoundSource.NEUTRAL`.
const NEUTRAL: i32 = 6;
/// Клыки кусают на этом тике и пропадают.
const BITE: i32 = 8;
const GONE: i32 = 22;

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Ongoing,
    Victory,
    Loss,
}

pub(in crate::game) struct Raid {
    center: [f64; 3],
    /// Ступень предзнаменования, от нее добавочная волна и сила награды.
    omen: i32,
    groups: i32,
    spawned: i32,
    pause: i32,
    age: i64,
    after: i32,
    status: Status,
    raiders: Vec<i32>,
    total: f32,
    heroes: BTreeSet<u64>,
    bar: u128,
    shown: BTreeSet<u64>,
}

/// Торчащие из земли клыки заклинателя.
pub(in crate::game) struct Fang {
    id: i32,
    position: [f64; 3],
    age: i32,
}

#[derive(Default)]
pub(in crate::game) struct Raids {
    list: Vec<Raid>,
    fangs: Vec<Fang>,
    /// Где игрок получил предзнаменование.
    omens: Vec<(u64, [f64; 3])>,
    /// Сколько тиков до следующей попытки выпустить дозор.
    pub(super) patrol: i32,
}

/// Из тех ли это, кто ходит набегом.
fn marauder(name: &str) -> bool {
    name == VEX || WAVES.iter().any(|w| w.0 == name)
}

impl Game<'_> {
    pub(in crate::game) fn tick_raids(&mut self, service: &ChunkService) {
        self.tick_fangs(service);
        self.watch_omens();
        let mut raids = std::mem::take(&mut self.raids.list);
        raids.retain_mut(|raid| self.tick_raid(raid));
        self.raids.list.append(&mut raids);
    }

    /// Есть ли рядом жители: так деревня отличается от пустого места.
    pub(super) fn village_at(&self, around: [f64; 3]) -> Option<[f64; 3]> {
        let low = around.map(|v| v - VILLAGE);
        let high = around.map(|v| v + VILLAGE);
        self.mobs_around(low, high)
            .into_iter()
            .filter_map(|id| {
                let mob = self.mobs.get(&id).filter(|m| m.alive())?;
                mob.villager
                    .as_ref()
                    .is_some_and(|v| !v.trader())
                    .then_some(mob.position)
            })
            .min_by(|a, b| squared(*a, around).total_cmp(&squared(*b, around)))
    }

    /// Дурное знамение в деревне становится предзнаменованием набега, а оно набегом.
    fn watch_omens(&mut self) {
        let effects = &self.shared.effects;
        let (Some(bad), Some(raid)) = (
            effects.id("minecraft:bad_omen"),
            effects.id("minecraft:raid_omen"),
        ) else {
            return;
        };
        if self.shared.difficulty() == 0 {
            return;
        }
        let mut struck = Vec::new();
        let mut due = Vec::new();
        for (&id, player) in &self.players {
            if player.game_mode == crate::game::survival::SPECTATOR {
                continue;
            }
            for effect in &player.vitals.effects {
                if effect.effect == bad && (self.game_time + id as i64) % 20 == 0 {
                    struck.push((id, effect.amplifier, player.position));
                } else if effect.effect == raid && effect.duration <= 1 {
                    due.push((id, effect.amplifier));
                }
            }
        }
        for (id, amplifier, at) in struck {
            if self.village_at(at).is_none() {
                continue;
            }
            self.remove_effect(id, bad);
            self.add_effect(id, Instance::new(raid, OMEN, amplifier));
            self.raids.omens.retain(|o| o.0 != id);
            self.raids.omens.push((id, at));
        }
        for (id, amplifier) in due {
            self.remove_effect(id, raid);
            let Some(index) = self.raids.omens.iter().position(|o| o.0 == id) else {
                continue;
            };
            let (_, at) = self.raids.omens.swap_remove(index);
            self.start_raid(id, at, amplifier);
        }
    }

    /// `createOrExtendRaid`: новый набег или следующая ступень уже идущего.
    fn start_raid(&mut self, player: u64, at: [f64; 3], amplifier: i32) {
        let Some(center) = self.village_at(at) else {
            return;
        };
        let near = |r: &Raid| r.status == Status::Ongoing && squared(r.center, at) < SIGHT * SIGHT;
        if let Some(raid) = self.raids.list.iter_mut().find(|r| near(r)) {
            raid.omen = (raid.omen + amplifier + 1).min(5);
            return;
        }
        let groups = match self.shared.difficulty() {
            1 => 3,
            2 => 5,
            _ => 7,
        };
        let bar = self.new_uuid();
        self.raids.list.push(Raid {
            center,
            omen: (amplifier + 1).clamp(1, 5),
            groups,
            spawned: 0,
            pause: PAUSE,
            age: 0,
            after: 0,
            status: Status::Ongoing,
            raiders: Vec::new(),
            total: 0.0,
            heroes: BTreeSet::new(),
            bar,
            shown: BTreeSet::new(),
        });
        self.award_custom(player, "raid_trigger", 1);
    }

    /// `false`, когда от набега ничего не осталось.
    fn tick_raid(&mut self, raid: &mut Raid) -> bool {
        if raid.status != Status::Ongoing {
            raid.after += 1;
            if raid.after >= CHEER {
                self.hide_bar(raid);
                return false;
            }
            return true;
        }
        raid.age += 1;
        if self.shared.difficulty() == 0 || raid.age >= TIMEOUT {
            self.hide_bar(raid);
            return false;
        }
        // набег замирает, пока деревня не загружена
        if self
            .surface(cell(raid.center).0, cell(raid.center).2)
            .is_none()
        {
            return true;
        }
        raid.raiders
            .retain(|id| self.mobs.get(id).is_some_and(|m| m.alive()));
        let second = raid.age % 20 == 0;
        if second {
            if self.village_at(raid.center).is_none() {
                if raid.spawned == 0 {
                    self.hide_bar(raid);
                    return false;
                }
                raid.status = Status::Loss;
                self.herald(raid, "event.minecraft.raid.defeat.full", None);
                return true;
            }
            self.gather(raid);
            self.march(raid);
        }
        let bonus = raid.omen > 1;
        let last = raid.groups + i32::from(bonus);
        if raid.raiders.is_empty() && raid.spawned < last {
            if raid.pause == 0 && raid.spawned > 0 {
                raid.pause = PAUSE;
                self.herald(raid, "event.minecraft.raid", None);
            }
            if raid.pause > 0 {
                raid.pause -= 1;
                if raid.pause % 10 == 0 {
                    let progress = (PAUSE - raid.pause) as f32 / PAUSE as f32;
                    self.progress(raid, progress);
                }
                if raid.pause == 0 {
                    self.send_wave(raid);
                }
            }
        } else if raid.raiders.is_empty() {
            // все волны отбиты
            raid.after += 1;
            if raid.after >= 40 {
                self.triumph(raid);
            }
        } else if second {
            let health: f32 = raid
                .raiders
                .iter()
                .filter_map(|id| self.mobs.get(id))
                .map(|m| m.health)
                .sum();
            self.progress(raid, (health / raid.total.max(1.0)).clamp(0.0, 1.0));
            let left = raid.raiders.len();
            let key = "event.minecraft.raid";
            if left <= 2 {
                let key = "event.minecraft.raid.raiders_remaining";
                self.herald(raid, key, Some(left as i32));
            } else {
                self.herald(raid, key, None);
            }
        }
        true
    }

    fn triumph(&mut self, raid: &mut Raid) {
        raid.status = Status::Victory;
        raid.after = 0;
        self.progress(raid, 0.0);
        self.herald(raid, "event.minecraft.raid.victory.full", None);
        let Some(hero) = self.shared.effects.id("minecraft:hero_of_the_village") else {
            return;
        };
        for player in std::mem::take(&mut raid.heroes) {
            let mut effect = Instance::new(hero, HERO, raid.omen - 1);
            effect.visible = false;
            if self.add_effect(player, effect) {
                self.award_custom(player, "raid_win", 1);
            }
        }
    }

    /// Кто видит полосу: все в пределах набега.
    fn gather(&mut self, raid: &mut Raid) {
        let near: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| squared(p.position, raid.center) < SIGHT * SIGHT)
            .map(|(&id, _)| id)
            .collect();
        let name = Text::translate("event.minecraft.raid", Vec::new()).tag();
        for (&id, player) in &self.players {
            let (now, before) = (near.contains(&id), raid.shown.contains(&id));
            if now && !before {
                player
                    .out
                    .packet(play::boss_bar(raid.bar, &name, 0.0, RED, NOTCHED, 0));
            } else if !now && before {
                player.out.packet(play::boss_remove(raid.bar));
            }
        }
        raid.shown = near;
    }

    fn progress(&self, raid: &Raid, progress: f32) {
        let packet = play::boss_progress(raid.bar, progress);
        for id in &raid.shown {
            if let Some(player) = self.players.get(id) {
                player.out.packet(packet.clone());
            }
        }
    }

    fn herald(&self, raid: &Raid, key: &str, count: Option<i32>) {
        let with = count
            .map(|n| Text::literal(n.to_string()))
            .into_iter()
            .collect();
        let packet = play::boss_name(raid.bar, &Text::translate(key.to_string(), with).tag());
        for id in &raid.shown {
            if let Some(player) = self.players.get(id) {
                player.out.packet(packet.clone());
            }
        }
    }

    fn hide_bar(&self, raid: &Raid) {
        for id in &raid.shown {
            if let Some(player) = self.players.get(id) {
                player.out.packet(play::boss_remove(raid.bar));
            }
        }
    }

    /// Разбойники без цели идут к деревне.
    fn march(&mut self, raid: &Raid) {
        for id in &raid.raiders {
            if let Some(mob) = self.mobs.get_mut(id) {
                mob.brain.march = Some(raid.center);
            }
        }
    }

    /// Место для волны: по кругу вокруг деревни, чем меньше отдыха осталось, тем ближе.
    fn muster(&mut self, center: [f64; 3], kind: usize) -> Option<[f64; 3]> {
        let look = self.shared.kinds.get(kind);
        let start = self.random.next_float() * std::f32::consts::TAU;
        for reach in [3.0, 2.0, 1.0, 0.5, 0.25, 0.125] {
            for i in 0..16 {
                let angle = f64::from(start) + std::f64::consts::PI * f64::from(i) / 8.0;
                let x = (center[0] + angle.cos() * 32.0 * reach).floor() as i32;
                let z = (center[2] + angle.sin() * 32.0 * reach).floor() as i32;
                let Some(y) = self.surface(x, z) else {
                    continue;
                };
                let at = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
                if (at[1] - center[1]).abs() <= 96.0
                    && self.solid_at([at[0], at[1] - 0.5, at[2]])
                    && self.room_for(look.width, look.height, at)
                {
                    return Some(at);
                }
            }
        }
        None
    }

    fn send_wave(&mut self, raid: &mut Raid) {
        let shared = self.shared;
        let number = raid.spawned + 1;
        let bonus = number > raid.groups;
        let Some(largest) = shared.kinds.find(RAVAGER) else {
            return;
        };
        let Some(at) = self.muster(raid.center, largest) else {
            // подходящего места нет: попробует снова чуть позже
            raid.pause = 20;
            return;
        };
        let difficulty = shared.difficulty();
        let column = if bonus { raid.groups } else { number } as usize;
        raid.total = 0.0;
        for (name, waves) in WAVES {
            let extra = match name {
                VINDICATOR | PILLAGER => match difficulty {
                    1 => self.random.next_int_bounded(2),
                    2 => self.random.next_int_bounded(2),
                    _ => self.random.next_int_bounded(3),
                },
                "minecraft:witch" if difficulty > 1 && number > 2 && number != 4 => {
                    self.random.next_int_bounded(2)
                }
                RAVAGER if difficulty > 1 && bonus => self.random.next_int_bounded(2),
                _ => 0,
            };
            let Some(kind) = shared.kinds.find(name) else {
                continue;
            };
            for _ in 0..waves[column.min(7)] + extra {
                let id = self.spawn_mob(kind, at, true);
                if let Some(mob) = self.mobs.get_mut(&id) {
                    mob.raider = true;
                    mob.brain.march = Some(raid.center);
                    raid.total += mob.health;
                    raid.raiders.push(id);
                }
            }
        }
        raid.spawned = number;
        self.gather(raid);
        self.progress(raid, 1.0);
        for id in &raid.shown {
            if let Some(player) = self.players.get(id) {
                // рог слышен со стороны, откуда идут
                let from = player.position;
                let (dx, dz) = (at[0] - from[0], at[2] - from[2]);
                let far = dx.hypot(dz).max(1.0e-5);
                let toward = [
                    from[0] + 13.0 / far * dx,
                    from[1],
                    from[2] + 13.0 / far * dz,
                ];
                self.sound_to(*id, toward, "minecraft:event.raid.horn", 64.0);
            }
        }
    }

    /// Убивший участника набега становится его защитником.
    pub(super) fn raider_fell(&mut self, at: [f64; 3], killer: Option<u64>) {
        let Some(killer) = killer else {
            return;
        };
        if let Some(raid) = self
            .raids
            .list
            .iter_mut()
            .find(|r| squared(r.center, at) < SIGHT * SIGHT * 2.0)
        {
            raid.heroes.insert(killer);
        }
    }

    /// Ближайший житель в пределах взгляда разбойника.
    pub(super) fn victim_near(&mut self, mob: &Mob, kind: &Kind) -> Option<i32> {
        if !marauder(&kind.name) && !super::undead::zombie(&kind.name) {
            return None;
        }
        let low = mob.position.map(|v| v - 16.0);
        let high = mob.position.map(|v| v + 16.0);
        let eyes = mob.eyes(kind);
        self.mobs_around(low, high).into_iter().find(|other| {
            self.mobs.get(other).is_some_and(|m| {
                let look = self.shared.kinds.get(m.kind);
                m.alive() && m.villager.is_some() && self.sees(eyes, m.eyes(look))
            })
        })
    }

    /// Заклинатель вместо удара колдует: то зовет досаждателей, то пускает клыки.
    pub(super) fn evoke(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Option<Wish> {
        let target = mob.brain.target?;
        let at = self.prey(target)?;
        let (yaw, pitch) = facing(mob.eyes(kind), at);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.yaw = turn(mob.yaw, yaw, 30.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        let distance = squared(at, mob.position);
        if distance > 16.0 * 16.0 {
            return None;
        }
        mob.brain.cast += 1;
        let beat = mob.brain.cast;
        if beat % 340 == 60 {
            self.summon_vexes(id, mob);
        } else if beat % 100 == 30 {
            self.sound_at(
                mob.position,
                "minecraft:entity.evoker.prepare_attack",
                1.0,
                1.0,
                None,
            );
        } else if beat % 100 == 50 {
            // дорожка клыков от заклинателя к цели
            let (dx, dz) = (at[0] - mob.position[0], at[2] - mob.position[2]);
            let far = dx.hypot(dz).max(1.0e-5);
            for i in 1..=16 {
                let step = 1.25 * f64::from(i);
                if step > far + 2.0 {
                    break;
                }
                let spot = [
                    mob.position[0] + dx / far * step,
                    at[1],
                    mob.position[2] + dz / far * step,
                ];
                self.raise_fang(spot);
            }
        }
        // держится на расстоянии
        (distance < 8.0 * 8.0 && mob.brain.cast % 40 < 20).then(|| self.back_away(mob, kind, at))
    }

    fn summon_vexes(&mut self, id: i32, mob: &Mob) {
        let Some(vex) = self.shared.kinds.find(VEX) else {
            return;
        };
        let low = mob.position.map(|v| v - 16.0);
        let high = mob.position.map(|v| v + 16.0);
        if self.mobs_of(vex, low, high) >= 8 {
            return;
        }
        self.sound_at(
            mob.position,
            "minecraft:entity.evoker.prepare_summon",
            1.0,
            1.0,
            None,
        );
        self.send_to_all(&mob.watchers, &play::animate(id, 0));
        for _ in 0..3 {
            let mut side = || f64::from(self.random.next_int_bounded(5) - 2);
            let at = [
                mob.position[0] + side(),
                mob.position[1] + 1.0,
                mob.position[2] + side(),
            ];
            let new = self.spawn_mob(vex, at, false);
            if let Some(vex) = self.mobs.get_mut(&new) {
                vex.brain.target = mob.brain.target;
            }
        }
    }

    fn raise_fang(&mut self, position: [f64; 3]) {
        let Ok(kind) = self
            .shared
            .registries
            .id("entity_type", "minecraft:evoker_fangs")
        else {
            return;
        };
        let id = self.shared.entity_id();
        let uuid = self.new_uuid();
        let spawn = play::add_entity(&play::AddEntity {
            entity_id: id,
            uuid,
            kind,
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        });
        for player in self.players.values() {
            if squared(player.position, position) < 48.0 * 48.0 {
                player.out.packet(spawn.clone());
                player.out.packet(play::entity_event(id, 4));
            }
        }
        self.raids.fangs.push(Fang {
            id,
            position,
            age: 0,
        });
    }

    fn tick_fangs(&mut self, service: &ChunkService) {
        let mut fangs = std::mem::take(&mut self.raids.fangs);
        fangs.retain_mut(|fang| {
            fang.age += 1;
            if fang.age == BITE {
                let caught: Vec<u64> = self
                    .players
                    .iter()
                    .filter(|(_, p)| {
                        (p.position[0] - fang.position[0]).abs() < 0.8
                            && (p.position[2] - fang.position[2]).abs() < 0.8
                            && (p.position[1] - fang.position[1]).abs() < 1.0
                    })
                    .map(|(&id, _)| id)
                    .collect();
                for id in caught {
                    self.strike(id, Cause::Magic, 6.0, None, service);
                }
            }
            if fang.age < GONE {
                return true;
            }
            let packet = play::remove_entities(&[fang.id]);
            for player in self.players.values() {
                player.out.packet(packet.clone());
            }
            false
        });
        self.raids.fangs.append(&mut fangs);
    }

    /// Отходит от обидчика.
    fn back_away(&mut self, mob: &mut Mob, kind: &Kind, from: [f64; 3]) -> Wish {
        if mob.brain.path.is_empty() {
            mob.brain.path = self.wander(mob, kind, Some(from));
            mob.brain.pace = 1.0;
        }
        self.follow_path(mob, kind)
    }

    /// Звук, слышный только одному игроку.
    fn sound_to(&mut self, id: u64, at: [f64; 3], name: &str, volume: f32) {
        let Ok(sound) = self.shared.registries.id("sound_event", name) else {
            return;
        };
        let seed = self.random.next_long();
        if let Some(player) = self.players.get(&id) {
            let packet = play::sound(sound, NEUTRAL, at, volume, 1.0, seed);
            player.out.packet(packet);
        }
    }

    /// Досаждатель летит к цели напрямик, сквозь стены.
    pub(super) fn vex_flight(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) {
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        let aim = match prey {
            Some((_, at)) => [at[0], at[1] + 1.0, at[2]],
            None => {
                mob.brain.target = self.look_for_prey(mob, kind);
                *mob.brain.anchor.get_or_insert(mob.position)
            }
        };
        let d: [f64; 3] = std::array::from_fn(|a| aim[a] - mob.position[a]);
        let far = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1.0e-5);
        for a in 0..3 {
            mob.velocity[a] += (d[a] / far * 0.3 - mob.velocity[a]) * 0.1;
            mob.position[a] += mob.velocity[a];
        }
        mob.stride = mob.velocity;
        mob.on_ground = false;
        mob.fall = 0.0;
        let (yaw, _) = facing(mob.position, aim);
        mob.yaw = turn(mob.yaw, yaw, 20.0);
        mob.head = mob.yaw;
        if let Some((target, _)) = prey
            && far < 1.4
            && mob.brain.cooldown == 0
        {
            mob.brain.cooldown = 20;
            self.bite(id, mob, kind, target, service);
        }
    }
}
