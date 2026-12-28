//! Ледоход (`frost_walker.json`, эффект `replace_disk`): вода под ногами встает льдом.

use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::chunk_of_block;
use super::survival::SPECTATOR;
use crate::placement::{self, Pos};

/// Ячейка ботинок в инвентаре игрока.
const FEET: usize = 8;
const WIDEST: i32 = 16;

impl Game<'_> {
    /// Игрок в ботинках с ледоходом ступил на новую клетку: стоячая вода вокруг замерзает.
    pub(super) fn frost_walk(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if !player.on_ground || player.riding.is_some() || player.game_mode == SPECTATOR {
            return;
        }
        let Some(boots) = &player.inventory[FEET] else {
            return;
        };
        let worn = self.shared.loot.enchantments(boots);
        let Some((_, level)) = worn.into_iter().find(|e| e.0 == "minecraft:frost_walker") else {
            return;
        };
        let radius = (2 + level).min(WIDEST);
        let feet = player.position;
        let [cx, y, cz] = feet.map(|v| v.floor() as i32);
        let shared = self.shared;
        let data = &shared.world.blocks;
        let reg = &data.reg;
        let (Some(water), Some(ice)) = (
            reg.default_state("minecraft:water"),
            reg.default_state("minecraft:frosted_ice"),
        ) else {
            return;
        };
        let mut still = Vec::new();
        for x in cx - radius..=cx + radius {
            for z in cz - radius..=cz + radius {
                let (dx, dz) = (f64::from(x) + 0.5 - feet[0], f64::from(z) + 0.5 - feet[2]);
                if dx * dx + dz * dz >= f64::from(radius * radius) {
                    continue;
                }
                let pos = (x, y - 1, z);
                if self.block(pos) == water
                    && data.is_air_state(self.block((x, y, z)))
                    && !self.someone_in(pos)
                {
                    still.push(pos);
                }
            }
        }
        for pos in still {
            let random = &mut self.random;
            let result = service.edit(chunk_of_block(pos), |view| {
                placement::replace(data, view, pos, ice, random);
            });
            if let Some(((), edited)) = result {
                self.publish(edited);
            }
        }
    }

    /// Ледоход не дает обжечься о костер и магму (`damage_immunity` на `burn_from_stepping`).
    pub(super) fn cool_soles(&self, id: u64) -> bool {
        let boots = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[FEET].as_ref());
        boots.is_some_and(|boots| {
            let worn = self.shared.loot.enchantments(boots);
            worn.iter().any(|e| e.0 == "minecraft:frost_walker")
        })
    }

    /// Стоит ли в клетке кто-то, кому лед помешал бы.
    fn someone_in(&self, (x, y, z): Pos) -> bool {
        let low = [x, y, z].map(f64::from);
        let high = low.map(|v| v + 1.0);
        let meets =
            |min: [f64; 3], max: [f64; 3]| (0..3).all(|i| min[i] < high[i] && max[i] > low[i]);
        let player = self.players.values().any(|p| {
            let [x, y, z] = p.position;
            let (width, height) = p.size();
            let half = width / 2.0;
            meets([x - half, y, z - half], [x + half, y + height, z + half])
        });
        player
            || self.mobs.around(low, high).into_iter().any(|id| {
                self.mobs.get(&id).is_some_and(|mob| {
                    let (min, max) = mob.bounds(self.shared.kinds.get(mob.kind));
                    meets(min, max)
                })
            })
    }
}
