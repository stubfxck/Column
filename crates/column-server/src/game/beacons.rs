//! Маяки (`BeaconBlockEntity`): пирамида и свободное небо дают эффекты всем вокруг.

use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkService;

use crate::advancements::Event;
use super::Game;
use super::actions::chunk_of_block;
use super::containers::BLOCKS_SOURCE;
use crate::effects::Instance;
use crate::placement::Pos;

/// Как часто маяк перепроверяет пирамиду и раздает эффекты.
const PERIOD: i64 = 80;
/// Эффекты по ступеням пирамиды; выбрать можно только те, до чьей ступени дорос маяк.
const EFFECTS: [&[&str]; 4] = [
    &["minecraft:speed", "minecraft:haste"],
    &["minecraft:resistance", "minecraft:jump_boost"],
    &["minecraft:strength"],
    &["minecraft:regeneration"],
];
const PRIMARY: &str = "primary_effect";
const SECONDARY: &str = "secondary_effect";

#[derive(Default, Clone, Copy)]
pub(super) struct Beacon {
    /// Ступеней пирамиды; ноль, пока маяк не горит.
    pub levels: i32,
}

/// Ступень, с которой доступен эффект.
fn tier(name: &str) -> Option<i32> {
    let at = EFFECTS.iter().position(|list| list.contains(&name))?;
    Some(at as i32 + 1)
}

/// `validateEffects`: что можно выбрать при стольких ступенях.
fn allowed(primary: Option<&str>, secondary: Option<&str>, levels: i32) -> bool {
    let needed = |name: Option<&str>| name.map_or(Some(0), tier);
    let (Some(first), Some(second)) = (needed(primary), needed(secondary)) else {
        return false;
    };
    if secondary.is_some() && levels < 4 || first > levels || second > levels || first >= 4 {
        return false;
    }
    second == 0 || second >= 4 || primary == secondary
}

