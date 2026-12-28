//! Водные существа (`AbstractFish`, `Squid`, `Dolphin`): плавают куда вздумается, на суше бьются
//! и задыхаются, а рыбу можно зачерпнуть ведром.

use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Blow, Game, Mob, cell, turn};
use crate::advancements::Event;
use crate::mobs::Kind;

/// Сколько тиков рыба терпит без воды и дельфин без купания.
const GILLS: i32 = 300;
const MOIST: i32 = 2400;

/// Кто живет в воде.
pub(crate) fn swimmer(kind: &Kind) -> bool {
    fish(kind)
        || matches!(
            kind.name.as_str(),
            "minecraft:squid"
                | "minecraft:glow_squid"
                | "minecraft:dolphin"
                | "minecraft:tadpole"
                | "minecraft:guardian"
                | "minecraft:elder_guardian"
        )
}

/// Кого берет ведро с водой.
pub(crate) fn fish(kind: &Kind) -> bool {
    matches!(
        kind.name.as_str(),
        "minecraft:cod"
            | "minecraft:salmon"
            | "minecraft:tropical_fish"
            | "minecraft:pufferfish"
            | "minecraft:axolotl"
            | "minecraft:tadpole"
    )
}

impl Game<'_> {
    fn watery(&self, at: [f64; 3]) -> bool {
        let state = self.block(cell(at));
        Fluid::of(&self.shared.world.blocks, state).is_some_and(|f| !f.lava)
    }

    /// Тик движения в воде или на суше.
    pub(super) fn swim(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) {
        let middle = [
            mob.position[0],
            mob.position[1] + kind.height / 2.0,
            mob.position[2],
        ];
        let wet = self.watery(middle) || self.watery(mob.position);
        let mut v = mob.velocity;
        if wet {
            mob.brain.dry = 0;
            self.fin(mob, kind, &mut v);
        } else {
            v[1] -= 0.08;
            if mob.on_ground {
                let mut side = || f64::from(self.random.next_float() * 2.0 - 1.0) * 0.05;
                v = [side(), 0.4, side()];
                let name = kind.name.trim_start_matches("minecraft:");
                let flop = match name {
                    "cod" | "salmon" | "tropical_fish" => format!("minecraft:entity.{name}.flop"),
                    "pufferfish" => "minecraft:entity.puffer_fish.flop".into(),
                    _ => String::new(),
                };
                if !flop.is_empty() {
                    self.voice_named(mob, &flop, 1.0);
                }
            }
            v = v.map(|a| a * 0.98);
            mob.brain.dry += 1;
            let limit = if kind.name == "minecraft:dolphin" {
                MOIST
            } else {
                GILLS
            };
            if mob.brain.dry >= limit && (mob.brain.dry - limit) % 20 == 0 {
                let around = Blow {
                    player: None,
                    from: None,
                    kind: None,
                };
                self.harm_mob(id, mob, 2.0, around, false, service);
            }
        }
        let (min, max) = mob.bounds(kind);
        let moved = self.collide(min, max, v);
        for axis in 0..3 {
            mob.position[axis] += moved[axis];
        }
        mob.stride = moved;
        mob.on_ground = v[1] < 0.0 && moved[1] > v[1];
        for axis in 0..3 {
            if moved[axis] != v[axis] {
                v[axis] = 0.0;
                mob.brain.course = None;
            }
        }
        mob.velocity = v;
        mob.fall = 0.0;
        if v[0].hypot(v[2]) > 0.005 {
            let yaw = v[2].atan2(v[0]).to_degrees() as f32 - 90.0;
            mob.yaw = turn(mob.yaw, yaw, 15.0);
            mob.head = mob.yaw;
        }
    }

    /// Выбор цели и разгон к ней (`RandomSwimmingGoal`, бегство при ударе).
    fn fin(&mut self, mob: &mut Mob, kind: &Kind, v: &mut [f64; 3]) {
        let fleeing = mob.brain.panic > 0;
        mob.brain.panic = (mob.brain.panic - 1).max(0);
        let restless = fleeing || self.random.next_int_bounded(40) == 0;
        if mob.brain.course.is_none() && restless {
            for attempt in 0..10 {
                // в тесной воде дальняя цель не находится: вторая половина проб берет ближние
                let reach = if attempt < 5 { 10 } else { 3 };
                let mut roll = |r: i32| f64::from(self.random.next_int_bounded(2 * r + 1) - r);
                let mut aim = mob.position;
                aim[0] += roll(reach);
                aim[1] += roll(reach.min(4));
                aim[2] += roll(reach);
                // напуганный плывет прочь
                let away =
                    |a: usize| (aim[a] - mob.position[a]) * (mob.position[a] - mob.brain.scare[a]);
                if fleeing && away(0) + away(2) < 0.0 {
                    continue;
                }
                if self.watery(aim) && self.sees(mob.position, aim) {
                    mob.brain.course = Some(aim);
                    break;
                }
            }
        }
        let quick = match kind.name.as_str() {
            "minecraft:dolphin" => 0.025,
            "minecraft:squid" | "minecraft:glow_squid" => 0.012,
            _ => 0.006,
        } * if fleeing { 2.5 } else { 1.0 };
        match mob.brain.course {
            Some(aim) => {
                let d: [f64; 3] = std::array::from_fn(|a| aim[a] - mob.position[a]);
                let far = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if far < 0.6 {
                    mob.brain.course = None;
                } else {
                    for a in 0..3 {
                        v[a] += d[a] / far * quick;
                    }
                }
            }
            // без дела понемногу тонет
            None => v[1] -= 0.001,
        }
        // из воды по своей воле не выпрыгивают
        let ahead = [
            mob.position[0] + v[0] * 4.0,
            mob.position[1] + kind.height + v[1] * 4.0,
            mob.position[2] + v[2] * 4.0,
        ];
        if v[1] > 0.0 && !self.watery(ahead) {
            v[1] = 0.0;
            mob.brain.course = None;
        }
        *v = v.map(|a| a * 0.9);
    }

    /// Ведро с водой по рыбе: она уходит в ведро.
    pub(super) fn scoop(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let holds = |player: &crate::game::Player| {
            player.inventory[slot]
                .as_ref()
                .is_some_and(|s| shared.item_table.name(s.item) == "minecraft:water_bucket")
        };
        if !self.players.get(&id).is_some_and(holds) {
            return false;
        }
        let Some(mob) = self.mobs.get(&entity).filter(|m| m.alive()) else {
            return false;
        };
        let kind = shared.kinds.get(mob.kind);
        if !fish(kind) {
            return false;
        }
        let Some(filled) = shared.item_table.id(&format!("{}_bucket", kind.name)) else {
            return false;
        };
        let position = mob.position;
        self.take_mob(entity);
        self.fill_bucket(id, slot, filled);
        let sound = if kind.name == "minecraft:axolotl" {
            "minecraft:item.bucket.fill_axolotl"
        } else if kind.name == "minecraft:tadpole" {
            "minecraft:item.bucket.fill_tadpole"
        } else {
            "minecraft:item.bucket.fill_fish"
        };
        self.sound_at(position, sound, 1.0, 1.0, None);
        self.achieve(id, Event::FilledBucket(filled));
        true
    }

    /// Выпущенная из ведра рыба остается навсегда.
    pub(in crate::game) fn release_fish(&mut self, item: &str, at: (i32, i32, i32)) {
        let Some(name) = item.strip_suffix("_bucket") else {
            return;
        };
        let Some(kind) = self.shared.kinds.find(name) else {
            return;
        };
        let middle = [
            f64::from(at.0) + 0.5,
            f64::from(at.1),
            f64::from(at.2) + 0.5,
        ];
        self.spawn_mob(kind, middle, true);
    }
}
