//! Пиглины: золотая броня их успокаивает, за слиток они меняются, в чужом мире превращаются в
//! зомби, а обиженный зовет своих.

use column_worldgen::dimension::Dimension;
use column_worldgen::random::Random;

use super::{Game, Mob, Wish, squared};
use crate::items::Stack;
use crate::mobs::Kind;

pub(super) const PIGLIN: &str = "minecraft:piglin";
const INGOT: &str = "minecraft:gold_ingot";
const BARTER: &str = "minecraft:gameplay/piglin_bartering";
/// Сколько тиков разглядывает слиток и терпит чужой мир.
const ADMIRE: i32 = 120;
const HOMESICK: i32 = 300;
/// Докуда слышно обиженного и виден брошенный слиток.
const HORDE: f64 = 16.0;
const SCENT: f64 = 8.0;

/// Кто зомбируется вне Нижнего мира.
pub(super) fn homesick(kind: &Kind) -> bool {
    matches!(
        kind.name.as_str(),
        "minecraft:piglin" | "minecraft:piglin_brute" | "minecraft:hoglin"
    )
}

impl Game<'_> {
    /// Есть ли на игроке хоть одна вещь из `piglin_safe_armor`.
    pub(super) fn wears_gold(&self, id: u64) -> bool {
        let Some(safe) = self
            .shared
            .registries
            .tag("item", "minecraft:piglin_safe_armor")
        else {
            return false;
        };
        self.players.get(&id).is_some_and(|p| {
            (5..9).any(|slot| {
                p.inventory[slot]
                    .as_ref()
                    .is_some_and(|s| safe.contains(&s.item))
            })
        })
    }

    /// Вне Нижнего мира пиглины и хоглины зомбируются. `false`, если уже превратился.
    pub(super) fn acclimate(&mut self, mob: &mut Mob, kind: &Kind) -> bool {
        let into = match kind.name.as_str() {
            "minecraft:piglin" | "minecraft:piglin_brute" => "minecraft:zombified_piglin",
            "minecraft:hoglin" => "minecraft:zoglin",
            _ => return true,
        };
        if mob.inert || self.dimension.index() == Dimension::NETHER.index() {
            return true;
        }
        mob.converting += 1;
        if mob.converting <= HOMESICK {
            return true;
        }
        let Some(next) = self.shared.kinds.find(into) else {
            return true;
        };
        self.transform_mob(mob, next);
        false
    }

    fn ingot(&self) -> Option<i32> {
        self.shared.item_table.id(INGOT)
    }

    /// Слиток из рук игрока.
    pub(super) fn barter_interact(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let held = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref())
            .map(|s| s.item);
        if held.is_none() || held != self.ingot() {
            return false;
        }
        let shared = self.shared;
        let Some(mob) = self.mobs.get_mut(&entity).filter(|m| m.alive()) else {
            return false;
        };
        if shared.kinds.get(mob.kind).name != PIGLIN
            || mob.growth < 0
            || mob.brain.admire > 0
            || mob.brain.grudge
        {
            return false;
        }
        mob.brain.admire = ADMIRE;
        mob.brain.target = None;
        self.consume(id, slot);
        true
    }

    /// Что пиглин делает вперед общих повадок: разглядывает слиток, идет за брошенным,
    /// не трогает одетых в золото.
    pub(super) fn piglin_wish(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Option<Wish> {
        if mob.brain.admire > 0 {
            mob.brain.admire -= 1;
            if mob.brain.admire == 0 {
                self.pay(mob);
            }
            return Some(Wish::default());
        }
        if mob.brain.grudge {
            return None;
        }
        if mob.brain.target.is_some_and(|t| self.wears_gold(t)) {
            mob.brain.target = None;
        }
        if mob.growth < 0 || (mob.age + id) % 5 != 0 && mob.brain.coveting.is_none() {
            return None;
        }
        let ingot = self.ingot()?;
        let low = mob.position.map(|v| v - SCENT);
        let high = mob.position.map(|v| v + SCENT);
        let found = self
            .drops
            .around(low, high)
            .into_iter()
            .filter_map(|drop| {
                let item = self.drops.get(&drop)?;
                let (min, max) = item.bounds();
                let at = [(min[0] + max[0]) / 2.0, min[1], (min[2] + max[2]) / 2.0];
                (item.stack().item == ingot).then(|| (squared(at, mob.position), drop, at))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        mob.brain.coveting = found.map(|f| f.2);
        let (apart, drop, at) = found?;
        if apart > 2.0 {
            return Some(self.approach(mob, kind, at));
        }
        let count = self.drops.get(&drop)?.stack().count;
        if count > 1 {
            self.drops.get_mut(&drop)?.set_count(count - 1);
        } else if let Some(gone) = self.drops.remove(&drop) {
            self.forget_drop(drop, &gone);
        }
        mob.brain.coveting = None;
        mob.brain.admire = ADMIRE;
        mob.brain.target = None;
        Some(Wish::default())
    }

    /// Отдает вещь из таблицы обмена в сторону ближайшего игрока.
    fn pay(&mut self, mob: &Mob) {
        let shared = self.shared;
        let goods: Vec<Stack> =
            shared
                .loot
                .reward(&shared.item_table, BARTER, 0.0, shared.world.seed);
        let toward = self
            .players
            .values()
            .map(|p| p.position)
            .min_by(|a, b| squared(*a, mob.position).total_cmp(&squared(*b, mob.position)));
        for stack in goods {
            let mut side = || self.random.next_double() * 0.1 - 0.05;
            let mut velocity = [side(), 0.2, side()];
            if let Some(at) = toward {
                let d = [at[0] - mob.position[0], at[2] - mob.position[2]];
                let far = d[0].hypot(d[1]).max(1.0e-5);
                velocity[0] += d[0] / far * 0.2;
                velocity[2] += d[1] / far * 0.2;
            }
            let from = [mob.position[0], mob.position[1] + 1.0, mob.position[2]];
            self.drop_item(from, velocity, stack, 10);
        }
    }

    /// Обиженный пиглин (и зомбированный) поднимает своих.
    pub(super) fn call_horde(&mut self, center: [f64; 3], kind: &Kind, player: u64) {
        let shared = self.shared;
        let kin: &[&str] = match kind.name.as_str() {
            "minecraft:piglin" | "minecraft:piglin_brute" => {
                &["minecraft:piglin", "minecraft:piglin_brute"]
            }
            "minecraft:zombified_piglin" => &["minecraft:zombified_piglin"],
            _ => return,
        };
        if self.prey(player).is_none() {
            return;
        }
        let low = center.map(|v| v - HORDE);
        let high = center.map(|v| v + HORDE);
        for id in self.mobs_around(low, high) {
            let Some(mob) = self.mobs.get_mut(&id) else {
                continue;
            };
            if kin.contains(&shared.kinds.get(mob.kind).name.as_str()) {
                mob.brain.grudge = true;
                mob.brain.target.get_or_insert(player);
            }
        }
    }
}
