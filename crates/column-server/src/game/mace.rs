//! Булава (`MaceItem`): удар с падения тем сильнее, чем выше падал, и расшвыривает соседей.

use column_protocol::clientbound::play;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::{HOTBAR, chunk_of_block};
use super::tnt::Gust;
use super::grid::Placed;
use super::survival::SPECTATOR;
use crate::items::Stack;

const MACE: &str = "minecraft:mace";
/// С какой высоты удар считается ударом с падения.
const THRESHOLD: f64 = 1.5;
const RADIUS: f64 = 3.5;
const POWER: f64 = 0.7;
const BURST_RADIUS: f32 = 3.5;
/// Пыль из-под булавы (`levelEvent`).
const SMASH_DUST: i32 = 2013;

/// `getAttackDamageBonus`: прибавка за высоту, с чарой плотности еще по половине на блок.
pub(super) fn bonus(fallen: f64, density: i32) -> f32 {
    let base = if fallen <= 3.0 {
        4.0 * fallen
    } else if fallen <= 8.0 {
        12.0 + 2.0 * (fallen - 3.0)
    } else {
        22.0 + fallen - 8.0
    };
    (base + 0.5 * f64::from(density) * fallen) as f32
}

impl Game<'_> {
    /// Уровень чары на вещи в ячейке инвентаря.
    pub(super) fn level_on(&self, id: u64, slot: usize, name: &str) -> i32 {
        let held = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref());
        let found = held.map(|s| self.shared.loot.enchantments(s));
        let found = found.into_iter().flatten().find(|e| e.0 == name);
        found.map_or(0, |e| e.1)
    }

    fn held_level(&self, id: u64, name: &str) -> i32 {
        let held = self.players.get(&id).map_or(0, |p| p.held);
        self.level_on(id, HOTBAR + held, name)
    }

    /// Насколько оружие в руке ослабляет броню цели.
    pub(super) fn breach(&self, id: u64) -> f32 {
        const BREACH: &str = "minecraft:breach";
        let level = self.held_level(id, BREACH);
        if level == 0 {
            return 0.0;
        }
        self.shared.enchants.armor_effectiveness(BREACH, level)
    }

    /// С какой высоты игрок бьет булавой, если это удар с падения.
    pub(super) fn smash_fall(&self, id: u64, stack: Option<&Stack>) -> Option<f64> {
        let player = self.players.get(&id)?;
        let mace = stack.is_some_and(|s| self.shared.item_table.name(s.item) == MACE);
        let fallen = player.vitals.fall;
        (mace && !player.gliding && fallen > THRESHOLD).then_some(fallen)
    }

    /// `hurtEnemy` булавы: свое падение гасится, а стоящих рядом с целью разбрасывает.
    /// `struck` это цель: игрок или номер сущности.
    pub(super) fn smash(
        &mut self,
        id: u64,
        struck: i32,
        feet: [f64; 3],
        fallen: f64,
        service: &ChunkService,
    ) {
        let landed = self
            .players
            .values()
            .find(|p| p.entity_id == struck)
            .map(|p| p.on_ground)
            .or_else(|| self.mobs.get(&struck).map(|m| m.on_ground()))
            .unwrap_or(false);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.vitals.fall = 0.0;
        let at = player.position;
        // подброшенному обратно не засчитают падение до места удара, если прежнее не выше
        let from = player.vitals.impulse.map(|i| i.0).filter(|&y| y <= at[1]);
        player.vitals.shield_fall(from.unwrap_or(at[1]));
        let flying = player.flying;
        // клиент останавливает падение только по пакету скорости
        let packet = play::set_entity_motion(player.entity_id, [0.0, 0.01, 0.0]);
        player.out.packet(packet);
        let sound = match (landed, fallen > 5.0) {
            (false, _) => "minecraft:item.mace.smash_air",
            (true, true) => "minecraft:item.mace.smash_ground_heavy",
            (true, false) => "minecraft:item.mace.smash_ground",
        };
        self.sound_at(at, sound, 1.0, 1.0, None);
        let below = [feet[0], feet[1] - 0.2, feet[2]].map(|v| v.floor() as i32);
        let below = (below[0], below[1], below[2]);
        let dust = play::level_event(SMASH_DUST, below, 750);
        self.send_to_viewers(chunk_of_block(below), &dust, None);

        let strength = POWER * if fallen > 5.0 { 2.0 } else { 1.0 };
        // толчок прочь от цели, тем слабее, чем дальше стоял
        let shove = |to: [f64; 3]| {
            let away: [f64; 3] = std::array::from_fn(|a| to[a] - feet[a]);
            let far = away.iter().map(|v| v * v).sum::<f64>().sqrt();
            (far > 1.0e-4 && far <= RADIUS).then(|| {
                let power = (RADIUS - far) * strength / far;
                [away[0] * power, POWER, away[2] * power]
            })
        };
        let players: Vec<(u64, [f64; 3])> = self
            .players
            .iter()
            .filter(|&(&other, p)| {
                other != id
                    && p.entity_id != struck
                    && p.game_mode != SPECTATOR
                    && !p.flying
                    && p.vitals.alive()
            })
            .filter_map(|(&other, p)| Some((other, shove(p.position)?)))
            .collect();
        for (other, push) in players {
            self.push_player(other, push);
        }
        let low = feet.map(|v| v - RADIUS);
        let high = feet.map(|v| v + RADIUS);
        let near = self.mobs.around(low, high);
        for other in near.into_iter().filter(|&other| other != struck) {
            let push = self.mobs.get(&other).and_then(|m| shove(m.position()));
            if let Some(push) = push {
                self.push_mob(other, push);
            }
        }
        // порыв ветра от чары подбрасывает самого бьющего
        let level = self.held_level(id, "minecraft:wind_burst");
        if level > 0 && !flying {
            let push = match level {
                1 => 1.2,
                2 => 1.75,
                3 => 2.2,
                _ => 1.5 + 0.35 * (level - 1) as f32,
            };
            let gust = Gust {
                push,
                charge: false,
            };
            self.wind_burst(at, BURST_RADIUS, gust, service);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::bonus;

    #[test]
    fn mace_bonus_grows_with_height() {
        assert_eq!(
            [2.0, 3.0, 8.0, 10.0].map(|h| bonus(h, 0)),
            [8.0, 12.0, 22.0, 24.0]
        );
        assert_eq!(bonus(10.0, 5), 49.0);
    }
}
