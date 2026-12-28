//! Копье (`PiercingWeapon`, `KineticWeapon`): укол своим пакетом и разгон, пока держат кнопку.

use column_protocol::clientbound::play;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::{HOTBAR, OFFHAND};
use super::combat::Foe;
use super::crossbow::view;
use super::dragon::Harm;
use super::health::{Attacker, Cause};
use super::mobs::Blow;
use super::projectiles::enters;
use super::survival::SPECTATOR;
use crate::advancements::Event;
use crate::items::Spear;
use crate::rules::Rule;

/// Скорость копье считает в блоках за секунду.
const PER_SECOND: f64 = 20.0;
/// На столько тиков раньше срока укол еще принимают (`cannotAttackWithItem`).
const EARLY: f32 = 5.0;
/// Урон игрока без предмета: с ним складывается разгон.
const BARE: f32 = 1.0;
/// Шаг, с которым ищется блок на пути.
const STEP: f64 = 0.05;
const MAGIC_CRITICAL: u8 = 5;
/// Событие сущности: копье на разгоне попало, звук играет клиент.
const KINETIC_HIT: u8 = 2;

/// Копье, которое держат наготове.
pub(super) struct Charging {
    pub slot: usize,
    item: i32,
    ticks: i32,
    /// Кого и когда уже задели этим разгоном.
    stabbed: Vec<(i32, i64)>,
}

#[derive(Clone, Copy)]
enum Prey {
    Player(u64),
    Mob(i32),
    Crystal(i32),
    /// Часть тела дракона.
    Dragon(i32),
}

/// Что делает один укол помимо урона.
#[derive(Clone, Copy)]
struct Thrust {
    damage: f32,
    hurts: bool,
    knockback: bool,
    dismounts: bool,
    /// Бьют на разгоне: сила удара не зависит от замаха.
    charging: bool,
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

impl Game<'_> {
    /// Правая кнопка с копьем: `true`, если в этой ячейке копье с разгоном.
    pub(super) fn use_spear(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        let shared = self.shared;
        let Some(kinetic) = shared
            .item_table
            .spear(item)
            .and_then(|s| s.kinetic.as_ref())
        else {
            return false;
        };
        let at = player.position;
        if let Some(player) = self.players.get_mut(&id) {
            player.combat.charging = Some(Charging {
                slot,
                item,
                ticks: 0,
                stabbed: Vec::new(),
            });
        }
        if let Some(sound) = &kinetic.sound {
            self.sound_at(at, sound, 1.0, 1.0, Some(id));
        }
        true
    }

