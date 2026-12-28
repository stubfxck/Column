//! Подзорная труба: приближает клиент, а серверу остается звук и то, на кого смотрят.

use super::Game;
use super::actions::eye_position;
use super::combat::Drawing;
use super::projectiles::enters;
use super::survival::SPECTATOR;
use crate::advancements::{Event, Subject};
use crate::placement::ray;

const SPYGLASS: &str = "minecraft:spyglass";
/// Сколько тиков можно смотреть без перерыва.
const DURATION: i32 = 1200;
/// Дальше этого взгляд никого не находит.
const SIGHT: f64 = 100.0;

impl Game<'_> {
    /// Щелчок трубой: `true`, если в этой ячейке она.
    pub(super) fn use_spyglass(&mut self, id: u64, slot: usize) -> bool {
        let shared = self.shared;
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        if shared.item_table.name(item) != SPYGLASS {
            return false;
        }
        player.vitals.eating = None;
        player.combat.drawing = Some(Drawing {
            slot,
            item,
            ticks: 0,
        });
        let at = player.position;
        self.sound_at(at, "minecraft:item.spyglass.use", 1.0, 1.0, Some(id));
        true
    }

    /// Тик взгляда в трубу.
    pub(super) fn spy_tick(&mut self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(drawn) = player.combat.drawing else {
            return;
        };
        if self.shared.item_table.name(drawn.item) != SPYGLASS {
            return;
        }
        if drawn.ticks >= DURATION {
            if let Some(player) = self.players.get_mut(&id) {
                player.combat.drawing = None;
            }
            return;
        }
        let Some(seen) = self.spotted(id) else {
            return;
        };
        let event = Event::Using {
            item: drawn.item,
            looking_at: Subject::of(&seen),
        };
        self.achieve(id, event);
    }

    /// Вид первого существа по взгляду, не скрытого блоками.
    fn spotted(&self, id: u64) -> Option<String> {
        let player = self.players.get(&id)?;
        let eyes = eye_position(player);
        let look = ray::view_vector(player.rotation.0, player.rotation.1);
        let end: [f64; 3] = std::array::from_fn(|a| eyes[a] + look[a] * SIGHT);
        let mut best: Option<(f64, String, [f64; 3])> = None;
        let mut offer = |kind: &str, min: [f64; 3], max: [f64; 3]| {
            if let Some(at) = enters(eyes, end, min, max)
                && best.as_ref().is_none_or(|b| at < b.0)
            {
                let middle = std::array::from_fn(|a| f64::midpoint(min[a], max[a]));
                best = Some((at, kind.to_string(), middle));
            }
        };
        for (&other, p) in &self.players {
            if other != id && p.vitals.alive() && p.game_mode != SPECTATOR {
                let (width, height) = p.size();
                let [x, y, z] = p.position;
                let half = width / 2.0;
                let (min, max) = ([x - half, y, z - half], [x + half, y + height, z + half]);
                offer("minecraft:player", min, max);
            }
        }
        let low: [f64; 3] = std::array::from_fn(|a| eyes[a].min(end[a]) - 3.0);
        let high: [f64; 3] = std::array::from_fn(|a| eyes[a].max(end[a]) + 3.0);
        for mob in self.mobs_around(low, high) {
            if let (Some((min, max)), Some(kind)) = (self.mob_box(mob), self.mob_kind_name(mob)) {
                offer(kind, min, max);
            }
        }
        for (_, min, max) in self.dragon_parts_around(low, high) {
            offer("minecraft:ender_dragon", min, max);
        }
        let (_, kind, middle) = best?;
        let data = &self.shared.world.blocks;
        ray::impact(data, |pos| self.block(pos), eyes, middle)
            .is_none()
            .then_some(kind)
    }
}
