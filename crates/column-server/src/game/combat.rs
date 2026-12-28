//! Бой между игроками (`Player.attack`): сила удара по задержке, крит, размашистый удар, отброс,
//! чары оружия, шипы и износ.

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::{HOTBAR, OFFHAND};
use super::dragon::{Harm, PARTS};
use super::entities::gear_slots;
use super::grid::Placed;
use super::health::{Attacker, Cause};
use super::mobs::Blow;
use super::spear::Charging;
use super::survival::SPECTATOR;
use crate::items::Stack;
use crate::rules::Rule;

/// С таким запасом сервер проверяет, дотягивается ли клиент.
const REACH_MARGIN: f64 = 3.0;
/// Отброс любого удара и размашистого.
const KNOCKBACK: f64 = 0.4;
/// Отдача бившего от щита.
const RECOIL: f64 = 0.5;
/// Прибавка отброса за удар с разбега.
const RUSH: f64 = 0.5;
const PLAYERS_SOURCE: i32 = 7;
const SOUND_RANGE: f64 = 16.0;
const PARTICLE_RANGE: f64 = 32.0;
/// Действия пакета анимации: крит и крит от чар.
const CRITICAL: u8 = 4;
const MAGIC_CRITICAL: u8 = 5;

/// Кто бил последним: его называет сообщение о смерти.
#[derive(Clone)]
pub(super) struct Foe {
    pub name: Text,
    /// Подписанное оружие тоже называется.
    pub weapon: Option<Text>,
    /// Тик удара.
    pub at: i64,
}

/// Состояние боя одного игрока.
#[derive(Default)]
pub(super) struct Combat {
    /// Тиков с прошлого удара или взмаха: по ним считается сила удара.
    ticker: i32,
    /// Что было в руке в прошлый тик: другая вещь копит силу заново.
    held: Option<i32>,
    /// Скорость, которую сервер числит за игроком: от прыжка и толчков. Двигает игрока только
    /// клиент, здесь она лишь гаснет.
    velocity: [f64; 3],
    /// Сдвиг из последнего пакета движения и был ли он в этом тике.
    movement: [f64; 3],
    moved: bool,
    /// Сколько пролетел вниз. В отличие от урона от падения, копится в любом режиме.
    fall: f64,
    /// Поднятый щит.
    raised: Option<Raised>,
    /// Натянутый лук.
    pub(super) drawing: Option<Drawing>,
    pub(super) spin: Option<Spin>,
    pub(super) charging: Option<Charging>,
    /// Перезаряжающиеся предметы и сколько тиков им осталось.
    cooldowns: Vec<(i32, i32)>,
}

/// Лук, который натягивают.
#[derive(Clone, Copy)]
pub(super) struct Drawing {
    pub slot: usize,
    pub item: i32,
    pub ticks: i32,
}

/// Рывок "тягуна": сколько тиков еще крутится.
#[derive(Clone, Copy)]
pub(super) struct Spin {
    pub ticks: i32,
}

#[derive(Clone, Copy)]
struct Raised {
    slot: usize,
    item: i32,
    ticks: i32,
}

impl Combat {
    /// Какой рукой держат поднятый щит: `true` значит второй.
    pub(super) fn raised_hand(&self) -> Option<bool> {
        self.raised.map(|r| r.slot == OFFHAND)
    }

    /// Отпустили правую кнопку.
    pub(super) fn lower(&mut self) {
        self.raised = None;
        self.drawing = None;
        self.charging = None;
    }

    /// Последний сдвиг игрока: брошенное получает и его.
    pub(super) fn movement(&self) -> [f64; 3] {
        self.movement
    }

    pub(super) fn cooling(&self, item: i32) -> bool {
        self.cooldowns.iter().any(|c| c.0 == item)
    }

    pub(super) fn cool(&mut self, item: i32, ticks: i32) {
        self.cooldowns.retain(|c| c.0 != item);
        self.cooldowns.push((item, ticks));
    }

    /// Тиков с прошлого удара.
    pub(super) fn charge(&self) -> i32 {
        self.ticker
    }

    pub(super) fn velocity(&self) -> [f64; 3] {
        self.velocity
    }

    pub(super) fn set_velocity(&mut self, velocity: [f64; 3]) {
        self.velocity = velocity;
    }

    pub(super) fn swing(&mut self) {
        self.ticker = 0;
    }

    /// Игрок прошел из `from` в `to`; `held` значит, что падение прервано (полет, вода).
    pub(super) fn travel(&mut self, from: [f64; 3], to: [f64; 3], on_ground: bool, held: bool) {
        self.movement = [0, 1, 2].map(|i| to[i] - from[i]);
        self.moved = true;
        let dy = self.movement[1];
        if on_ground || held || dy > 0.0 {
            self.fall = 0.0;
        } else {
            self.fall -= dy;
        }
        if on_ground {
            self.velocity[1] = 0.0;
        }
    }

