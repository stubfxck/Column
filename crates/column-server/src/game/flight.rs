//! Полет на элитрах и ракеты фейерверка (`LivingEntity.updateFallFlying`,
//! `FireworkRocketEntity`), а заодно надевание щелчком.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::actions::chunk_of_block;
use super::entities::{angle, flags};
use super::health::Cause;
use super::mobs::Blow;
use super::projectiles::enters;
use super::survival::SPECTATOR;
use super::tnt::Body;
use super::{Game, Player, chunk_of, ticking};
use crate::items::Stack;

const ROCKET: &str = "minecraft:firework_rocket";
/// `EntityEvent.FIREWORKS_EXPLODE`.
const EXPLODES: u8 = 17;
/// Слышно ли запуск и видно ли ракету: `clientTrackingRange` в четыре чанка.
const ROCKET_RANGE: f64 = 64.0;
/// Разброс ракеты в стороны при запуске.
const DRIFT: f64 = 0.002297;
/// Куда могут надеваться крылья: грудь, голова, ноги, ступни.
const WORN: [usize; 4] = [6, 5, 7, 8];

/// Ракета в воздухе.
pub(super) struct Rocket {
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    stack: Stack,
    /// Номер сущности запустившего.
    owner: i32,
    /// Игрок, которого она несет.
    rider: Option<u64>,
    /// Выпущена под углом: летит прямо и не разгоняется.
    angled: bool,
    life: i32,
    lifetime: i32,
    watchers: BTreeSet<u64>,
}

pub(super) type Rockets = BTreeMap<i32, Rocket>;

/// Как запускают ракету.
pub(super) enum Launch {
    /// Вверх с места.
    Up,
    /// Несет игрока.
    Carrying(u64),
    /// Под углом с этой скоростью.
    Aimed([f64; 3]),
}

