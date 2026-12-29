//! Слизни и магмовые кубы (`AbstractCubeMob`): передвигаются только прыжками, ранят
//! касанием, растут вместе с размером и после смерти распадаются на меньших.

use column_worldgen::random::{LegacyRandom, Random};
use column_worldgen::service::ChunkService;

use super::super::health::{Attacker, Cause};
use super::super::{Game, chunk_of};
use super::{HOSTILE_SOUNDS, JUMP, MELEE, Mob, Wish, facing, scaled, squared, turn};
use crate::Shared;
use crate::mobs::Kind;
use crate::placement::Pos;

/// Как часто сидящий куб выбирает цель.
const LOOK_PERIOD: i32 = 10;
/// Выше или ниже этого игрока куб не замечает.
const SIGHT_HEIGHT: f64 = 4.0;
/// `SURFACE_SLIME_SPAWN_CHANCE` по фазам луны, начиная с полной.
const MOON: [f32; 8] = [0.5, 0.375, 0.25, 0.125, 0.0, 0.125, 0.25, 0.375];
const SLIME_SALT: i64 = 987_234_911;

/// `WorldgenRandom.seedSlimeChunk`: каждый десятый чанк пускает слизней под землей.
fn slime_chunk(x: i32, z: i32, seed: i64) -> bool {
    let value = seed
        .wrapping_add(i64::from(x.wrapping_mul(x).wrapping_mul(4_987_142)))
        .wrapping_add(i64::from(x.wrapping_mul(5_947_611)))
        .wrapping_add(i64::from(z.wrapping_mul(z)).wrapping_mul(4_392_871))
        .wrapping_add(i64::from(z.wrapping_mul(389_711)))
        ^ SLIME_SALT;
    LegacyRandom::new(value).next_int_bounded(10) == 0
}

impl Mob {
    /// Новый размер со здоровьем под него.
    pub(super) fn resize(&mut self, size: i32, kind: &Kind) {
        if kind.cube() {
            self.size = size.clamp(1, 127) as u8;
            self.health = self.max_health(kind);
        }
    }

    pub(super) fn max_health(&self, kind: &Kind) -> f32 {
        if kind.cube() {
            f32::from(self.size) * f32::from(self.size)
        } else {
            kind.health
        }
    }

    pub(super) fn armor(&self, kind: &Kind, shared: &Shared) -> f32 {
        if self.body.is_some() {
            kind.armor + self.plated(shared).0
        } else if kind.magma() {
            f32::from(self.size) * 3.0
        } else {
            kind.armor
        }
    }

    pub(super) fn jump_power(&self, kind: &Kind) -> f64 {
        if kind.magma() {
            JUMP + f64::from(self.size) * 0.1
        } else {
            JUMP
        }
    }
}

