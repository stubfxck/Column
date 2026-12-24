//! Всполох и гаст: зависает и бьет очередью огненных шаров (`Blaze`), парит и плюется
//! взрывающимся шаром (`Ghast`).

use column_protocol::clientbound::play;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::super::Game;
use super::super::containers::SEEN;
use super::super::projectiles::Flies;
use super::{Blow, Mob, Wish, cell, facing, squared, turn};
use crate::mobs::Kind;

const LOOK_PERIOD: i32 = 10;
/// Выше или ниже этого игрока гаст не замечает.
const GHAST_SIGHT_HEIGHT: f64 = 4.0;
/// Дальше гаст не стреляет.
const GHAST_RANGE: f64 = 64.0;
/// Прибавка к скорости за один толчок: `FLYING_SPEED` на пять третей.
const GHAST_PUSH: f64 = 0.1;
/// Свист перед выстрелом и сам выстрел, клич всполоха.
const GHAST_WARNS: i32 = 1015;
const GHAST_SHOOTS: i32 = 1016;
const BLAZE_SHOOTS: i32 = 1018;

impl Game<'_> {
    fn announce_shot(&mut self, event: i32, at: [f64; 3]) {
        let packet = play::level_event(event, cell(at), 0);
        self.send_near(at, SEEN, &packet);
    }

    /// `Random.triangle`.
    fn triangle(&mut self, mean: f64, spread: f64) -> f64 {
        mean + spread * (self.random.next_double() - self.random.next_double())
    }

    /// Забыть пропавшую цель и присмотреть новую.
    pub(super) fn keep_prey(&mut self, id: i32, mob: &mut Mob, kind: &Kind, height: Option<f64>) {
        if let Some(target) = mob.brain.target {
            let limit = kind.follow.max(16.0).powi(2);
            let kept = self
                .prey(target)
                .is_some_and(|at| squared(at, mob.position) <= limit);
            if !kept {
                mob.brain.target = None;
                mob.brain.path.clear();
            }
        }
        if mob.brain.target.is_none() && (mob.age + id) % LOOK_PERIOD == 0 {
            mob.brain.target = self.look_for_prey(mob, kind).filter(|&found| {
                height.is_none_or(|height| {
                    self.prey(found)
                        .is_some_and(|at| (at[1] - mob.position[1]).abs() <= height)
                })
            });
        }
    }

    /// Тик всполоха: куда идти и когда стрелять. Падает он медленно, а вверх за целью
    /// поднимается сам.
    pub(super) fn blaze(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> Wish {
        self.mutter(mob, kind);
        if !mob.on_ground && mob.velocity[1] < 0.0 {
            mob.velocity[1] *= 0.6;
        }
        mob.brain.hover_in -= 1;
        if mob.brain.hover_in <= 0 {
            mob.brain.hover_in = 100;
            mob.brain.hover = self.triangle(0.5, 6.891);
        }
        // вода всполоху вредит
        let (min, max) = mob.bounds(kind);
        let [water, _] = self.wade_box(min, max, mob.position[1], &mut [0.0; 3]);
        if water.height > 0.0 {
            let around = Blow {
                player: None,
                from: None,
                kind: Some("minecraft:drown"),
            };
            self.harm_mob(id, mob, 1.0, around, false, service);
        }
        self.keep_prey(id, mob, kind, None);
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        let Some((target, at)) = prey else {
            mob.brain.volley = 0;
            mob.brain.unseen = 0;
            return self.roam(mob, kind);
        };
        let player = &self.players[&target];
        let (height, eye) = (player.size().1, player.eye_height());
        let eyes = [at[0], at[1] + eye, at[2]];
        if eyes[1] > mob.eyes(kind)[1] + mob.brain.hover {
            mob.velocity[1] += (0.3 - mob.velocity[1]) * 0.3;
        }
        let visible = self.sees(mob.eyes(kind), eyes);
        mob.brain.unseen = if visible { 0 } else { mob.brain.unseen + 1 };
        mob.brain.reload -= 1;
        let apart = squared(at, mob.position);
        let (yaw, pitch) = facing(mob.eyes(kind), eyes);
        mob.head = turn(mob.head, yaw, 10.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        let toward = Wish {
            speed: kind.speed,
            jump: false,
            strafe: None,
        };
        if apart < 4.0 {
            if !visible {
                return Wish::default();
            }
            if mob.brain.reload <= 0 {
                mob.brain.reload = 20;
                self.bite(id, mob, kind, target, service);
            }
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            return toward;
        }
        if apart < kind.follow * kind.follow && visible {
            if mob.brain.reload <= 0 {
                mob.brain.volley += 1;
                mob.brain.reload = match mob.brain.volley {
                    1 => 60,
                    2..=4 => 6,
                    _ => {
                        mob.brain.volley = 0;
                        100
                    }
                };
                if mob.brain.volley > 1 {
                    let scatter = 2.297 * apart.sqrt().sqrt() * 0.5;
                    let [x, y, z] = mob.position;
                    let middle = y + kind.height / 2.0;
                    let aim = [
                        self.triangle(at[0] - x, scatter),
                        at[1] + height / 2.0 - middle,
                        self.triangle(at[2] - z, scatter),
                    ];
                    self.announce_shot(BLAZE_SHOOTS, mob.position);
                    self.launch_charge(
                        Flies::SmallFireball,
                        mob.uuid,
                        [x, middle + 0.5, z],
                        aim,
                        0,
                    );
                }
            }
            mob.yaw = turn(mob.yaw, yaw, 10.0);
            return Wish::default();
        }
        if mob.brain.unseen < 5 {
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            return toward;
        }
        Wish::default()
    }

    /// Тик гаста целиком: тяжести у него нет, поэтому двигается он здесь же.
    pub(super) fn float_ghast(&mut self, id: i32, mob: &mut Mob, kind: &Kind) {
        self.mutter(mob, kind);
        self.keep_prey(id, mob, kind, Some(GHAST_SIGHT_HEIGHT));
        self.drift(mob, kind);
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        match prey {
            Some((_, at)) if squared(at, mob.position) < GHAST_RANGE * GHAST_RANGE => {
                mob.yaw = facing(mob.position, at).0;
            }
            None => {
                mob.yaw = -(mob.velocity[0].atan2(mob.velocity[2]).to_degrees() as f32);
            }
            Some(_) => {}
        }
        mob.head = mob.yaw;
        self.spit(mob, kind, prey);
    }

    /// `RandomFloatAroundGoal` с `GhastMoveControl` и `travelFlying`.
    fn drift(&mut self, mob: &mut Mob, kind: &Kind) {
        let stale = mob.brain.goal.is_none_or(|goal| {
            let apart = squared(goal, mob.position);
            !(1.0..=3600.0).contains(&apart)
        });
        if stale {
            let at = mob.position;
            let mut goal: [f64; 3] = std::array::from_fn(|a| {
                at[a] + f64::from((self.random.next_float() * 2.0 - 1.0) * 16.0)
            });
            // над поверхностью ниже цели гаста тянет вниз
            let min = self.dimension.vert.min_y;
            let (x, y, z) = cell(goal);
            if self.surface(x, z).is_some_and(|top| top < y && top > min) {
                goal[1] = at[1] - (at[1] - goal[1]).abs();
            }
            mob.brain.goal = Some(goal);
        }
        if let Some(goal) = mob.brain.goal {
            let due = mob.brain.drifting <= 0;
            mob.brain.drifting -= 1;
            if due {
                mob.brain.drifting += self.random.next_int_bounded(5) + 2;
                let travel: [f64; 3] = std::array::from_fn(|a| goal[a] - mob.position[a]);
                let length = travel.iter().map(|v| v * v).sum::<f64>().sqrt();
                let (min, max) = mob.bounds(kind);
                let free = self.collide(min, max, travel);
                if length > 1.0e-7 && (0..3).all(|a| (free[a] - travel[a]).abs() < 1.0e-6) {
                    for (v, way) in mob.velocity.iter_mut().zip(travel) {
                        *v += way / length * GHAST_PUSH;
                    }
                } else {
                    mob.brain.goal = None;
                }
            }
        }
        let (min, max) = mob.bounds(kind);
        let [water, lava] = self.wade_box(min, max, mob.position[1], &mut [0.0; 3]);
        let drag = if water.height > 0.0 {
            0.8
        } else if lava.height > 0.0 {
            0.5
        } else {
            0.91
        };
        let moved = self.collide(min, max, mob.velocity);
        mob.on_ground = mob.velocity[1] < 0.0 && moved[1] > mob.velocity[1];
        for (axis, step) in moved.into_iter().enumerate() {
            mob.position[axis] += step;
            if step != mob.velocity[axis] {
                mob.velocity[axis] = 0.0;
            }
            mob.velocity[axis] *= drag;
        }
        mob.stride = moved;
    }

    /// `GhastShootFireballGoal`.
    fn spit(&mut self, mob: &mut Mob, kind: &Kind, prey: Option<(u64, [f64; 3])>) {
        let Some((target, at)) = prey else {
            mob.brain.volley = 0;
            return;
        };
        let player = &self.players[&target];
        let (height, eye) = (player.size().1, player.eye_height());
        let eyes = [at[0], at[1] + eye, at[2]];
        let near = squared(at, mob.position) < GHAST_RANGE * GHAST_RANGE;
        if !(near && self.sees(mob.eyes(kind), eyes)) {
            if mob.brain.volley > 0 {
                mob.brain.volley -= 1;
            }
            return;
        }
        mob.brain.volley += 1;
        if mob.brain.volley == 10 {
            self.announce_shot(GHAST_WARNS, mob.position);
        }
        if mob.brain.volley == 20 {
            let (sin, cos) = f64::from(mob.yaw).to_radians().sin_cos();
            let [x, y, z] = mob.position;
            let middle = y + kind.height / 2.0;
            let from = [x - sin * 4.0, middle + 0.5, z + cos * 4.0];
            let aim = [
                at[0] - from[0],
                at[1] + height / 2.0 - (middle + 0.5),
                at[2] - from[2],
            ];
            let power = mob.blast();
            self.announce_shot(GHAST_SHOOTS, mob.position);
            self.launch_charge(Flies::Fireball, mob.uuid, from, aim, power);
            mob.brain.volley = -40;
        }
    }
}
