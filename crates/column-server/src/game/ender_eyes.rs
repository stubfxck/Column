//! Брошенное око Края (`EyeOfEnder`): летит к ближайшей крепости, потом падает предметом или
//! лопается.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::jmath::floor;
use column_worldgen::random::Random;
use column_worldgen::search::Effort;

use super::actions::eye_position;
use super::survival::SPECTATOR;
use super::{Game, chunk_of};
use crate::items::Stack;
use crate::placement::ray;

/// Сколько колец решетки просматривается.
const RINGS: i32 = 100;
/// Тиков полета.
const LIFE: i32 = 80;
/// Дальше этого по горизонтали око летит не к самой цели, а в ее сторону и вверх.
const REACH: f64 = 12.0;
const RISE: f64 = 8.0;
/// Событие мира: око лопнуло.
const SHATTERED: i32 = 2003;
/// `SoundSource.NEUTRAL`.
const NEUTRAL: i32 = 6;

/// Длина по горизонтали (`Vec3.horizontalDistance`).
fn flat(x: f64, z: f64) -> f64 {
    (x * x + z * z).sqrt()
}

pub(super) struct Eye {
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    target: [f64; 3],
    age: i32,
    /// Упадет предметом, а не лопнет.
    survives: bool,
    item: Stack,
    watchers: BTreeSet<u64>,
}

impl Eye {
    /// Куда лететь из `from`, если цель в `found` (`signalTo`).
    fn aim(from: [f64; 3], found: [f64; 3]) -> [f64; 3] {
        let (dx, dz) = (found[0] - from[0], found[2] - from[2]);
        let far = flat(dx, dz);
        if far > REACH {
            [
                from[0] + dx / far * REACH,
                from[1] + RISE,
                from[2] + dz / far * REACH,
            ]
        } else {
            found
        }
    }

    /// Один тик полета (`tick` и `updateDeltaMovement`).
    fn fly(&mut self) {
        let next: [f64; 3] = std::array::from_fn(|i| self.position[i] + self.velocity[i]);
        let (dx, dz) = (self.target[0] - next[0], self.target[2] - next[2]);
        let far = flat(dx, dz);
        let speed = flat(self.velocity[0], self.velocity[2]);
        let mut wanted = speed + 0.0025 * (far - speed);
        let mut rise = self.velocity[1];
        if far < 1.0 {
            wanted *= 0.8;
            rise *= 0.8;
        }
        let up = if next[1] - self.velocity[1] < self.target[1] {
            1.0
        } else {
            -1.0
        };
        let scale = if far > 0.0 { wanted / far } else { 0.0 };
        self.velocity = [dx * scale, rise + (up - rise) * 0.015, dz * scale];
        self.position = next;
        self.age += 1;
    }
}