    /// `jumpFromGround`: сервер тоже запоминает прыжок, а с разбега и рывок вперед.
    pub(super) fn jump(&mut self, power: f64, sprinting_yaw: Option<f32>) {
        self.velocity[1] = self.velocity[1].max(power);
        if let Some(yaw) = sprinting_yaw {
            let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
            self.velocity[0] -= sin * 0.2;
            self.velocity[2] += cos * 0.2;
        }
    }

    /// Конец клиентского тика без движения: стоит на месте.
    pub(super) fn tick_end(&mut self) {
        if !std::mem::take(&mut self.moved) {
            self.movement = [0.0; 3];
        }
    }

    /// Перенесли или возродили: прежнее движение ни при чем.
    pub(super) fn halt(&mut self) {
        self.velocity = [0.0; 3];
        self.movement = [0.0; 3];
        self.fall = 0.0;
        self.raised = None;
        self.drawing = None;
        self.spin = None;
        self.charging = None;
    }

    fn tick(&mut self, held: Option<i32>) {
        self.ticker = self.ticker.saturating_add(1);
        if self.held != held {
            self.held = held;
            self.ticker = 0;
        }
        let v = &mut self.velocity;
        *v = v.map(|c| c * 0.98);
        if v[0] * v[0] + v[2] * v[2] < 9.0e-6 {
            (v[0], v[2]) = (0.0, 0.0);
        }
        if v[1].abs() < 0.003 {
            v[1] = 0.0;
        }
    }
}

/// Угол между взглядом (по горизонтали) и направлением от `feet` на `source`.
fn facing_angle(yaw: f32, feet: [f64; 3], source: [f64; 3]) -> f64 {
    let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
    let (dx, dz) = (source[0] - feet[0], source[2] - feet[2]);
    let length = (dx * dx + dz * dz).sqrt();
    if length < 1.0e-5 {
        return std::f64::consts::FRAC_PI_2;
    }
    ((dz * cos - dx * sin) / length).clamp(-1.0, 1.0).acos()
}

/// Расстояние от точки до тела, стоящего в `feet`.
fn gap(eye: [f64; 3], feet: [f64; 3], (width, height): (f64, f64)) -> f64 {
    let half = width / 2.0;
    let low = [feet[0] - half, feet[1], feet[2] - half];
    let high = [feet[0] + half, feet[1] + height, feet[2] + half];
    let axis = |a: usize| (low[a] - eye[a]).max(eye[a] - high[a]).max(0.0);
    (0..3).map(|a| axis(a).powi(2)).sum::<f64>().sqrt()
}

/// Задевает ли тело цель удара, расширенную на блок в стороны и на четверть вверх и вниз.
fn beside(main: [f64; 3], main_size: (f64, f64), other: [f64; 3], size: (f64, f64)) -> bool {
    let reach = (main_size.0 + size.0) / 2.0 + 1.0;
    (main[0] - other[0]).abs() < reach
        && (main[2] - other[2]).abs() < reach
        && other[1] < main[1] + main_size.1 + 0.25
        && other[1] + size.1 > main[1] - 0.25
}

/// Что за удар наносится: считается до того, как он кого-то задел.
struct Swing {
    /// Урон без чар, уже с учетом силы и крита.
    damage: f32,
    /// Что добавили чары, и само по себе, и с учетом силы.
    boost: f32,
    magic: f32,
    scale: f32,
    enchantments: Vec<(String, i32)>,
    /// Синус и косинус поворота бившего: куда отбрасывать.
    facing: (f64, f64),
}