    /// Разгон каждый тик: задеты все, в кого смотрит наконечник.
    pub(super) fn charge_tick(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(mut charging) = player.combat.charging.take() else {
            return;
        };
        // сменили ячейку или предмет пропал: копье опущено
        let in_hand = charging.slot == OFFHAND || charging.slot == HOTBAR + player.held;
        let same = player.inventory[charging.slot]
            .as_ref()
            .is_some_and(|s| s.item == charging.item);
        if !in_hand || !same || !player.vitals.alive() {
            return;
        }
        let ticks = charging.ticks;
        charging.ticks += 1;
        let shared = self.shared;
        let kinetic = shared
            .item_table
            .spear(charging.item)
            .and_then(|s| s.kinetic.as_ref());
        let Some(kinetic) = kinetic.filter(|k| ticks >= k.delay) else {
            if let Some(player) = self.players.get_mut(&id) {
                player.combat.charging = Some(charging);
            }
            return;
        };
        let used = ticks - kinetic.delay;
        let look = view(player.rotation.1, player.rotation.0);
        let speed = dot(look, self.player_motion(id)) * PER_SECOND;
        let slot = charging.slot;
        let mut hit = false;
        for (prey, entity) in self.along(id, charging.item) {
            let now = self.game_time;
            let recent = charging
                .stabbed
                .iter()
                .any(|&(e, at)| e == entity && now - at < i64::from(kinetic.cooldown));
            if recent {
                continue;
            }
            charging.stabbed.retain(|s| s.0 != entity);
            charging.stabbed.push((entity, now));
            let away = dot(look, self.prey_motion(prey)) * PER_SECOND;
            let relative = (speed - away).max(0.0);
            let met = |c: &Option<crate::items::Condition>| {
                c.is_some_and(|c| c.met(used, speed, relative))
            };
            let thrust = Thrust {
                damage: BARE + (relative * f64::from(kinetic.multiplier)).floor() as f32,
                hurts: met(&kinetic.damage),
                knockback: met(&kinetic.knockback),
                dismounts: met(&kinetic.dismount),
                charging: true,
            };
            if thrust.hurts || thrust.knockback || thrust.dismounts {
                hit |= self.stab(id, slot, prey, thrust, service);
            }
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let stabbed = charging.stabbed.len();
        player.combat.charging = Some(charging);
        if hit {
            let packet = play::entity_event(player.entity_id, KINETIC_HIT);
            player.out.packet(packet.clone());
            self.send_to_watchers(id, &packet);
            self.achieve(id, Event::SpearStab(stabbed));
        }
    }

    /// Укол левой кнопкой (действие `STAB`).
    pub(super) fn jab(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if player.game_mode == SPECTATOR || !player.vitals.alive() || player.vitals.loading > 0 {
            return;
        }
        let slot = HOTBAR + player.held;
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return;
        };
        let shared = self.shared;
        let Some(spear) = shared.item_table.spear(item) else {
            return;
        };
        let delay = (20.0 / self.attribute(player, "minecraft:attack_speed")) as f32;
        if spear.charge > 0.0 && (player.combat.charge() as f32 + EARLY) / delay < spear.charge {
            return;
        }
        let thrust = Thrust {
            damage: self.attribute(player, "minecraft:attack_damage") as f32,
            hurts: true,
            knockback: spear.knockback,
            dismounts: spear.dismounts,
            charging: false,
        };
        let (at, entity) = (player.position, player.entity_id);
        let mut hit = false;
        for (prey, _) in self.along(id, item) {
            hit |= self.stab(id, slot, prey, thrust, service);
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.combat.swing();
        }
        self.lunge(id, slot);
        if hit && let Some(sound) = &spear.hit_sound {
            self.sound_at(at, sound, 1.0, 1.0, None);
        }
        if let Some(sound) = &spear.sound {
            self.sound_at(at, sound, 1.0, 1.0, Some(id));
        }
        self.send_to_watchers(id, &play::animate(entity, 0));
    }

    /// Сдвиг игрока за тик: свой или того, на чем он едет.
    fn player_motion(&self, id: u64) -> [f64; 3] {
        let Some(player) = self.players.get(&id) else {
            return [0.0; 3];
        };
        match player.riding {
            Some(vehicle) => self.vehicle_motion(vehicle),
            None => player.combat.movement(),
        }
    }

    fn prey_motion(&self, prey: Prey) -> [f64; 3] {
        match prey {
            Prey::Player(id) => self.player_motion(id),
            Prey::Mob(entity) => self.mobs.get(&entity).map_or([0.0; 3], |mob| {
                mob.riding
                    .map_or(mob.stride, |vehicle| self.vehicle_motion(vehicle))
            }),
            Prey::Crystal(_) | Prey::Dragon(_) => [0.0; 3],
        }
    }