impl Game<'_> {
    /// Правая кнопка с оком Края в руке: `true`, если в этой ячейке оно.
    pub(super) fn use_ender_eye(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = player.inventory[slot].as_ref();
        let Some(stack) = held.filter(|s| {
            self.shared.item_table.name(s.item) == "minecraft:ender_eye"
                && player.game_mode != SPECTATOR
        }) else {
            return false;
        };
        let mut item = stack.clone();
        item.count = 1;
        let data = &self.shared.world.blocks;
        let eyes = eye_position(player);
        let reach = if player.creative() { 5.0 } else { 4.5 };
        let look = ray::view_vector(player.rotation.0, player.rotation.1);
        let end = std::array::from_fn(|i| eyes[i] + look[i] * reach);
        // в рамку портала око вставляют, а не бросают
        let aimed = ray::aimed(data, |pos| self.block(pos), eyes, end);
        if aimed.is_some_and(|pos| data.reg.name(self.block(pos)) == "minecraft:end_portal_frame") {
            return true;
        }
        let at = player.position;
        let middle = [at[0], at[1] + player.size().1 * 0.5, at[2]];
        let creative = player.creative();
        let Some(found) = self.nearest_stronghold(at) else {
            return true;
        };
        let uuid = self.new_uuid();
        let survives = self.random.next_int_bounded(5) > 0;
        let entity = self.shared.entity_id();
        self.ender_eyes.insert(
            entity,
            Eye {
                uuid,
                position: middle,
                velocity: [0.0; 3],
                target: Eye::aim(middle, found),
                age: 0,
                survives,
                item,
                watchers: BTreeSet::new(),
            },
        );
        self.sync_ender_eye(entity);
        let pitch = 0.33 + self.random.next_float() * (0.5 - 0.33);
        self.sound_from(
            at,
            "minecraft:entity.ender_eye.launch",
            NEUTRAL,
            1.0,
            pitch,
            None,
        );
        self.used_slot(id, slot);
        if !creative {
            self.consume(id, slot);
        }
        true
    }

    /// Ближайшая крепость для стоящего в `at`; кольца посчитаны заранее, поэтому это быстро.
    fn nearest_stronghold(&self, at: [f64; 3]) -> Option<[f64; 3]> {
        let data = &self.shared.world.data;
        let wanted = data
            .tag_ordered("worldgen/structure", "minecraft:eye_of_ender_located")
            .ok()?;
        let cancel = AtomicBool::new(false);
        let effort = Effort {
            threads: 1,
            cancel: &cancel,
        };
        let pipeline = self.shared.world.pipeline(self.dimension);
        let from = (floor(at[0]), floor(at[1]), floor(at[2]));
        let ((x, y, z), _) = pipeline.find_structure(&wanted, from, RINGS, effort)?;
        Some([x, y, z].map(f64::from))
    }

    pub(super) fn tick_ender_eyes(&mut self) {
        if self.ender_eyes.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.ender_eyes.keys().copied().collect();
        for id in ids {
            let Some(eye) = self.ender_eyes.get_mut(&id) else {
                continue;
            };
            eye.fly();
            if eye.age <= LIFE {
                self.sync_ender_eye(id);
                continue;
            }
            let Some(eye) = self.ender_eyes.remove(&id) else {
                continue;
            };
            self.sound_from(
                eye.position,
                "minecraft:entity.ender_eye.death",
                NEUTRAL,
                1.0,
                1.0,
                None,
            );
            self.send_to_all(&eye.watchers, &play::remove_entities(&[id]));
            if eye.survives {
                let mut push = || self.random.next_double() * 0.2 - 0.1;
                let velocity = [push(), 0.2, push()];
                self.drop_item(eye.position, velocity, eye.item, 0);
            } else {
                let at = eye.position.map(floor);
                let at = (at[0], at[1], at[2]);
                let packet = play::level_event(SHATTERED, at, 0);
                self.send_to_viewers(chunk_of(eye.position), &packet, None);
            }
        }
    }

    /// Кто видит око и что ему слать: дальность 4 чанка, поправки раз в 4 тика.
    fn sync_ender_eye(&mut self, id: i32) {
        let Ok(kind) = self.shared.registries.id("entity_type", "minecraft:eye_of_ender") else {
            return;
        };
        let limit = self.shared.config.view_distance.max(2);
        let Some(eye) = self.ender_eyes.get_mut(&id) else {
            return;
        };
        let chunk = chunk_of(eye.position);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let range = f64::from(p.view_distance.clamp(2, limit).min(4) * 16);
                let dx = p.position[0] - eye.position[0];
                let dz = p.position[2] - eye.position[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        for viewer in eye.watchers.difference(&now) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::remove_entities(&[id]));
            }
        }
        for viewer in &now {
            let Some(other) = self.players.get(viewer) else {
                continue;
            };
            if eye.watchers.contains(viewer) {
                if eye.age % 4 == 0 {
                    other.out.packet(play::entity_position_sync(
                        id,
                        eye.position,
                        eye.velocity,
                        (0.0, 0.0),
                        false,
                    ));
                }
                continue;
            }
            other.out.packet(play::bundle_delimiter());
            other.out.packet(play::add_entity(&play::AddEntity {
                entity_id: id,
                uuid: eye.uuid,
                kind,
                position: eye.position,
                velocity: eye.velocity,
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }));
            let data = [EntityData::Item(eye.item.wire())];
            other.out.packet(play::set_entity_data(id, &data));
            other.out.packet(play::bundle_delimiter());
        }
        eye.watchers = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_far_target_is_approached_from_above() {
        let near = Eye::aim([0.0, 64.0, 0.0], [3.0, 0.0, 4.0]);
        assert_eq!(near, [3.0, 0.0, 4.0]);
        let far = Eye::aim([0.0, 64.0, 0.0], [300.0, 0.0, 400.0]);
        assert_eq!(far, [7.199999999999999, 72.0, 9.600000000000001]);
    }
}
