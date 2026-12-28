//! Мелкие природные повадки: зомби тонут и становятся утопленниками, пауки лазают по стенам,
//! снежного голема стригут, а железного чинят слитком.

use column_protocol::clientbound::play;
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;

use super::{Game, Mob, cell};
use crate::effects::Instance;
use crate::game::actions::{chunk_of_block, eye_position};
use crate::items::Stack;
use crate::mobs::Kind;

/// Сколько тиков под водой до начала превращения и сколько длится оно само.
const SOAK: i32 = 600;
const TURNING: i32 = 300;
/// События мира: стал утопленником, кадавр стал зомби.
const DROWNED: i32 = 1040;
const HUSK_TURNED: i32 = 1041;

pub(super) fn climbs(kind: &Kind) -> bool {
    matches!(
        kind.name.as_str(),
        "minecraft:spider" | "minecraft:cave_spider"
    )
}

/// Кто тонет и превращается.
pub(super) fn soaks(kind: &Kind) -> bool {
    matches!(kind.name.as_str(), "minecraft:zombie" | "minecraft:husk")
}

impl Game<'_> {
    /// Чем еще награждает удар: пещерный паук и пчела травят, скелет-иссушитель сушит, кадавр
    /// морит голодом. Сложность берется свежего мира, без местной.
    pub(super) fn sting(&mut self, kind: &Kind, target: u64) {
        // хоглин подбрасывает
        if matches!(
            kind.name.as_str(),
            "minecraft:hoglin" | "minecraft:zoglin"
        ) && let Some(player) = self.players.get(&target)
        {
            player
                .out
                .packet(play::set_entity_motion(player.entity_id, [0.0, 0.6, 0.0]));
        }
        let difficulty = self.shared.difficulty();
        let harsh = |normal: i32, hard: i32| match difficulty {
            2 => normal,
            3 => hard,
            _ => 0,
        };
        let (name, ticks) = match kind.name.as_str() {
            "minecraft:cave_spider" => ("minecraft:poison", harsh(140, 300)),
            "minecraft:bee" => ("minecraft:poison", harsh(200, 360)),
            "minecraft:wither_skeleton" => ("minecraft:wither", 200),
            "minecraft:husk" => ("minecraft:hunger", 140 * harsh(1, 2)),
            _ => return,
        };
        if ticks > 0
            && let Some(effect) = self.shared.effects.id(name)
        {
            self.add_effect(target, Instance::new(effect, ticks, 0));
        }
    }

    /// `Zombie.tick`: под водой зомби становится утопленником, кадавр сперва зомби.
    /// `false`, если превратился.
    pub(super) fn soak(&mut self, mob: &mut Mob, kind: &Kind) -> bool {
        let into = match kind.name.as_str() {
            "minecraft:zombie" => ("minecraft:drowned", DROWNED),
            "minecraft:husk" => ("minecraft:zombie", HUSK_TURNED),
            _ => return true,
        };
        if mob.inert {
            return true;
        }
        if mob.converting == 0 {
            let eyes = cell(mob.eyes(kind));
            let state = self.block(eyes);
            let water = Fluid::of(&self.shared.world.blocks, state).is_some_and(|f| !f.lava);
            mob.soaked_for = if water { mob.soaked_for + 1 } else { 0 };
            if mob.soaked_for >= SOAK {
                mob.converting = TURNING;
            }
            return true;
        }
        mob.converting -= 1;
        if mob.converting > 0 {
            return true;
        }
        let Some(next) = self.shared.kinds.find(into.0) else {
            return true;
        };
        self.transform_mob(mob, next);
        let at = cell(mob.position);
        let event = play::level_event(into.1, at, 0);
        self.send_to_viewers(chunk_of_block(at), &event, None);
        false
    }

    /// Ножницы по снежному голему снимают тыкву, слиток железа лечит железного.
    pub(super) fn golem_interact(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        let by = eye_position(player);
        let item = shared.item_table.name(item);
        let Some(mob) = self.mobs.get_mut(&entity).filter(|m| m.alive()) else {
            return false;
        };
        let kind = shared.kinds.get(mob.kind);
        let position = mob.position;
        match (kind.name.as_str(), item) {
            ("minecraft:snow_golem", "minecraft:shears") if !mob.sheared => {
                mob.sheared = true;
                self.sound_at(
                    position,
                    "minecraft:entity.snow_golem.shear",
                    1.0,
                    1.0,
                    None,
                );
                if let Some(pumpkin) = shared.item_table.id("minecraft:carved_pumpkin") {
                    let drop = [position[0], position[1] + kind.eye, position[2]];
                    self.drop_item(drop, [0.0, 0.1, 0.0], Stack::new(pumpkin, 1), 10);
                }
                self.wear(id, slot, 1);
                true
            }
            ("minecraft:iron_golem", "minecraft:iron_ingot") if mob.health < kind.health => {
                mob.health = (mob.health + 25.0).min(kind.health);
                let pitch = 1.0 + (self.random.next_float() - self.random.next_float()) * 0.2;
                let at = [position[0], by[1], position[2]];
                self.sound_at(at, "minecraft:entity.iron_golem.repair", 1.0, pitch, None);
                self.consume(id, slot);
                true
            }
            _ => false,
        }
    }
}
