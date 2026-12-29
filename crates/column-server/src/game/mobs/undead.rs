//! Зомби и жители: заражение при нападении и лечение золотым яблоком под слабостью.

use column_worldgen::random::Random;

use super::villager::Villager;
use super::{Game, Mob};
use crate::mobs::Kind;

pub(super) const ZOMBIE_VILLAGER: &str = "minecraft:zombie_villager";
const APPLE: &str = "minecraft:golden_apple";
/// Сколько тиков идет лечение: не меньше первого и еще до второго.
const CURE: i32 = 3600;
const CURE_SPREAD: i32 = 2401;

/// Кто из мертвецов бросается на жителей и может их заразить.
pub(super) fn zombie(name: &str) -> bool {
    matches!(
        name,
        "minecraft:zombie" | "minecraft:husk" | "minecraft:drowned" | ZOMBIE_VILLAGER
    )
}

impl Game<'_> {
    /// Смертельный удар зомби по жителю: на обычной сложности через раз, на сложной всегда
    /// тот встает зомби. `true`, если жителя больше нет.
    pub(super) fn infect(&mut self, attacker: &Kind, prey: &Mob) -> bool {
        if !zombie(&attacker.name) || prey.health > attacker.damage {
            return false;
        }
        let Some(villager) = prey.villager.as_deref().filter(|v| !v.trader()) else {
            return false;
        };
        let turns = match self.shared.difficulty() {
            2 => self.random.next_bool(),
            3 => true,
            _ => false,
        };
        let shared = self.shared;
        let Some(kind) = shared.kinds.find(ZOMBIE_VILLAGER).filter(|_| turns) else {
            return false;
        };
        let former = Box::new(villager.clone());
        let id = self.spawn_mob(kind, prey.position, true);
        if let Some(mob) = self.mobs.get_mut(&id) {
            mob.former = Some(former);
            mob.growth = prey.growth.min(0);
        }
        self.sound_at(
            prey.position,
            "minecraft:entity.zombie.infect",
            1.0,
            1.0,
            None,
        );
        true
    }

    /// Золотое яблоко зомби-жителю под слабостью начинает лечение.
    pub(super) fn cure_interact(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let held = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref())
            .map(|s| s.item);
        if held.is_none() || held != shared.item_table.id(APPLE) {
            return false;
        }
        let Some(mob) = self.mobs.get_mut(&entity).filter(|m| m.alive()) else {
            return false;
        };
        if shared.kinds.get(mob.kind).name != ZOMBIE_VILLAGER || mob.weakened == 0 || mob.curing > 0
        {
            return false;
        }
        mob.curing = CURE + self.random.next_int_bounded(CURE_SPREAD);
        mob.persistent = true;
        let position = mob.position;
        self.consume(id, slot);
        self.sound_at(
            position,
            "minecraft:entity.zombie_villager.cure",
            1.0,
            1.0,
            None,
        );
        true
    }

    /// Отсчет слабости и лечения. `false`, когда вместо зомби уже стоит житель.
    pub(super) fn recover(&mut self, mob: &mut Mob) -> bool {
        mob.weakened = (mob.weakened - 1).max(0);
        if mob.curing == 0 {
            return true;
        }
        mob.curing -= 1;
        if mob.curing > 0 {
            return true;
        }
        let Some(kind) = self.shared.kinds.find("minecraft:villager") else {
            return true;
        };
        let id = self.spawn_mob(kind, mob.position, true);
        if let Some(cured) = self.mobs.get_mut(&id) {
            if let Some(former) = mob.former.take() {
                cured.villager = Some(Box::new(Villager::clone(&former)));
            }
            cured.growth = mob.growth.min(0);
        }
        self.sound_at(
            mob.position,
            "minecraft:entity.zombie_villager.converted",
            1.0,
            1.0,
            None,
        );
        false
    }
}
