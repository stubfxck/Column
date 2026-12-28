//! Летуны и стрелки: фантом кружит и пикирует, бриз прыгает и стреляет порывами, шалкер
//! открывается и пускает самонаводящиеся пули, страж жжет лучом, а древний еще и утомляет.

use column_protocol::clientbound::play;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Game, Mob, Wish, facing, squared, turn};
use crate::effects::Instance;
use crate::game::health::{Attacker, Cause};
use crate::game::projectiles::Flies;
use crate::mobs::Kind;

pub(super) const PHANTOM: &str = "minecraft:phantom";
pub(super) const BREEZE: &str = "minecraft:breeze";
pub(super) const SHULKER: &str = "minecraft:shulker";

/// Дальность взгляда шалкера.
const SHULKER_SIGHT: f64 = 20.0;
/// Сколько тиков страж целится лучом: обычный и древний.
const BEAM: i32 = 80;
const ELDER_BEAM: i32 = 60;
/// Проклятие древнего стража: раз в столько тиков, всем ближе и на столько тиков.
const CURSE_PERIOD: i32 = 1200;
const CURSE_RANGE: f64 = 50.0;
const CURSE_TICKS: i32 = 6000;
/// Событие игры: перед глазами проплывает древний страж.
const GHOST: u8 = 10;

pub(super) fn guardian(kind: &Kind) -> bool {
    matches!(
        kind.name.as_str(),
        "minecraft:guardian" | "minecraft:elder_guardian"
    )
}