impl Game<'_> {
    pub(super) fn combat_tick(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let held = player.inventory[HOTBAR + player.held]
            .as_ref()
            .map(|s| s.item);
        player.combat.tick(held);
        // щит опускается, если пропал из руки или хозяин погиб
        if let Some(raised) = &mut player.combat.raised {
            raised.ticks += 1;
            let same = player.inventory[raised.slot]
                .as_ref()
                .is_some_and(|s| s.item == raised.item);
            let in_hand = raised.slot == OFFHAND || raised.slot == HOTBAR + player.held;
            if !same || !in_hand || !player.vitals.alive() {
                player.combat.raised = None;
            }
        }
        // так же с натянутым луком и арбалетом
        if let Some(drawing) = &mut player.combat.drawing {
            drawing.ticks += 1;
            let same = player.inventory[drawing.slot]
                .as_ref()
                .is_some_and(|s| s.item == drawing.item);
            let in_hand = drawing.slot == OFFHAND || drawing.slot == HOTBAR + player.held;
            if !same || !in_hand || !player.vitals.alive() {
                player.combat.drawing = None;
            }
        }
        let cooldowns = &mut player.combat.cooldowns;
        cooldowns.iter_mut().for_each(|c| c.1 -= 1);
        for &(item, _) in cooldowns.iter().filter(|c| c.1 <= 0) {
            let group = self.shared.item_table.name(item);
            player.out.packet(play::cooldown(group, 0));
        }
        cooldowns.retain(|c| c.1 > 0);
    }

    /// Правая кнопка с щитом в руке: `true`, если в этой ячейке щит.
    pub(super) fn raise_shield(&mut self, id: u64, slot: usize) -> bool {
        let shared = self.shared;
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        if shared.item_table.blocking(item).is_none() {
            return false;
        }
        if player.vitals.alive() && !player.combat.cooldowns.iter().any(|c| c.0 == item) {
            player.vitals.eating = None;
            player.combat.raised = Some(Raised {
                slot,
                item,
                ticks: 0,
            });
        }
        true
    }

    /// `applyItemBlocking`: сколько урона принял на себя поднятый щит. Принявший удар изнашивает
    /// щит, отталкивает бившего, а топор щит сбивает.
    pub(super) fn parry(
        &mut self,
        id: u64,
        cause: Cause,
        amount: f32,
        attacker: Option<Attacker>,
    ) -> f32 {
        let shared = self.shared;
        let (Some(player), Some(attacker)) = (self.players.get(&id), attacker) else {
            return 0.0;
        };
        let Some(raised) = player.combat.raised else {
            return 0.0;
        };
        let Some(shield) = shared.item_table.blocking(raised.item) else {
            return 0.0;
        };
        if amount <= 0.0 || raised.ticks < shield.delay {
            return 0.0;
        }
        let kind = shared.registries.id("damage_type", cause.kind());
        let bypasses = shield.bypassed.as_deref().is_some_and(|tag| {
            let list = shared.registries.tag("damage_type", tag);
            kind.is_ok_and(|kind| list.is_some_and(|l| l.contains(&kind)))
        });
        if bypasses {
            return 0.0;
        }
        // угол между взглядом по горизонтали и направлением на ударившего
        let angle = facing_angle(player.rotation.0, player.position, attacker.position);
        let blocked: f32 = shield
            .reductions
            .iter()
            .filter(|r| angle <= f64::from(r.0).to_radians())
            .map(|r| (r.1 + r.2 * amount).clamp(0.0, amount))
            .sum::<f32>()
            .min(amount);
        if blocked <= 0.0 {
            return 0.0;
        }
        let (threshold, base, factor) = shield.wear;
        let wear = if blocked < threshold {
            0
        } else {
            (base + factor * blocked).floor() as i32
        };
        let at = player.position;
        let from = (at[0] - attacker.position[0], at[2] - attacker.position[2]);
        let striker = attacker.id.and_then(|id| self.players.get(&id));
        let disables = striker.and_then(|p| {
            let weapon = p.inventory[HOTBAR + p.held].as_ref()?;
            Some(shared.item_table.weapon(weapon.item)?.disables)
        });
        let ticks = (disables.unwrap_or(0.0) * shield.cooldown_scale * 20.0).round() as i32;
        // `hurtBlockingItem`
        self.used_slot(id, raised.slot);
        if wear > 0 {
            self.wear(id, raised.slot, wear);
        }
        // `blockedByItem`: отбивший отталкивает бившего
        match attacker.id {
            Some(striker) => self.knock(striker, RECOIL, from.0, from.1),
            // бьющее существо сейчас вынуто из списка: отдача достанется ему после его тика
            None => self.recoils.push((attacker.entity, from.0, from.1)),
        }
        if ticks > 0 {
            if let Some(player) = self.players.get_mut(&id) {
                player.combat.raised = None;
                player.combat.cooldowns.retain(|c| c.0 != raised.item);
                player.combat.cooldowns.push((raised.item, ticks));
                let group = shared.item_table.name(raised.item);
                player.out.packet(play::cooldown(group, ticks));
            }
            if let Some(sound) = &shield.disabled_sound {
                let pitch = 0.8 + self.random.next_float() * 0.4;
                self.sound_at(at, sound, 0.8, pitch, None);
            }
        }
        blocked
    }

    /// Стук удара по щиту.
    pub(super) fn shield_thud(&mut self, id: u64) {
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return;
        };
        // сбитый топором уже опущен: его стук заменяет звук поломки
        let shield = player
            .combat
            .raised
            .and_then(|r| shared.item_table.blocking(r.item));
        let at = player.position;
        if let Some(sound) = shield.and_then(|s| s.block_sound.as_deref()) {
            let pitch = 0.8 + self.random.next_float() * 0.4;
            self.sound_at(at, sound, 1.0, pitch, None);
        }
    }

    /// `handleAttack` и `Player.attack` по другому игроку.
    pub(super) fn attack(&mut self, id: u64, entity: i32, service: &ChunkService) {
        // наблюдатель ударом не бьет, а смотрит глазами цели (`ServerPlayer.attack`)
        if self.players.get(&id).is_some_and(|p| p.game_mode == SPECTATOR) {
            self.look_through(id, entity);
            return;
        }
        if !self.entity_inside_border(entity) {
            return;
        }
        // рамки, картины, стойки, лодки и вагонетки бьются по своим правилам
        if self.deflect_charge(id, entity)
            || self.hit_knot(id, entity)
            || self.hit_decor(id, entity, service)
            || self.hit_boat(id, entity)
            || self.hit_cart(id, entity)
        {
            return;
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if player.won
            || !player.vitals.alive()
            || player.vitals.loading > 0
        {
            return;
        }
        // бьют игрока, существо или часть тела дракона
        let part = self.dragon_part(entity);
        let mut others = self.players.iter();
        let found = others.find(|(other, p)| **other != id && p.entity_id == entity);
        let (victim, feet, size) = if let Some((&victim, target)) = found {
            if target.won || !target.vitals.alive() {
                return;
            }
            (Some(victim), target.position, target.size())
        } else if let Some((dragon, part)) = part {
            let Some(dragon) = self.dragons.get(&dragon).filter(|d| d.alive()) else {
                return;
            };
            (None, dragon.parts[part], PARTS[part])
        } else {
            let Some(mob) = self.mobs.get(&entity).filter(|m| m.alive()) else {
                return;
            };
            let kind = self.shared.kinds.get(mob.kind);
            (None, mob.position(), mob.dimensions(kind))
        };
        let [x, y, z] = player.position;
        let eyes = [x, y + player.eye_height(), z];
        let reach = self.attribute(player, "minecraft:entity_interaction_range") + REACH_MARGIN;
        if gap(eyes, feet, size) > reach {
            return;
        }
        let slot = HOTBAR + player.held;
        let stack = player.inventory[slot].clone();
        let weapon = stack
            .as_ref()
            .and_then(|s| self.shared.item_table.weapon(s.item));
        if weapon.is_some_and(|w| w.piercing) {
            return;
        }

        let enchantments = stack
            .as_ref()
            .map_or_else(Vec::new, |s| self.shared.loot.enchantments(s));
        let base = self.attribute(player, "minecraft:attack_damage") as f32;
        let speed = self.attribute(player, "minecraft:attack_speed");
        let delay = (20.0 / speed) as f32;
        let scale = ((player.combat.ticker as f32 + 0.5) / delay).clamp(0.0, 1.0);
        let boost: f32 = enchantments
            .iter()
            .map(|(name, level)| self.shared.enchants.damage(name, *level))
            .sum();
        let full = scale > 0.9;
        let rush = player.sprinting && full;
        let critical = full && self.can_crit(id);
        let sweep = full && !critical && !rush && self.sweeps(id);
        let mut damage = base * (0.2 + scale * scale * 0.8);
        let smash = self.smash_fall(id, stack.as_ref());
        if let Some(fallen) = smash {
            let density = enchantments.iter().find(|e| e.0 == "minecraft:density");
            damage += super::mace::bonus(fallen, density.map_or(0, |e| e.1));
        }
        if critical {
            damage *= 1.5;
        }
        let yaw = f64::from(player.rotation.0).to_radians();
        let swing = Swing {
            damage,
            boost,
            magic: boost * scale,
            scale,
            enchantments,
            facing: yaw.sin_cos(),
        };
        let at = player.position;
        let attacker = Attacker {
            id: Some(id),
            entity: player.entity_id,
            position: at,
        };
        let foe = Foe {
            name: self.team_name(&player.name, player.name.clone().into()),
            weapon: self.signature(stack.as_ref()),
            at: self.game_time,
        };
        if let Some(player) = self.players.get_mut(&id) {
            player.combat.swing();
        }
        if swing.damage <= 0.0 && swing.magic <= 0.0 {
            return;
        }
        if rush {
            self.sound_at(
                at,
                "minecraft:entity.player.attack.knockback",
                1.0,
                1.0,
                None,
            );
        }

        let Some(victim) = victim else {
            match part {
                Some((dragon, part)) => {
                    self.attack_dragon((id, entity), (dragon, part), &swing, critical);
                    if sweep {
                        let area = (feet, size);
                        self.sweep(id, (None, None), area, &swing, &foe, service);
                    }
                }
                None => {
                    self.attack_mob(id, entity, &swing, &foe, sweep, critical, service);
                }
            }
            if let Some(fallen) = smash {
                self.smash(id, entity, feet, fallen, service);
            }
            if let Some(weapon) = weapon {
                self.used_slot(id, slot);
                self.wear(id, slot, weapon.wear);
            }
            return;
        };
        let Some(target) = self.players.get_mut(&victim) else {
            return;
        };
        let (before, health) = (target.combat.velocity, target.vitals.health);
        let previous = target.vitals.foe.replace(foe.clone());
        let allowed = self.shared.rules.on(Rule::Pvp);
        let total = swing.damage + swing.magic;
        let hit = allowed
            .then(|| self.strike(victim, Cause::Attack, total, Some(attacker), service))
            .flatten();
        let Some(fresh) = hit else {
            if let Some(target) = self.players.get_mut(&victim) {
                target.vitals.foe = previous;
            }
            self.sound_at(
                at,
                "minecraft:entity.player.attack.nodamage",
                1.0,
                1.0,
                None,
            );
            return;
        };

        // отброс от бега и чар
        let bonus: f32 = swing
            .enchantments
            .iter()
            .map(|(name, level)| self.shared.enchants.knockback(name, *level))
            .sum();
        let knockback = self
            .players
            .get(&id)
            .map_or(0.0, |p| self.attribute(p, "minecraft:attack_knockback"));
        let power = (knockback + f64::from(bonus)) / 2.0 + if rush { RUSH } else { 0.0 };
        if power > 0.0 {
            let (sin, cos) = swing.facing;
            self.knock(victim, power, sin, -cos);
            if let Some(player) = self.players.get_mut(&id) {
                player.sprinting = false;
            }
        }
        // толчок считает клиент жертвы, сервер же помнит прежнюю скорость
        if fresh && let Some(target) = self.players.get_mut(&victim) {
            let packet = play::set_entity_motion(target.entity_id, target.combat.velocity);
            target.out.packet(packet);
            target.combat.velocity = before;
        }

        if sweep {
            self.sweep(
                id,
                (Some(victim), None),
                (feet, size),
                &swing,
                &foe,
                service,
            );
        }
        if critical {
            self.sound_at(at, "minecraft:entity.player.attack.crit", 1.0, 1.0, None);
            self.animate_hit(id, entity, CRITICAL);
        } else if !sweep {
            let sound = if full {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            self.sound_at(at, sound, 1.0, 1.0, None);
        }
        if swing.magic > 0.0 {
            self.animate_hit(id, entity, MAGIC_CRITICAL);
        }
        self.after_hit(id, victim, &swing.enchantments, service);
        if let Some(fallen) = smash {
            self.smash(id, entity, feet, fallen, service);
        }
        let after = self.players.get(&victim).map(|p| p.vitals.health);
        self.damage_stat(id, "damage_dealt", health - after.unwrap_or(health));
        if let Some(weapon) = weapon {
            self.used_slot(id, slot);
            self.wear(id, slot, weapon.wear);
        }
        if let Some(target) = self.players.get(&victim) {
            let lost = health - target.vitals.health;
            if lost > 2.0 {
                let [x, y, z] = target.position;
                let middle = [x, y + target.size().1 * 0.5, z];
                let spread = [0.1, 0.0, 0.1];
                let count = (lost * 0.5) as i32;
                self.particles("minecraft:damage_indicator", middle, spread, 0.2, count);
            }
        }
        if let Some(player) = self.players.get_mut(&id)
            && !player.creative()
        {
            player.vitals.exhaust(0.1);
        }
    }

    /// `canCriticalAttack`: падает, не на лестнице, не в воде, не слеп и не бежит.
    fn can_crit(&self, id: u64) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        player.combat.fall > 0.0
            && !player.on_ground
            && !player.sprinting
            && self.amplifier(player, "minecraft:blindness").is_none()
            && !self.climbable(player.position)
            && !self.surroundings(id).water
    }

    /// `isSweepAttack`: стоит на земле, идет не быстрее шага и держит меч.
    fn sweeps(&self, id: u64) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let [dx, _, dz] = player.combat.movement;
        let limit = self.attribute(player, "minecraft:movement_speed") * 2.5;
        let swords = self.shared.registries.tag("item", "minecraft:swords");
        player.on_ground
            && dx * dx + dz * dz < limit * limit
            && player.inventory[HOTBAR + player.held]
                .as_ref()
                .is_some_and(|s| swords.is_some_and(|list| list.contains(&s.item)))
    }

    /// `doSweepAttack`: задеты все рядом с целью.
    fn sweep(
        &mut self,
        id: u64,
        main: (Option<u64>, Option<i32>),
        (centre, size): ([f64; 3], (f64, f64)),
        swing: &Swing,
        foe: &Foe,
        service: &ChunkService,
    ) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let at = player.position;
        let height = player.size().1;
        let attacker = Attacker {
            id: Some(id),
            entity: player.entity_id,
            position: at,
        };
        let ratio = self.attribute(player, "minecraft:sweeping_damage_ratio") as f32;
        let damage = (1.0 + ratio * swing.damage + swing.boost) * swing.scale;
        let near: Vec<u64> = self
            .players
            .iter()
            .filter(|&(&other, p)| {
                let apart: f64 = (0..3).map(|a| (p.position[a] - at[a]).powi(2)).sum();
                other != id
                    && Some(other) != main.0
                    && !p.won
                    && !self.allied_players(id, other)
                    && p.vitals.alive()
                    && apart < 9.0
                    && beside(centre, size, p.position, p.size())
            })
            .map(|(&other, _)| other)
            .collect();
        self.sound_at(at, "minecraft:entity.player.attack.sweep", 1.0, 1.0, None);
        let (sin, cos) = swing.facing;
        for other in near {
            let Some(target) = self.players.get_mut(&other) else {
                continue;
            };
            let previous = target.vitals.foe.replace(foe.clone());
            let hit = self.strike(other, Cause::Attack, damage, Some(attacker), service);
            let Some(fresh) = hit else {
                if let Some(target) = self.players.get_mut(&other) {
                    target.vitals.foe = previous;
                }
                continue;
            };
            self.knock(other, KNOCKBACK, sin, -cos);
            self.after_hit(id, other, &swing.enchantments, service);
            if fresh {
                self.send_motion(other);
            }
        }
        self.sweep_mobs(id, main.1, (centre, size), (at, damage), swing, service);
        let front = [at[0] - sin, at[1] + height * 0.5, at[2] + cos];
        let spread = [-sin as f32, 0.0, cos as f32];
        self.particles("minecraft:sweep_attack", front, spread, 0.0, 0);
    }

    /// Удар по части тела дракона: отброс и эффекты чар на него не действуют.
    fn attack_dragon(
        &mut self,
        (id, entity): (u64, i32),
        (dragon, part): (i32, usize),
        swing: &Swing,
        critical: bool,
    ) {
        let Some(at) = self.players.get(&id).map(|p| p.position) else {
            return;
        };
        let total = swing.damage + swing.magic;
        let health = |game: &Self| game.dragons.get(&dragon).map_or(0.0, |d| d.health);
        let before = health(self);
        if !self.hurt_dragon(dragon, part, total, Harm::Player, Some(at)) {
            let sound = "minecraft:entity.player.attack.nodamage";
            self.sound_at(at, sound, 1.0, 1.0, None);
            return;
        }
        if critical {
            self.sound_at(at, "minecraft:entity.player.attack.crit", 1.0, 1.0, None);
            self.animate_hit(id, entity, CRITICAL);
        } else {
            let sound = if swing.scale > 0.9 {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            self.sound_at(at, sound, 1.0, 1.0, None);
        }
        if swing.magic > 0.0 {
            self.animate_hit(id, entity, MAGIC_CRITICAL);
        }
        self.damage_stat(id, "damage_dealt", before - health(self));
        if let Some(player) = self.players.get_mut(&id)
            && !player.creative()
        {
            player.vitals.exhaust(0.1);
        }
    }

    /// Удар по существу: то же, что по игроку, но броня и отброс его собственные.
    #[expect(clippy::too_many_arguments)]
    fn attack_mob(
        &mut self,
        id: u64,
        entity: i32,
        swing: &Swing,
        foe: &Foe,
        sweep: bool,
        critical: bool,
        service: &ChunkService,
    ) {
        let Some(at) = self.players.get(&id).map(|p| p.position) else {
            return;
        };
        let Some(mut mob) = self.mobs.remove(&entity) else {
            return;
        };
        let shared = self.shared;
        let kind = shared.kinds.get(mob.kind);
        let against = self.against(&swing.enchantments, kind.id);
        let total = swing.damage + swing.magic + against * swing.scale;
        let health = mob.health;
        let blow = Blow {
            player: Some(id),
            from: Some(at),
            kind: None,
        };
        if !self.harm_mob(entity, &mut mob, total, blow, true, service) {
            self.mobs.insert(entity, mob);
            let sound = "minecraft:entity.player.attack.nodamage";
            self.sound_at(at, sound, 1.0, 1.0, None);
            return;
        }
        let bonus: f32 = swing
            .enchantments
            .iter()
            .map(|(name, level)| shared.enchants.knockback(name, *level))
            .sum();
        let knockback = self
            .players
            .get(&id)
            .map_or(0.0, |p| self.attribute(p, "minecraft:attack_knockback"));
        let rush = self.players.get(&id).is_some_and(|p| p.sprinting) && swing.scale > 0.9;
        let power = (knockback + f64::from(bonus)) / 2.0 + if rush { RUSH } else { 0.0 };
        if power > 0.0 {
            let (sin, cos) = swing.facing;
            self.shove(entity, &mut mob, power, sin, -cos);
            if let Some(player) = self.players.get_mut(&id) {
                player.sprinting = false;
            }
        }
        mob.ignite(self.ignition(&swing.enchantments));
        let (centre, size) = (mob.position(), mob.dimensions(kind));
        let lost = health - mob.health;
        self.mobs.insert(entity, mob);
        self.damage_stat(id, "damage_dealt", lost);

        if sweep {
            self.sweep(
                id,
                (None, Some(entity)),
                (centre, size),
                swing,
                foe,
                service,
            );
        }
        if critical {
            self.sound_at(at, "minecraft:entity.player.attack.crit", 1.0, 1.0, None);
            self.animate_hit(id, entity, CRITICAL);
        } else if !sweep {
            let sound = if swing.scale > 0.9 {
                "minecraft:entity.player.attack.strong"
            } else {
                "minecraft:entity.player.attack.weak"
            };
            self.sound_at(at, sound, 1.0, 1.0, None);
        }
        if swing.magic > 0.0 || against > 0.0 {
            self.animate_hit(id, entity, MAGIC_CRITICAL);
        }
        if lost > 2.0 {
            let middle = [centre[0], centre[1] + size.1 * 0.5, centre[2]];
            let spread = [0.1, 0.0, 0.1];
            let count = (lost * 0.5) as i32;
            self.particles("minecraft:damage_indicator", middle, spread, 0.2, count);
        }
        if let Some(player) = self.players.get_mut(&id)
            && !player.creative()
        {
            player.vitals.exhaust(0.1);
        }
    }

    /// Размах задевает и существ рядом с целью.
    fn sweep_mobs(
        &mut self,
        id: u64,
        spare: Option<i32>,
        (centre, size): ([f64; 3], (f64, f64)),
        (at, damage): ([f64; 3], f32),
        swing: &Swing,
        service: &ChunkService,
    ) {
        let near = self.mobs.around(at.map(|v| v - 3.0), at.map(|v| v + 3.0));
        let (sin, cos) = swing.facing;
        for entity in near {
            // своих по команде размах не задевает
            let own = self.mob_uuid(entity);
            if Some(entity) == spare || own.is_some_and(|mob| self.sides_with(mob, id)) {
                continue;
            }
            let Some(mut mob) = self.mobs.remove(&entity) else {
                continue;
            };
            let shared = self.shared;
            let kind = shared.kinds.get(mob.kind);
            let apart: f64 = (0..3).map(|a| (mob.position()[a] - at[a]).powi(2)).sum();
            let other = mob.dimensions(kind);
            let extra = self.against(&swing.enchantments, kind.id) * swing.scale;
            let blow = Blow {
                player: Some(id),
                from: Some(at),
                kind: None,
            };
            if apart < 9.0
                && beside(centre, size, mob.position(), other)
                && self.harm_mob(entity, &mut mob, damage + extra, blow, true, service)
            {
                self.shove(entity, &mut mob, KNOCKBACK, sin, -cos);
                mob.ignite(self.ignition(&swing.enchantments));
            }
            self.mobs.insert(entity, mob);
        }
    }

    /// Добавка чар против вида существа.
    pub(super) fn against(&self, enchantments: &[(String, i32)], kind: i32) -> f32 {
        let registries = &self.shared.registries;
        let fits = |tag: &str| {
            let list = registries.tag("entity_type", tag);
            list.is_some_and(|l| l.contains(&kind))
        };
        enchantments
            .iter()
            .map(|(name, level)| self.shared.enchants.damage_against(name, *level, fits))
            .sum()
    }

    /// На сколько тиков поджигают чары оружия.
    pub(super) fn ignition(&self, enchantments: &[(String, i32)]) -> i32 {
        let seconds: f32 = enchantments
            .iter()
            .map(|(name, level)| self.shared.enchants.ignite(name, *level))
            .sum();
        (seconds * 20.0) as i32
    }

    /// Что срабатывает после попадания (`post_attack`): шипы жертвы и поджог от оружия.
    pub(super) fn after_hit(
        &mut self,
        id: u64,
        victim: u64,
        enchantments: &[(String, i32)],
        service: &ChunkService,
    ) {
        self.prickle(victim, id, service);
        let ticks = self.ignition(enchantments);
        if ticks > 0
            && let Some(target) = self.players.get_mut(&victim)
            && !target.creative()
        {
            target.vitals.ignite(ticks);
        }
    }

    /// Шипы: каждая такая вещь жертвы может уколоть бившего и изнашивается сама.
    fn prickle(&mut self, victim: u64, id: u64, service: &ChunkService) {
        let Some(wearer) = self.players.get(&victim) else {
            return;
        };
        let mut found = Vec::new();
        for at in gear_slots(wearer) {
            let Some(stack) = &wearer.inventory[at] else {
                continue;
            };
            for (name, level) in self.shared.loot.enchantments(stack) {
                if let Some(thorns) = self.shared.enchants.thorns(&name, level) {
                    found.push((at, thorns));
                }
            }
        }
        if found.is_empty() {
            return;
        }
        let attacker = Attacker {
            id: Some(victim),
            entity: wearer.entity_id,
            position: wearer.position,
        };
        let foe = Foe {
            name: wearer.name.clone().into(),
            weapon: self.signature(wearer.inventory[HOTBAR + wearer.held].as_ref()),
            at: self.game_time,
        };
        for (slot, thorns) in found {
            if self.random.next_float() >= thorns.chance {
                continue;
            }
            let damage = thorns.min + self.random.next_float() * (thorns.max - thorns.min);
            if let Some(player) = self.players.get_mut(&id) {
                player.vitals.foe = Some(foe.clone());
            }
            if self.strike(id, Cause::Thorns, damage, Some(attacker), service) == Some(true) {
                self.send_motion(id);
            }
            self.wear(victim, slot, thorns.wear);
        }
    }

    /// `dealDefaultKnockback` и `indicateDamage`: толчок от ударившего и наклон камеры, если
    /// удар не принял щит.
    pub(super) fn repel(&mut self, id: u64, from: [f64; 3], tilt: bool) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let (xd, zd) = (from[0] - player.position[0], from[2] - player.position[2]);
        self.knock(id, KNOCKBACK, xd, zd);
        if tilt && let Some(player) = self.players.get(&id) {
            let yaw = zd.atan2(xd).to_degrees() as f32 - player.rotation.0;
            player
                .out
                .packet(play::hurt_animation(player.entity_id, yaw));
        }
    }

    /// `LivingEntity.knockback`: скорость пополам и толчок в сторону от `(xd, zd)`.
    pub(super) fn knock(&mut self, id: u64, power: f64, mut xd: f64, mut zd: f64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let power = power * (1.0 - self.attribute(player, "minecraft:knockback_resistance"));
        if power <= 0.0 {
            return;
        }
        while xd * xd + zd * zd < 1.0e-5 {
            xd = (self.random.next_double() - self.random.next_double()) * 0.01;
            zd = (self.random.next_double() - self.random.next_double()) * 0.01;
        }
        let length = (xd * xd + zd * zd).sqrt();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let on_ground = player.on_ground;
        let [vx, vy, vz] = player.combat.velocity;
        let up = if on_ground {
            (vy / 2.0 + power).min(0.4)
        } else {
            vy
        };
        player.combat.velocity = [
            vx / 2.0 - xd / length * power,
            up,
            vz / 2.0 - zd / length * power,
        ];
    }

    /// Добавка к скорости от отдачи лука (`Entity.push`).
    pub(super) fn push_player(&mut self, id: u64, push: [f64; 3]) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        for (v, add) in player.combat.velocity.iter_mut().zip(push) {
            *v += add;
        }
        self.send_motion(id);
    }

    /// Скорость игрока ему самому и тем, кто его видит.
    pub(super) fn send_motion(&self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let packet = play::set_entity_motion(player.entity_id, player.combat.velocity);
        player.out.packet(packet.clone());
        self.send_to_watchers(id, &packet);
    }

    /// Всплеск крита над целью: его видят бивший и те, кто видит бившего.
    pub(super) fn animate_hit(&self, id: u64, target: i32, action: u8) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let packet = play::animate(target, action);
        player.out.packet(packet.clone());
        self.send_to_watchers(id, &packet);
    }

    /// Звук игрока в точке мира.
    pub(super) fn sound_at(
        &mut self,
        at: [f64; 3],
        name: &str,
        volume: f32,
        pitch: f32,
        except: Option<u64>,
    ) {
        self.sound_from(at, name, PLAYERS_SOURCE, volume, pitch, except);
    }

    /// Звук в точке мира из названного `SoundSource`.
    pub(super) fn sound_from(
        &mut self,
        at: [f64; 3],
        name: &str,
        source: i32,
        volume: f32,
        pitch: f32,
        except: Option<u64>,
    ) {
        let Ok(sound) = self.shared.registries.id("sound_event", name) else {
            return;
        };
        let seed = self.random.next_long();
        let packet = play::sound(sound, source, at, volume, pitch, seed);
        self.send_near_except(at, SOUND_RANGE, except, &packet);
    }

    pub(super) fn particles(
        &self,
        name: &str,
        at: [f64; 3],
        spread: [f32; 3],
        speed: f32,
        count: i32,
    ) {
        let Ok(particle) = self.shared.registries.id("particle_type", name) else {
            return;
        };
        let packet = play::level_particles(particle, at, spread, speed, count);
        self.send_near(at, PARTICLE_RANGE, &packet);
    }

    /// Подписанное оружие в сообщении о смерти (`ItemStack.getDisplayName`).
    pub(super) fn signature(&self, stack: Option<&Stack>) -> Option<Text> {
        let name = match self.shared.item_table.custom_name(stack?)? {
            Tag::String(text) => text,
            compound => match compound.get("text")? {
                Tag::String(text) => text.clone(),
                _ => return None,
            },
        };
        let mut name = Text::literal(name);
        name.italic = true;
        Some(Text::translate("chat.square_brackets", vec![name]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gap_is_measured_to_the_nearest_side() {
        let body = (0.6, 1.8);
        assert_eq!(gap([0.0, 1.62, 0.0], [0.0, 0.0, 0.0], body), 0.0);
        assert!((gap([3.3, 1.0, 0.0], [0.0, 0.0, 0.0], body) - 3.0).abs() < 1e-9);
        assert!((gap([0.0, 4.8, 0.0], [0.0, 0.0, 0.0], body) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn a_shield_faces_where_its_owner_looks() {
        let at = [0.0; 3];
        // взгляд на юг (плюс по z)
        assert!(facing_angle(0.0, at, [0.0, 0.0, 2.0]) < 1e-9);
        assert!((facing_angle(0.0, at, [0.0, 0.0, -2.0]) - std::f64::consts::PI).abs() < 1e-9);
        assert!(facing_angle(0.0, at, [2.0, 0.0, 0.1]) < std::f64::consts::FRAC_PI_2);
        assert!(facing_angle(90.0, at, [-2.0, 0.0, 0.0]) < 1e-9);
    }

    #[test]
    fn sweeping_reaches_a_block_around_the_target() {
        let body = (0.6, 1.8);
        let main = [0.0, 0.0, 0.0];
        assert!(beside(main, body, [1.5, 0.0, 0.0], body));
        assert!(!beside(main, body, [1.7, 0.0, 0.0], body));
        assert!(!beside(main, body, [0.0, 2.1, 0.0], body));
    }

    #[test]
    fn a_jump_is_remembered_until_the_ground() {
        let mut combat = Combat::default();
        combat.jump(0.42, None);
        assert_eq!(combat.velocity, [0.0, 0.42, 0.0]);
        combat.travel([0.0; 3], [0.0, -0.5, 0.0], false, false);
        assert_eq!(combat.fall, 0.5);
        combat.travel([0.0; 3], [0.0; 3], true, false);
        assert_eq!((combat.velocity[1], combat.fall), (0.0, 0.0));
    }
}