impl Game<'_> {
    /// Раз в четыре секунды: пирамида, луч, эффекты и гул.
    pub(super) fn tick_beacons(&mut self) {
        if self.game_time % PERIOD != 0 {
            return;
        }
        let placed: Vec<Pos> = self.beacons.keys().copied().collect();
        for pos in placed {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            if self.kind_at(pos) != "beacon" {
                self.beacons.remove(&pos);
                continue;
            }
            let levels = if self.beam_clear(pos) {
                self.pyramid(pos)
            } else {
                0
            };
            let before = self.beacons.insert(pos, Beacon { levels });
            let before = before.map_or(0, |b| b.levels);
            let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
            let sound = match (before > 0, levels > 0) {
                (false, true) => Some("minecraft:block.beacon.activate"),
                (true, false) => Some("minecraft:block.beacon.deactivate"),
                _ => None,
            };
            if let Some(sound) = sound {
                self.sound_from(center, sound, BLOCKS_SOURCE, 1.0, 1.0, None);
            }
            if before == 0 && levels > 0 {
                self.built_beacon(pos, levels);
            }
            if levels > 0 {
                self.shine(pos, levels);
                self.sound_from(
                    center,
                    "minecraft:block.beacon.ambient",
                    BLOCKS_SOURCE,
                    1.0,
                    1.0,
                    None,
                );
            }
            if levels != before {
                self.send_beacon_data();
            }
        }
    }

    /// Маяк загорелся: это засчитывается тем, кто рядом.
    fn built_beacon(&mut self, pos: Pos, levels: i32) {
        let low = [pos.0 - 10, pos.1 - 9, pos.2 - 10].map(f64::from);
        let high = [pos.0 + 10, pos.1 + 5, pos.2 + 10].map(f64::from);
        let near: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| (0..3).all(|a| p.position[a] >= low[a] && p.position[a] <= high[a]))
            .map(|(&id, _)| id)
            .collect();
        for id in near {
            self.achieve(id, Event::Beacon(levels));
        }
    }

    /// Над маяком до самого неба нет ничего, что не пропускает свет, кроме коренной породы.
    fn beam_clear(&self, pos: Pos) -> bool {
        let vert = self.dimension.vert;
        let data = &self.shared.world.blocks;
        (pos.1 + 1..vert.min_y + vert.height).all(|y| {
            let state = self.block((pos.0, y, pos.2));
            data.light().dampening(state) < 15 || data.reg.name(state) == "minecraft:bedrock"
        })
    }

    /// Сколько целых ступеней из драгоценных блоков лежит под маяком, не больше четырех.
    fn pyramid(&self, pos: Pos) -> i32 {
        let reg = &self.shared.world.blocks.reg;
        let base = |at: Pos| {
            matches!(
                reg.name(self.block(at)),
                "minecraft:iron_block"
                    | "minecraft:gold_block"
                    | "minecraft:diamond_block"
                    | "minecraft:emerald_block"
                    | "minecraft:netherite_block"
            )
        };
        let mut levels = 0;
        for step in 1..=4 {
            let y = pos.1 - step;
            let whole = y >= self.dimension.vert.min_y
                && (pos.0 - step..=pos.0 + step)
                    .all(|x| (pos.2 - step..=pos.2 + step).all(|z| base((x, y, z))));
            if !whole {
                break;
            }
            levels = step;
        }
        levels
    }

    /// Выбранные эффекты всем, кто в зоне: квадрат вокруг и все, что выше.
    fn shine(&mut self, pos: Pos, levels: i32) {
        let nbt = self.block_entity_at(pos).flatten();
        let chosen = |field: &str| {
            let name = nbt.as_deref()?.get(field)?.as_str()?;
            let id = self.shared.registries.id("mob_effect", name).ok()?;
            Some(id)
        };
        let Some(primary) = chosen(PRIMARY) else {
            return;
        };
        let secondary = chosen(SECONDARY);
        let range = f64::from(levels * 10 + 10);
        let duration = (9 + levels * 2) * 20;
        let low = [pos.0, pos.1, pos.2].map(|v| f64::from(v) - range);
        let high = [pos.0, pos.2].map(|v| f64::from(v) + 1.0 + range);
        let near: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let [x, y, z] = p.position;
                let (width, height) = p.size();
                let half = width / 2.0;
                x + half > low[0]
                    && x - half < high[0]
                    && z + half > low[2]
                    && z - half < high[1]
                    && y + height > low[1]
                    && p.vitals.alive()
            })
            .map(|(&id, _)| id)
            .collect();
        let doubled = levels >= 4 && secondary == Some(primary);
        let beacon = |effect, amplifier| Instance {
            ambient: true,
            ..Instance::new(effect, duration, amplifier)
        };
        for id in near {
            self.add_effect(id, beacon(primary, i32::from(doubled)));
            if levels >= 4
                && !doubled
                && let Some(secondary) = secondary
            {
                self.add_effect(id, beacon(secondary, 0));
            }
        }
    }

    /// Ступени и выбранные эффекты всем, у кого открыто окно маяка.
    pub(super) fn send_beacon_data(&self) {
        for player in self.players.values() {
            let Some((window, pos)) = player.beacon_window() else {
                continue;
            };
            let nbt = self.block_entity_at(pos).flatten();
            let chosen = |field: &str| {
                let name = nbt.as_deref().and_then(|n| n.get(field)?.as_str());
                let id = name.and_then(|n| self.shared.registries.id("mob_effect", n).ok());
                // ноль означает «не выбрано»
                id.map_or(0, |id| id + 1)
            };
            let levels = self.beacons.get(&pos).map_or(0, |b| b.levels);
            let values = [levels, chosen(PRIMARY), chosen(SECONDARY)];
            for (bar, value) in values.into_iter().enumerate() {
                player
                    .out
                    .packet(play::container_set_data(window, bar as i16, value as i16));
            }
        }
    }

    /// Кнопка подтверждения в окне маяка (`BeaconMenu.updateEffects`).
    pub(super) fn set_beacon(
        &mut self,
        id: u64,
        primary: Option<i32>,
        secondary: Option<i32>,
        service: &ChunkService,
    ) {
        let Some((_, pos)) = self.players.get(&id).and_then(|p| p.beacon_window()) else {
            return;
        };
        let name = |effect: Option<i32>| {
            effect.map(|effect| {
                let mut entries = self.shared.registries.entries("mob_effect");
                entries
                    .find(|e| e.1 == effect)
                    .map_or("", |e| e.0)
                    .to_string()
            })
        };
        let (primary, secondary) = (name(primary), name(secondary));
        let levels = self.beacons.get(&pos).map_or(0, |b| b.levels);
        if !allowed(primary.as_deref(), secondary.as_deref(), levels) || !self.take_payment(id) {
            return;
        }
        let mut fields = match self.block_entity_at(pos).flatten().as_deref() {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        fields.retain(|f| !matches!(f.0.as_str(), PRIMARY | SECONDARY | "Levels"));
        for (field, value) in [(PRIMARY, primary), (SECONDARY, secondary)] {
            if let Some(value) = value {
                fields.push((field.to_string(), Tag::String(value)));
            }
        }
        fields.push(("Levels".to_string(), Tag::Int(levels)));
        let stored = Arc::new(Tag::Compound(fields));
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, stored)
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
        if levels > 0 {
            let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
            self.sound_from(
                center,
                "minecraft:block.beacon.power_select",
                BLOCKS_SOURCE,
                1.0,
                1.0,
                None,
            );
        }
        self.send_beacon_data();
    }

    /// Маяки прогруженного чанка: настроенные помнятся по своим данным.
    pub(super) fn wake_beacons(&mut self, chunk: column_worldgen::service::ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        let found: Vec<Pos> = cached.full.chunk.block_entity_nbt.keys().copied().collect();
        for pos in found {
            if self.kind_at(pos) == "beacon" {
                self.beacons.entry(pos).or_default();
            }
        }
    }

    pub(super) fn forget_beacons(
        &mut self,
        chunks: &column_worldgen::fxhash::FxHashSet<column_worldgen::service::ChunkPos>,
    ) {
        self.beacons
            .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
    }
}

#[cfg(test)]
mod tests {
    use super::allowed;

    #[test]
    fn effects_follow_pyramid_height() {
        let speed = Some("minecraft:speed");
        let regeneration = Some("minecraft:regeneration");
        let strength = Some("minecraft:strength");
        assert!(allowed(speed, None, 1));
        assert!(!allowed(strength, None, 2));
        assert!(allowed(strength, None, 3));
        assert!(!allowed(speed, speed, 3));
        assert!(allowed(speed, speed, 4));
        assert!(allowed(speed, regeneration, 4));
        assert!(!allowed(speed, strength, 4));
        assert!(!allowed(regeneration, None, 4));
    }
}