impl Game<'_> {
    /// `setSpawnSize`: 1, 2 или 4. На сложной изредка крупнее: местной сложности у сервера
    /// нет, взята та, что в новом мире.
    pub(super) fn spawn_size(&mut self) -> i32 {
        let special = if self.shared.difficulty() == 3 {
            0.125
        } else {
            0.0
        };
        let mut scale = self.random.next_int_bounded(3);
        if scale < 2 && self.random.next_float() < 0.5 * special {
            scale += 1;
        }
        1 << scale
    }

    pub(super) fn cube_voice(&mut self, mob: &Mob, kind: &Kind, what: &str) {
        let tiny = mob.size <= 1;
        // у магмового куба прыжок один на все размеры
        let small = tiny && !(kind.magma() && what == "jump");
        let name = if small {
            kind.sound(&format!("{what}_small"))
        } else {
            kind.sound(what)
        };
        let spread = (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0;
        let pitch = match what {
            "squish" => spread / 0.8,
            _ => spread * if tiny { 1.4 } else { 0.8 },
        };
        let volume = 0.4 * f32::from(mob.size);
        self.sound_from(mob.position, &name, HOSTILE_SOUNDS, volume, pitch, None);
    }

    /// Тик прыгуна: выбрать направление, дождаться прыжка и ранить того, кого касается.
    pub(super) fn hop(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> Wish {
        if let Some(target) = mob.brain.target {
            let limit = kind.follow.max(16.0).powi(2);
            let kept = self
                .prey(target)
                .is_some_and(|at| squared(at, mob.position) <= limit);
            if !kept {
                mob.brain.target = None;
            }
        }
        if mob.brain.target.is_none() && (mob.age + id) % LOOK_PERIOD == 0 {
            mob.brain.target = self.look_for_prey(mob, kind).filter(|&found| {
                self.prey(found)
                    .is_some_and(|at| (at[1] - mob.position[1]).abs() <= SIGHT_HEIGHT)
            });
        }
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        match prey {
            Some((target, at)) => {
                let (yaw, _) = facing(mob.position, at);
                mob.brain.heading = turn(mob.yaw, yaw, 10.0);
                self.cube_touch(id, mob, kind, target, at, service);
            }
            None => {
                mob.brain.turning -= 1;
                if mob.brain.turning <= 0 {
                    mob.brain.turning = 40 + self.random.next_int_bounded(60);
                    mob.brain.heading = self.random.next_int_bounded(360) as f32;
                }
            }
        }
        mob.yaw = turn(mob.yaw, mob.brain.heading, 90.0);
        mob.head = mob.yaw;
        // шлепок при приземлении
        if mob.on_ground && mob.brain.airborne {
            self.cube_voice(mob, kind, "squish");
        }
        mob.brain.airborne = !mob.on_ground;

        let afloat = self.wading(mob, kind);
        let mut speed = f64::from(0.2 + 0.1 * f32::from(mob.size));
        let mut jump = false;
        if afloat {
            speed *= 1.2;
            jump = self.random.next_float() < 0.8;
        } else if mob.on_ground {
            mob.brain.crouch -= 1;
            if mob.brain.crouch < 0 {
                let mut delay = self.random.next_int_bounded(20) + 10;
                if kind.magma() {
                    delay *= 4;
                }
                if prey.is_some() {
                    delay /= 3;
                }
                mob.brain.crouch = delay;
                jump = true;
                self.cube_voice(mob, kind, "jump");
            } else {
                speed = 0.0;
            }
        }
        Wish {
            speed,
            jump,
            strafe: None,
        }
    }

    /// В воде или лаве хотя бы ногами.
    fn wading(&self, mob: &Mob, kind: &Kind) -> bool {
        let (min, max) = mob.bounds(kind);
        let (min, max) = (min.map(|a| a + 0.001), max.map(|a| a - 0.001));
        let [water, lava] = self.wade_box(min, max, mob.position[1], &mut [0.0; 3]);
        water.height > 0.0 || lava.height > 0.0
    }

    /// Мелкий слизень не ранит, магмовый куб ранит любой.
    fn cube_touch(
        &mut self,
        id: i32,
        mob: &Mob,
        kind: &Kind,
        target: u64,
        at: [f64; 3],
        service: &ChunkService,
    ) {
        let magma = kind.magma();
        if mob.size <= 1 && !magma {
            return;
        }
        let player = &self.players[&target];
        let (width, height) = player.size();
        let eyes = [at[0], at[1] + player.eye_height(), at[2]];
        let (own_width, own_height) = mob.dimensions(kind);
        let reach = own_width / 2.0 + MELEE + width / 2.0;
        let [x, y, z] = mob.position;
        let close = (at[0] - x).abs() < reach
            && (at[2] - z).abs() < reach
            && at[1] < y + own_height
            && at[1] + height > y;
        if !close || !self.sees(mob.eyes(kind), eyes) {
            return;
        }
        let base = f32::from(mob.size) + if magma { 2.0 } else { 0.0 };
        let damage = scaled(base, self.shared.difficulty());
        let attacker = Attacker {
            id: None,
            entity: id,
            position: mob.position,
        };
        self.remember_mob(target, mob.title(kind));
        if self
            .strike(target, Cause::Mob, damage, Some(attacker), service)
            .is_some()
        {
            let pitch = (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0;
            self.sound_from(
                mob.position,
                "minecraft:entity.slime.attack",
                HOSTILE_SOUNDS,
                1.0,
                pitch,
                None,
            );
        }
    }

    /// Погибший крупнее единицы распадается на два-четыре куба вдвое меньше.
    pub(super) fn split(&mut self, from: &Mob) {
        let shared = self.shared;
        let kind = shared.kinds.get(from.kind);
        if !kind.cube() {
            return;
        }
        let offset = from.dimensions(kind).0 / 2.0;
        for i in 0..2 + self.random.next_int_bounded(3) {
            let shift = |n: i32| (f64::from(n) - 0.5) * offset;
            let [x, y, z] = from.position;
            let at = [x + shift(i % 2), y + 0.5, z + shift(i / 2)];
            let uuid = self.new_uuid();
            let yaw = self.random.next_float() * 360.0 - 180.0;
            let mut cube = Mob::new(from.kind, kind, uuid, at, yaw);
            cube.resize(i32::from(from.size / 2), kind);
            cube.persistent = from.persistent;
            cube.tags.clone_from(&from.tags);
            self.mobs.insert(shared.entity_id(), cube);
        }
    }

    /// Правила появления слизня: болото ночью при луне или свой чанк под землей.
    pub(in crate::game) fn slime_spot(&mut self, at: Pos) -> bool {
        let (x, y, z) = at;
        if y > 50 && y < 70 && self.biome_at(at).ends_with("swamp") {
            let phase = self.day_time().div_euclid(24_000).rem_euclid(8) as usize;
            if self.random.next_float() < MOON[phase] {
                let (sky, block) = self.light_at(at);
                let brightness = (i32::from(sky) - self.sky_darken()).max(i32::from(block));
                if brightness <= self.random.next_int_bounded(8) {
                    return true;
                }
            }
        }
        let (cx, cz) = chunk_of([f64::from(x), f64::from(y), f64::from(z)]);
        self.random.next_int_bounded(10) == 0
            && slime_chunk(cx, cz, self.shared.world.seed)
            && y < 40
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slime_chunks_match_vanilla() {
        // снято с `WorldgenRandom.seedSlimeChunk`: чанки по порядку перебора x = -3000..,
        // z = x * n
        let cases: [(i64, [(i32, i32); 6]); 3] = [
            (
                0,
                [
                    (-2979, -2979),
                    (-2972, -20804),
                    (-2958, -20706),
                    (-2951, -11804),
                    (-2916, -11664),
                    (-2832, -19824),
                ],
            ),
            (
                12345,
                [
                    (-2993, -11972),
                    (-2979, -2979),
                    (-2951, -2951),
                    (-2930, -20510),
                    (-2923, -2923),
                    (-2895, -2895),
                ],
            ),
            (
                -9_876_543_210,
                [
                    (-2979, -2979),
                    (-2944, -11776),
                    (-2930, -11720),
                    (-2867, -20069),
                    (-2846, -11384),
                    (-2797, -19579),
                ],
            ),
        ];
        for (seed, expected) in cases {
            let mut found = Vec::new();
            for x in (-3000..3000).step_by(7) {
                for n in [1, 4, 7] {
                    if found.len() < 6 && slime_chunk(x, x * n, seed) {
                        found.push((x, x * n));
                    }
                }
            }
            assert_eq!(found, expected, "зерно {seed}");
        }
    }
}