impl Game<'_> {
    /// `Phantom`: без тяжести кружит над целью и время от времени пикирует.
    pub(super) fn glide(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) {
        self.mutter(mob, kind);
        self.keep_prey(id, mob, kind, None);
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        let home = *mob.brain.anchor.get_or_insert(mob.position);
        mob.brain.swoop_in -= 1;
        if prey.is_none() {
            mob.brain.diving = false;
        } else if !mob.brain.diving && mob.brain.swoop_in <= 0 {
            mob.brain.diving = true;
            self.voice(mob, kind, "swoop");
        }
        let (aim, pace) = match prey {
            Some((_, at)) if mob.brain.diving => ([at[0], at[1] + 1.2, at[2]], 0.6),
            _ => {
                let center = prey.map_or(home, |(_, at)| [at[0], at[1] + 16.0, at[2]]);
                mob.brain.orbit += 0.04;
                let (sin, cos) = mob.brain.orbit.sin_cos();
                let around = [center[0] + 10.0 * cos, center[1], center[2] + 10.0 * sin];
                (around, 0.35)
            }
        };
        let d: [f64; 3] = std::array::from_fn(|a| aim[a] - mob.position[a]);
        let far = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1.0e-5);
        let mut v = mob.velocity;
        for a in 0..3 {
            v[a] += (d[a] / far * pace - v[a]) * 0.15;
        }
        let (min, max) = mob.bounds(kind);
        let moved = self.collide(min, max, v);
        for a in 0..3 {
            mob.position[a] += moved[a];
        }
        mob.stride = moved;
        mob.velocity = moved;
        mob.on_ground = false;
        mob.fall = 0.0;
        if v[0].hypot(v[2]) > 0.01 {
            let yaw = v[2].atan2(v[0]).to_degrees() as f32 - 90.0;
            mob.yaw = turn(mob.yaw, yaw, 20.0);
            mob.head = mob.yaw;
        }
        if !mob.brain.diving {
            return;
        }
        let bumped = moved[0] != v[0] || moved[2] != v[2];
        let reached = prey.is_some_and(|(target, at)| {
            let player = &self.players[&target];
            let (width, height) = player.size();
            let reach = (width + kind.width) / 2.0 + 0.2;
            (mob.position[0] - at[0]).abs() < reach
                && (mob.position[2] - at[2]).abs() < reach
                && mob.position[1] < at[1] + height + 0.2
                && mob.position[1] + kind.height > at[1] - 0.2
        });
        if reached && let Some((target, _)) = prey {
            self.bite(id, mob, kind, target, service);
        }
        if reached || bumped {
            mob.brain.diving = false;
            mob.brain.swoop_in = 100 + self.random.next_int_bounded(100);
        }
    }

    /// `Breeze`: держится на расстоянии, стреляет порывом и время от времени делает прыжок.
    pub(super) fn breeze(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Wish {
        self.mutter(mob, kind);
        self.keep_prey(id, mob, kind, None);
        let prey = mob.brain.target.and_then(|t| self.prey(t));
        let Some(at) = prey else {
            return self.roam(mob, kind);
        };
        let eyes = mob.eyes(kind);
        let aim = [at[0], at[1] + 0.9, at[2]];
        let (yaw, pitch) = facing(eyes, aim);
        mob.yaw = turn(mob.yaw, yaw, 30.0);
        mob.head = mob.yaw;
        mob.pitch = pitch.clamp(-40.0, 40.0);
        mob.brain.reload -= 1;
        mob.brain.swoop_in -= 1;
        let apart = squared(at, mob.position);
        if mob.brain.swoop_in <= 0 && mob.on_ground {
            // прыжок к точке в стороне от цели
            mob.brain.swoop_in = 60 + self.random.next_int_bounded(60);
            let angle = f64::from(self.random.next_float()) * std::f64::consts::TAU;
            let land = [at[0] + 6.0 * angle.cos(), at[2] + 6.0 * angle.sin()];
            mob.velocity = [
                (land[0] - mob.position[0]) / 20.0,
                0.7,
                (land[1] - mob.position[2]) / 20.0,
            ];
            mob.on_ground = false;
            self.voice(mob, kind, "jump");
        } else if mob.brain.reload <= 0 && apart < 256.0 && self.sees(eyes, aim) {
            mob.brain.reload = 40 + self.random.next_int_bounded(20);
            let from = [eyes[0], mob.position[1] + kind.height / 2.0 + 0.3, eyes[2]];
            let dir: [f64; 3] = std::array::from_fn(|a| aim[a] - from[a]);
            self.launch_charge(Flies::BreezeCharge, mob.uuid, from, dir, 0);
            self.voice(mob, kind, "shoot");
        }
        if apart > 256.0 {
            return self.approach(mob, kind, at);
        }
        Wish::default()
    }

    /// `Shulker`: прирос к блоку, заметив цель, открывается и пускает пули.
    pub(super) fn shulk(&mut self, id: i32, mob: &mut Mob, kind: &Kind) {
        self.keep_prey(id, mob, kind, None);
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)))
            .filter(|&(_, at)| squared(at, mob.position) <= SHULKER_SIGHT * SHULKER_SIGHT);
        mob.brain.reload -= 1;
        let Some((target, at)) = prey else {
            // без дела изредка приоткрывается
            if mob.brain.peek > 0 {
                mob.brain.peek -= 1;
            } else if self.random.next_int_bounded(200) == 0 {
                mob.brain.peek = 30;
                self.voice(mob, kind, "open");
            }
            return;
        };
        if mob.brain.peek == 0 {
            mob.brain.reload = mob.brain.reload.max(20);
            self.voice(mob, kind, "open");
        }
        mob.brain.peek = 100;
        if mob.brain.reload <= 0 {
            mob.brain.reload = 20 + self.random.next_int_bounded(10) * 10;
            let from = [mob.position[0], mob.position[1] + 0.5, mob.position[2]];
            let up = self.launch_bullet(mob.uuid, from, target);
            if up {
                let pitch = (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0;
                self.voice_named(mob, "minecraft:entity.shulker.shoot", pitch);
            }
            let _ = at;
        }
    }

    /// `Guardian.GuardianAttackGoal`: замирает и целится лучом, потом бьет.
    /// `true`, пока занят лучом и никуда не плывет.
    pub(super) fn beam(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> bool {
        let elder = kind.name == "minecraft:elder_guardian";
        if elder && (mob.age + id) % CURSE_PERIOD == 0 {
            self.curse(mob.position);
        }
        self.keep_prey(id, mob, kind, None);
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        let visible = prey.is_some_and(|(_, at)| {
            squared(at, mob.position) > 9.0
                && self.sees(mob.eyes(kind), [at[0], at[1] + 1.0, at[2]])
        });
        let Some((target, at)) = prey.filter(|_| visible) else {
            mob.brain.beam = -10;
            mob.brain.lit_on = 0;
            return false;
        };
        let (yaw, pitch) = facing(mob.eyes(kind), [at[0], at[1] + 1.0, at[2]]);
        mob.yaw = turn(mob.yaw, yaw, 90.0);
        mob.head = mob.yaw;
        mob.pitch = pitch;
        mob.velocity = [0.0; 3];
        mob.brain.beam += 1;
        if mob.brain.beam == 0 {
            mob.brain.lit_on = self.players[&target].entity_id;
            self.voice_named(mob, "minecraft:entity.guardian.attack", 1.0);
        } else if mob.brain.beam >= if elder { ELDER_BEAM } else { BEAM } {
            let mut magic = 1.0;
            if self.shared.difficulty() == 3 {
                magic += 2.0;
            }
            if elder {
                magic += 2.0;
            }
            let attacker = Attacker {
                id: None,
                entity: id,
                position: mob.position,
            };
            self.strike(target, Cause::Magic, magic, Some(attacker), service);
            // неуязвимость после магии ближний удар не съест: он добирает разницу
            self.bite(id, mob, kind, target, service);
            mob.brain.beam = -20;
            mob.brain.lit_on = 0;
            mob.brain.target = None;
        }
        true
    }

    /// Утомление горняка всем выживающим вокруг древнего стража.
    fn curse(&mut self, center: [f64; 3]) {
        let Some(effect) = self.shared.effects.id("minecraft:mining_fatigue") else {
            return;
        };
        let near: Vec<u64> = self
            .players
            .keys()
            .copied()
            .filter(|&id| {
                self.prey(id)
                    .is_some_and(|at| squared(at, center) <= CURSE_RANGE * CURSE_RANGE)
            })
            .collect();
        for id in near {
            let fresh = self.players.get(&id).is_some_and(|p| {
                p.vitals
                    .effects
                    .iter()
                    .any(|e| e.effect == effect && e.duration > CURSE_PERIOD)
            });
            if fresh {
                continue;
            }
            self.add_effect(id, Instance::new(effect, CURSE_TICKS, 2));
            if let Some(player) = self.players.get(&id) {
                player.out.packet(play::game_event(GHOST, 1.0));
            }
        }
    }
}