impl Game<'_> {
    /// Ячейка с крыльями, на которых можно планировать прямо сейчас (`canGlide`).
    fn wings(&self, player: &Player) -> Option<usize> {
        let held = player.on_ground
            || player.riding.is_some()
            || player.flying
            || player.game_mode == SPECTATOR
            || !player.vitals.alive()
            || self.amplifier(player, "minecraft:levitation").is_some();
        if held {
            return None;
        }
        WORN.into_iter().find(|&slot| {
            let stack = player.inventory[slot].as_ref();
            stack.is_some_and(|s| self.shared.item_table.glides(s, slot))
        })
    }

    /// Начинает или прекращает полет; свой клиент узнает об этом сразу.
    fn set_gliding(&mut self, id: u64, gliding: bool) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.gliding = gliding;
        player.glide = 0;
        let data = [EntityData::SharedFlags(flags(player))];
        player
            .out
            .packet(play::set_entity_data(player.entity_id, &data));
    }

    /// Прыжок в падении (`tryToStartFallFlying`); отказ сбивает и то, что клиент себе вообразил.
    pub(super) fn start_gliding(&mut self, id: u64) {
        let wet = self.surroundings(id).water;
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let starts = !player.gliding && !wet && self.wings(player).is_some();
        self.set_gliding(id, starts);
    }

    /// Крылья изнашиваются в полете, а на земле складываются.
    pub(super) fn tick_gliding(&mut self) {
        let flying = self.players.iter().filter(|p| p.1.gliding);
        let flying: Vec<u64> = flying.map(|p| *p.0).collect();
        for id in flying {
            let Some(slot) = self.players.get(&id).and_then(|p| self.wings(p)) else {
                self.set_gliding(id, false);
                continue;
            };
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            player.glide += 1;
            // раз в секунду
            if player.glide % 20 == 0 {
                self.wear(id, slot, 1);
            }
        }
    }

    /// Удар о стену в полете (`handleFallFlyingCollisions`): чем резче встали, тем больнее.
    pub(super) fn glide_into_wall(&mut self, id: u64, from: [f64; 3], service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let speed = (player.position[0] - from[0]).hypot(player.position[2] - from[2]);
        let before = std::mem::replace(&mut player.speed, speed);
        if !player.gliding || !player.bumped {
            return;
        }
        let damage = ((before - speed) * 10.0 - 3.0) as f32;
        if damage <= 0.0 {
            return;
        }
        let at = player.position;
        let size = if damage > 4.0 { "big" } else { "small" };
        let sound = format!("minecraft:entity.player.{size}_fall");
        self.sound_at(at, &sound, 1.0, 1.0, None);
        if let Some(&kind) = self.shared.damage_types.get("minecraft:fly_into_wall") {
            self.hurt(id, Cause::named(kind, false), damage, service);
        }
    }

    /// Ракета из руки (`FireworkRocketItem.use`): только в полете.
    pub(super) fn use_rocket(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = player.inventory[slot].as_ref();
        let rocket = held.filter(|s| self.shared.item_table.name(s.item) == ROCKET);
        let Some(mut stack) = rocket.filter(|_| player.gliding).cloned() else {
            return false;
        };
        stack.count = 1;
        let (at, owner) = (player.position, player.entity_id);
        self.launch_rocket(stack, at, owner, Launch::Carrying(id));
        self.used_slot(id, slot);
        self.consume(id, slot);
        true
    }

    /// Ракета, поставленная щелчком по грани блока (`useOn`).
    pub(super) fn place_rocket(&mut self, id: u64, slot: usize, point: [f64; 3]) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = player.inventory[slot].as_ref();
        let rocket = held.filter(|s| self.shared.item_table.name(s.item) == ROCKET);
        let Some(mut stack) = rocket.filter(|_| !player.gliding).cloned() else {
            return false;
        };
        stack.count = 1;
        let owner = player.entity_id;
        self.launch_rocket(stack, point, owner, Launch::Up);
        self.consume(id, slot);
        true
    }

    pub(super) fn launch_rocket(
        &mut self,
        stack: Stack,
        position: [f64; 3],
        owner: i32,
        way: Launch,
    ) {
        let flight = 1 + self.shared.item_table.fireworks(&stack).flight;
        let random = &mut self.random;
        let lifetime = 10 * flight + random.next_int_bounded(6) + random.next_int_bounded(7);
        let (rider, velocity, angled) = match way {
            Launch::Aimed(velocity) => (None, velocity, true),
            other => {
                let x = random.triangle(0.0, DRIFT);
                let z = random.triangle(0.0, DRIFT);
                let rider = match other {
                    Launch::Carrying(id) => Some(id),
                    _ => None,
                };
                (rider, [x, 0.05, z], false)
            }
        };
        let uuid = self.new_uuid();
        let id = self.shared.entity_id();
        let rocket = Rocket {
            uuid,
            position,
            velocity,
            stack,
            owner,
            rider,
            angled,
            life: 0,
            lifetime,
            watchers: BTreeSet::new(),
        };
        self.rockets.insert(id, rocket);
        self.sync_rocket(id);
    }

    pub(super) fn tick_rockets(&mut self, service: &ChunkService) {
        let ids: Vec<i32> = self.rockets.keys().copied().collect();
        for id in ids {
            let Some(mut rocket) = self.rockets.remove(&id) else {
                continue;
            };
            let runs = self.running && ticking(&self.slots, chunk_of(rocket.position));
            if runs && !self.fly_rocket(id, &mut rocket, service) {
                self.send_to_all(&rocket.watchers, &play::remove_entities(&[id]));
                continue;
            }
            self.rockets.insert(id, rocket);
            self.sync_rocket(id);
        }
    }

    /// Тик ракеты; `false`, когда она взорвалась.
    fn fly_rocket(&mut self, id: i32, rocket: &mut Rocket, service: &ChunkService) -> bool {
        let explosive = !self
            .shared
            .item_table
            .fireworks(&rocket.stack)
            .explosions
            .is_empty();
        let mut burst = false;
        if rocket.life == 0 {
            let sound = "minecraft:entity.firework_rocket.launch";
            self.sound_at(rocket.position, sound, 3.0, 1.0, None);
        }
        if let Some(rider) = rocket.rider {
            // своего игрока разгоняет его клиент, серверу остается нести ракету с ним
            let Some(player) = self.players.get(&rider) else {
                return false;
            };
            rocket.position = player.position;
        } else {
            // прямое попадание взрывает пущенную под углом сразу
            if rocket.angled
                && let Some(at) = self.rocket_meets(rocket)
            {
                rocket.position = at;
                self.explode_rocket(id, rocket, service);
                return false;
            }
            if !rocket.angled {
                let v = &mut rocket.velocity;
                (v[0], v[1], v[2]) = (v[0] * 1.15, v[1] + 0.04, v[2] * 1.15);
            }
            for axis in [1, 0, 2] {
                let mut next = rocket.position;
                next[axis] += rocket.velocity[axis];
                let low = [next[0] - 0.125, next[1], next[2] - 0.125];
                let high = [next[0] + 0.125, next[1] + 0.25, next[2] + 0.125];
                if self.obstructed(low, high) {
                    burst |= explosive;
                } else {
                    rocket.position = next;
                }
            }
        }
        rocket.life += 1;
        if burst || rocket.life > rocket.lifetime {
            self.explode_rocket(id, rocket, service);
            return false;
        }
        true
    }

    /// Где пущенная под углом ракета на этом тике наткнется на кого-нибудь.
    fn rocket_meets(&self, rocket: &Rocket) -> Option<[f64; 3]> {
        let from = rocket.position;
        let to: [f64; 3] = std::array::from_fn(|a| from[a] + rocket.velocity[a]);
        let margin = (f64::from(rocket.life - 2) / 20.0).clamp(0.0, 0.3);
        let hit = |min: [f64; 3], max: [f64; 3]| {
            enters(from, to, min.map(|v| v - margin), max.map(|v| v + margin))
        };
        let players = self.players.values().filter(|p| {
            !p.won && p.vitals.alive() && p.game_mode != SPECTATOR && p.entity_id != rocket.owner
        });
        let players = players.filter_map(|p| {
            let [x, y, z] = p.position;
            let (width, height) = p.size();
            let half = width / 2.0;
            hit([x - half, y, z - half], [x + half, y + height, z + half])
        });
        let low: [f64; 3] = std::array::from_fn(|a| from[a].min(to[a]) - 3.0);
        let high: [f64; 3] = std::array::from_fn(|a| from[a].max(to[a]) + 3.0);
        let mobs = self.mobs_around(low, high).into_iter();
        let mobs = mobs.filter_map(|id| {
            let (min, max) = self.mob_box(id)?;
            hit(min, max)
        });
        let nearest = players.chain(mobs).min_by(f64::total_cmp)?;
        Some(std::array::from_fn(|a| {
            from[a] + rocket.velocity[a] * nearest
        }))
    }

    /// Взрыв: клиенты рисуют его сами, а звездочки еще и ранят вокруг.
    fn explode_rocket(&mut self, id: i32, rocket: &Rocket, service: &ChunkService) {
        self.send_to_all(&rocket.watchers, &play::entity_event(id, EXPLODES));
        let stars = self.shared.item_table.fireworks(&rocket.stack).explosions;
        let Some(&kind) = self.shared.damage_types.get("minecraft:fireworks") else {
            return;
        };
        if stars.is_empty() {
            return;
        }
        let amount = 5.0 + 2.0 * stars.len() as f32;
        let cause = Cause::named(kind, false);
        if let Some(rider) = rocket.rider {
            self.hurt(rider, cause, amount, service);
        }
        let from = rocket.position;
        // урон слабеет с расстоянием и не проходит сквозь стены
        let reach = |game: &Self, at: [f64; 3], height: f64| {
            let away: f64 = (0..3).map(|a| (at[a] - from[a]).powi(2)).sum();
            let seen = || {
                [0.0, 0.5].iter().any(|part| {
                    let to = [at[0], at[1] + height * part, at[2]];
                    game.sees(from, to)
                })
            };
            (away <= 25.0 && seen()).then(|| amount * ((5.0 - away.sqrt()) / 5.0).sqrt() as f32)
        };
        let players: Vec<(u64, f32)> = self
            .players
            .iter()
            .filter(|p| Some(*p.0) != rocket.rider)
            .filter_map(|(&other, p)| Some((other, reach(self, p.position, p.size().1)?)))
            .collect();
        for (other, damage) in players {
            self.hurt(other, cause, damage, service);
        }
        let low = from.map(|v| v - 5.0);
        let high = from.map(|v| v + 5.0);
        for target in self.blast_mobs(low, high) {
            let Body::Mob(mob) = target.body else {
                continue;
            };
            let height = target.max[1] - target.min[1];
            let Some(damage) = reach(self, target.position, height) else {
                continue;
            };
            let Some(mut hit) = self.mobs.remove(&mob) else {
                continue;
            };
            let blow = Blow {
                player: rocket.rider,
                from: Some(from),
                kind: Some("minecraft:fireworks"),
            };
            self.harm_mob(mob, &mut hit, damage, blow, true, service);
            self.mobs.insert(mob, hit);
        }
    }

    fn sync_rocket(&mut self, id: i32) {
        let limit = self.shared.config.view_distance.max(2);
        let kind = self.shared.registries.id("entity_type", ROCKET);
        let rider = self.rockets.get(&id).and_then(|r| r.rider);
        let rider = rider
            .and_then(|p| self.players.get(&p))
            .map(|p| p.entity_id);
        let (Some(rocket), Ok(kind)) = (self.rockets.get_mut(&id), kind) else {
            return;
        };
        let chunk = chunk_of_block((
            rocket.position[0].floor() as i32,
            rocket.position[1].floor() as i32,
            rocket.position[2].floor() as i32,
        ));
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let range = ROCKET_RANGE.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - rocket.position[0];
                let dz = p.position[2] - rocket.position[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        // прицепленную клиент ведет сам за несущим
        let moved = (rider.is_none() && rocket.life % 10 == 0).then(|| {
            let turn = (0.0, 0.0);
            play::entity_position_sync(id, rocket.position, rocket.velocity, turn, false)
        });
        for viewer in rocket.watchers.difference(&now) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::remove_entities(&[id]));
            }
        }
        for viewer in &now {
            let Some(other) = self.players.get(viewer) else {
                continue;
            };
            if rocket.watchers.contains(viewer) {
                if let Some(packet) = &moved {
                    other.out.packet(packet.clone());
                }
                continue;
            }
            other.out.packet(play::bundle_delimiter());
            other.out.packet(play::add_entity(&play::AddEntity {
                entity_id: id,
                uuid: rocket.uuid,
                kind,
                position: rocket.position,
                velocity: rocket.velocity,
                pitch: angle(0.0),
                yaw: angle(0.0),
                head_yaw: 0,
                data: rocket.owner,
            }));
            let mut data = vec![EntityData::Item(rocket.stack.wire())];
            if rider.is_some() {
                data.push(EntityData::RocketRider(rider));
            }
            if rocket.angled {
                data.push(EntityData::RocketAngled(true));
            }
            other.out.packet(play::set_entity_data(id, &data));
            other.out.packet(play::bundle_delimiter());
        }
        rocket.watchers = now;
    }

    /// Щелчок вещью надевает ее, а надетую берет в руку (`Equippable.swapWithEquipmentSlot`).
    pub(super) fn swap_in(&mut self, id: u64, hand: usize) -> bool {
        let table = &self.shared.item_table;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(stack) = &player.inventory[hand] else {
            return false;
        };
        let (Some(sound), Some(slot)) =
            (table.swap_sound(stack.item), table.equip_slot(stack.item))
        else {
            return false;
        };
        if slot == hand {
            return false;
        }
        let creative = player.creative();
        let worn = player.inventory[slot].clone();
        let stuck = !creative
            && worn.as_ref().is_some_and(|w| {
                let spells = self.shared.loot.enchantments(w);
                spells.iter().any(|e| e.0 == "minecraft:binding_curse")
            });
        // такое же уже надето: щелчок тратится впустую
        if stuck || worn.as_ref().is_some_and(|w| w.same(stack)) {
            return true;
        }
        let sound = sound.to_string();
        let mut put = stack.clone();
        let mut spare = None;
        let kept = if put.count <= 1 {
            // в творческом на пустое место надевается копия
            match &worn {
                None if creative => Some(put.clone()),
                _ => worn,
            }
        } else {
            let mut rest = put.clone();
            if !creative {
                rest.count -= 1;
            }
            put.count = 1;
            spare = worn;
            Some(rest)
        };
        let at = player.position;
        self.used_slot(id, hand);
        if let Some(player) = self.players.get_mut(&id) {
            player.inventory[slot] = Some(put);
            player.inventory[hand] = kept;
        }
        if let Some(spare) = spare {
            self.give(id, spare);
        }
        self.sound_at(at, &sound, 1.0, 1.0, None);
        self.send_inventory(id);
        true
    }
}