    /// Все, кого пронзает копье вдоль взгляда (`getHitEntitiesAlong`).
    fn along(&self, id: u64, item: i32) -> Vec<(Prey, i32)> {
        let Some(player) = self.players.get(&id) else {
            return Vec::new();
        };
        let Some(spear) = self.shared.item_table.spear(item) else {
            return Vec::new();
        };
        let Spear { margin, .. } = *spear;
        let (near, far) = if player.creative() {
            spear.creative_reach
        } else {
            spear.reach
        };
        let [x, y, z] = player.position;
        let eyes = [x, y + player.eye_height(), z];
        let look = view(player.rotation.1, player.rotation.0);
        let ahead = dot(look, self.player_motion(id)).max(0.0);
        let along = |d: f64| -> [f64; 3] { std::array::from_fn(|a| eyes[a] + look[a] * d) };
        let from = along(near);
        let mut to = along(far + ahead);
        if let Some(wall) = self.wall(eyes, to) {
            to = wall;
            let square = |p: [f64; 3]| (0..3).map(|a| (p[a] - eyes[a]).powi(2)).sum::<f64>();
            if square(to) < square(from) {
                return Vec::new();
            }
        }
        let touches = |(low, high): ([f64; 3], [f64; 3])| {
            if (0..3).all(|a| from[a] >= low[a] && from[a] <= high[a])
                || enters(from, to, low, high).is_some()
            {
                return true;
            }
            // чуть мимо: засчитано, если от наконечника до середины цели нет блока
            let wide = (low.map(|v| v - margin), high.map(|v| v + margin));
            let Some(t) = enters(from, to, wide.0, wide.1) else {
                return false;
            };
            let outside: [f64; 3] = std::array::from_fn(|a| from[a] + (to[a] - from[a]) * t);
            let centre: [f64; 3] = std::array::from_fn(|a| (low[a] + high[a]) * 0.5);
            let aim = self.wall(outside, centre).unwrap_or(centre);
            enters(outside, aim, low, high).is_some()
        };
        let pvp = self.shared.rules.on(Rule::Pvp);
        let mine = player.riding;
        let mut found = Vec::new();
        for (&other, target) in self.players.iter() {
            if other == id
                || !pvp
                || !self.may_harm(id, other)
                || target.won
                || !target.vitals.alive()
                || target.game_mode == SPECTATOR
                || mine.is_some() && target.riding == mine
            {
                continue;
            }
            let ([x, y, z], (width, height)) = (target.position, target.size());
            let half = width / 2.0;
            if touches(([x - half, y, z - half], [x + half, y + height, z + half])) {
                found.push((Prey::Player(other), target.entity_id));
            }
        }
        // существо крупное: берутся и те, чье основание в нескольких блоках от отрезка
        let low = std::array::from_fn(|a| from[a].min(to[a]) - 4.0);
        let high = std::array::from_fn(|a| from[a].max(to[a]) + 4.0);
        for entity in self.mobs.around(low, high) {
            let same = mine.is_some() && self.mobs.get(&entity).is_some_and(|m| m.riding == mine);
            if !same && self.mob_box(entity).is_some_and(&touches) {
                found.push((Prey::Mob(entity), entity));
            }
        }
        for (entity, min, max) in self.crystals_around(low, high) {
            if touches((min, max)) {
                found.push((Prey::Crystal(entity), entity));
            }
        }
        for (entity, min, max) in self.dragon_parts_around(low, high) {
            if touches((min, max)) {
                found.push((Prey::Dragon(entity), entity));
            }
        }
        found
    }

    /// Первая точка отрезка внутри формы блока.
    fn wall(&self, from: [f64; 3], to: [f64; 3]) -> Option<[f64; 3]> {
        let length: f64 = (0..3)
            .map(|a| (to[a] - from[a]).powi(2))
            .sum::<f64>()
            .sqrt();
        let steps = (length / STEP).ceil().max(1.0) as i32;
        (0..=steps)
            .map(|i| {
                let t = f64::from(i) / f64::from(steps);
                std::array::from_fn(|a| from[a] + (to[a] - from[a]) * t)
            })
            .find(|&point| self.solid_at(point))
    }

    /// Один пронзенный (`stabAttack`): `true`, если ему что-то досталось.
    fn stab(
        &mut self,
        id: u64,
        slot: usize,
        prey: Prey,
        thrust: Thrust,
        service: &ChunkService,
    ) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let shared = self.shared;
        let stack = player.inventory[slot].as_ref();
        let enchantments = stack.map_or_else(Vec::new, |s| shared.loot.enchantments(s));
        let item = stack.map(|s| s.item);
        let kind = match prey {
            Prey::Player(_) => shared.registries.id("entity_type", "minecraft:player").ok(),
            Prey::Mob(entity) => self.mobs.get(&entity).map(|m| shared.kinds.get(m.kind).id),
            Prey::Crystal(_) => shared
                .registries
                .id("entity_type", "minecraft:end_crystal")
                .ok(),
            Prey::Dragon(_) => shared
                .registries
                .id("entity_type", "minecraft:ender_dragon")
                .ok(),
        };
        let sharp: f32 = enchantments
            .iter()
            .map(|(name, level)| shared.enchants.damage(name, *level))
            .sum();
        let mut magic = sharp + kind.map_or(0.0, |k| self.against(&enchantments, k));
        let mut damage = thrust.damage;
        if !thrust.charging {
            let delay = (20.0 / self.attribute(player, "minecraft:attack_speed")) as f32;
            let scale = ((player.combat.charge() as f32 + 0.5) / delay).clamp(0.0, 1.0);
            magic *= scale;
            damage *= 0.2 + scale * scale * 0.8;
        }
        let total = if thrust.hurts { damage + magic } else { 0.0 };
        let (at, me, creative) = (player.position, player.entity_id, player.creative());
        let (sin, cos) = f64::from(player.rotation.0).to_radians().sin_cos();
        let bonus: f32 = enchantments
            .iter()
            .map(|(name, level)| shared.enchants.knockback(name, *level))
            .sum();
        let extra = (self.attribute(player, "minecraft:attack_knockback") + f64::from(bonus)) / 2.0;
        // два толчка: собственный у копья и от чар с атрибутом
        let pushes = if thrust.knockback {
            [0.4, extra]
        } else {
            [0.0; 2]
        };

