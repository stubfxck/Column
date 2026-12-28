//! Компас с магнетитом (`CompassItem`, `LodestoneTracker`): щелчок по магнетиту запоминает его,
//! сломанный магнетит компас забывает.

use super::actions::{MAIN, chunk_of_block};
use super::containers::{PLAYERS_SOURCE, add_to_inventory};
use super::{Game, ticking};
use crate::items::{Items, Stack};
use crate::placement::Pos;
use column_protocol::wire::{Reader, Writer};
use column_worldgen::nbt::Tag;

const TRACKER: &str = "minecraft:lodestone_tracker";

impl Game<'_> {
    fn lodestone_at(&self, pos: Pos) -> bool {
        self.shared.world.blocks.reg.name(self.block(pos)) == "minecraft:lodestone"
    }

    pub(super) fn use_compass(&mut self, id: u64, slot: usize, pos: Pos) -> bool {
        let table = &self.shared.item_table;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = player.inventory[slot].as_ref();
        if held.is_none_or(|s| table.name(s.item) != "minecraft:compass") || !self.lodestone_at(pos)
        {
            return false;
        }
        let dimension = self.dimension.id;
        let at = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        self.sound_from(
            at,
            "minecraft:item.lodestone_compass.lock",
            PLAYERS_SOURCE,
            1.0,
            1.0,
            None,
        );
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        let creative = player.creative();
        let Some(stack) = &mut player.inventory[slot] else {
            return true;
        };
        if !creative && stack.count == 1 {
            set_target(table, stack, Some((dimension, pos)));
        } else {
            let mut locked = stack.clone();
            locked.count = 1;
            set_target(table, &mut locked, Some((dimension, pos)));
            if !creative {
                stack.count -= 1;
            }
            // не влезший компас выпадает под ноги
            if add_to_inventory(table, player, &locked) > 0 {
                self.throw(id, locked);
            }
        }
        self.send_inventory(id);
        true
    }

    /// Компасы у игроков забывают магнетит, которого на месте больше нет.
    pub(super) fn tick_compasses(&mut self) {
        let table = &self.shared.item_table;
        let Some(compass) = table.id("minecraft:compass") else {
            return;
        };
        let dimension = self.dimension.id;
        let mut lost = Vec::new();
        for (&id, player) in &self.players {
            // рюкзак, пояс и вторая рука
            for (at, stack) in player.inventory.iter().enumerate().skip(MAIN) {
                let Some(stack) = stack.as_ref().filter(|s| s.item == compass) else {
                    continue;
                };
                let Some((target, pos)) = target(table, stack) else {
                    continue;
                };
                // в невыгруженном чанке блока не видно, поэтому судить рано
                if target == dimension
                    && ticking(&self.slots, chunk_of_block(pos))
                    && !self.lodestone_at(pos)
                {
                    lost.push((id, at));
                }
            }
        }
        for (id, at) in lost {
            if let Some(player) = self.players.get_mut(&id)
                && let Some(stack) = &mut player.inventory[at]
            {
                set_target(table, stack, None);
                self.send_inventory(id);
            }
        }
    }
}

/// Ставит компасу цель; без цели он остается компасом с магнетита, но крутится.
fn set_target(table: &Items, stack: &mut Stack, target: Option<(&str, Pos)>) {
    let Some(kind) = table.component_type(TRACKER) else {
        return;
    };
    let mut w = Writer::new();
    let mut fields = Vec::new();
    w.bool(target.is_some());
    if let Some((dimension, pos)) = target {
        w.string(dimension);
        w.position(pos.0, pos.1, pos.2);
        let at = Tag::Compound(vec![
            ("dimension".to_string(), Tag::String(dimension.into())),
            ("pos".to_string(), Tag::IntArray(vec![pos.0, pos.1, pos.2])),
        ]);
        fields.push(("target".to_string(), at));
    }
    w.bool(true);
    table.set_component(stack, kind, Some((w.into_vec(), Tag::Compound(fields))));
}

/// Куда смотрит компас: измерение и блок.
fn target(table: &Items, stack: &Stack) -> Option<(String, Pos)> {
    let kind = table.component_type(TRACKER)?;
    match table.component(stack, kind) {
        (Some(wire), _) => {
            let mut r = Reader::new(wire);
            if !r.bool().ok()? {
                return None;
            }
            let dimension = r.string(256).ok()?.to_string();
            let pos = r.position().ok()?;
            Some((dimension, pos))
        }
        (None, saved) => {
            let at = saved?.get("target")?;
            let dimension = at.get("dimension")?.as_str()?.to_string();
            match at.get("pos")? {
                Tag::IntArray(pos) if pos.len() == 3 => Some((dimension, (pos[0], pos[1], pos[2]))),
                _ => None,
            }
        }
    }
}