        let entity = match prey {
            Prey::Crystal(entity) => {
                if !thrust.hurts {
                    return false;
                }
                self.burst_crystal(entity, true, Some(id), service);
                entity
            }
            Prey::Dragon(entity) => {
                let Some((dragon, part)) = self.dragon_part(entity) else {
                    return false;
                };
                if !thrust.hurts || !self.hurt_dragon(dragon, part, total, Harm::Player, None) {
                    return false;
                }
                entity
            }
            Prey::Mob(entity) => {
                let Some(mut mob) = self.mobs.remove(&entity) else {
                    return false;
                };
                let blow = Blow {
                    player: Some(id),
                    from: Some(at),
                    kind: Some("minecraft:spear"),
                };
                let hurt =
                    thrust.hurts && self.harm_mob(entity, &mut mob, total, blow, true, service);
                for power in pushes {
                    self.shove(entity, &mut mob, power, sin, -cos);
                }
                let thrown = thrust.dismounts && mob.riding.is_some();
                if thrown {
                    self.throw_off(entity, &mut mob);
                }
                if hurt {
                    mob.ignite(self.ignition(&enchantments));
                }
                self.mobs.insert(entity, mob);
                if !hurt && !thrust.knockback && !thrown {
                    return false;
                }
                entity
            }
            Prey::Player(victim) => {
                let attacker = Attacker {
                    id: Some(id),
                    entity: me,
                    position: at,
                };
                let foe = Foe {
                    name: player.name.clone().into(),
                    weapon: self.signature(stack),
                    at: self.game_time,
                };
                let Some(target) = self.players.get_mut(&victim) else {
                    return false;
                };
                let before = target.combat.velocity();
                let previous = target.vitals.foe.replace(foe);
                let hit = thrust
                    .hurts
                    .then(|| self.strike(victim, Cause::Spear, total, Some(attacker), service))
                    .flatten();
                let Some(target) = self.players.get_mut(&victim) else {
                    return false;
                };
                if hit.is_none() {
                    target.vitals.foe = previous;
                }
                let (entity, riding) = (target.entity_id, target.riding.is_some());
                for power in pushes {
                    self.knock(victim, power, sin, -cos);
                }
                // толчок считает клиент жертвы, сервер же помнит прежнюю скорость
                if thrust.knockback || hit == Some(true) {
                    self.send_motion(victim);
                    if let Some(target) = self.players.get_mut(&victim) {
                        target.combat.set_velocity(before);
                    }
                }
                let thrown = thrust.dismounts && riding;
                if thrown {
                    self.dismount(victim);
                }
                if hit.is_none() && !thrust.knockback && !thrown {
                    return false;
                }
                if hit.is_some() {
                    self.after_hit(id, victim, &enchantments, service);
                }
                entity
            }
        };
        if magic > 0.0 && thrust.hurts {
            self.animate_hit(id, entity, MAGIC_CRITICAL);
        }
        let wear = item
            .and_then(|i| shared.item_table.weapon(i))
            .map(|w| w.wear);
        if let Some(wear) = wear {
            self.wear(id, slot, wear);
        }
        if !creative && let Some(player) = self.players.get_mut(&id) {
            player.vitals.exhaust(0.1);
        }
        true
    }

    /// Чары `lunge`: после укола игрока бросает вперед, если он не в седле, не в воде и сыт.
    fn lunge(&mut self, id: u64, slot: usize) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(stack) = player.inventory[slot].as_ref() else {
            return;
        };
        let level = self.level_of(stack, "minecraft:lunge");
        let (at, creative) = (player.position, player.creative());
        let fed = creative || player.vitals.food >= 7;
        if level == 0 || player.riding.is_some() || !fed || self.surroundings(id).water {
            return;
        }
        let look = view(player.rotation.1, player.rotation.0);
        let power = 0.458 * f64::from(level);
        if !creative {
            self.wear(id, slot, 1);
            if let Some(player) = self.players.get_mut(&id) {
                player.vitals.exhaust(4.0 * level as f32);
            }
        }
        self.push_player(id, [look[0] * power, 0.0, look[2] * power]);
        let sound = format!("minecraft:item.spear.lunge_{}", level.min(3));
        self.sound_at(at, &sound, 1.0, 1.0, None);
    }
}
