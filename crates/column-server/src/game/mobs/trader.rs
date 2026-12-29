//! Бродячий торговец: изредка приходит к игроку с двумя ламами, торгует и уходит.

use column_worldgen::dimension::Dimension;
use column_worldgen::random::Random;

use super::leash::{Holder, Leash};
use super::villager::TRADER;
use super::{Game, Mob, cell};
use crate::game::survival::SPECTATOR;
use crate::placement::Pos;
use crate::rules::Rule;

const LLAMA: &str = "minecraft:trader_llama";
/// Раз в столько тиков убывает задержка, а приходит он не чаще раза в игровой день.
const PACE: i32 = 1200;
const DELAY: i32 = 24_000;
/// Сколько он гостит.
const STAY: i32 = 48_000;
const RADIUS: i32 = 48;

/// Счетчики `WanderingTraderSpawner`.
pub(in crate::game) struct Peddler {
    wait: i32,
    delay: i32,
    chance: i32,
}

impl Default for Peddler {
    fn default() -> Self {
        Self {
            wait: PACE,
            delay: DELAY,
            chance: 25,
        }
    }
}

impl Game<'_> {
    pub(in crate::game) fn spawn_trader(&mut self) {
        let rules = &self.shared.rules;
        if !rules.on(Rule::SpawnMobs)
            || !rules.on(Rule::SpawnWanderingTraders)
            || self.dimension.index() != Dimension::OVERWORLD.index()
        {
            return;
        }
        self.peddler.wait -= 1;
        if self.peddler.wait > 0 {
            return;
        }
        self.peddler.wait = PACE;
        self.peddler.delay -= PACE;
        if self.peddler.delay > 0 {
            return;
        }
        self.peddler.delay = DELAY;
        let chance = self.peddler.chance;
        self.peddler.chance = (chance + 25).clamp(25, 75);
        if self.random.next_int_bounded(100) <= chance && self.summon_trader() {
            self.peddler.chance = 25;
        }
    }

    fn summon_trader(&mut self) -> bool {
        let players: Vec<[f64; 3]> = self
            .players
            .values()
            .filter(|p| !p.won && p.game_mode != SPECTATOR)
            .map(|p| p.position)
            .collect();
        if players.is_empty() {
            return true;
        }
        let near = players[self.random.next_int_bounded(players.len() as i32) as usize];
        if self.random.next_int_bounded(10) != 0 {
            return false;
        }
        let shared = self.shared;
        let (Some(trader), Some(llama)) = (shared.kinds.find(TRADER), shared.kinds.find(LLAMA))
        else {
            return false;
        };
        let Some(at) = self.foothold(cell(near), RADIUS, trader) else {
            return false;
        };
        let id = self.spawn_mob(trader, at, true);
        let Some(mob) = self.mobs.get_mut(&id) else {
            return false;
        };
        let uuid = mob.uuid;
        if let Some(villager) = mob.villager.as_mut() {
            villager.despawn = STAY;
            villager.stay_near(cell(at));
        }
        for _ in 0..2 {
            let Some(beside) = self.foothold(cell(at), 4, llama) else {
                continue;
            };
            let other = self.spawn_mob(llama, beside, true);
            if let Some(mob) = self.mobs.get_mut(&other) {
                mob.leash = Some(Leash::new(Holder::Mob(id, uuid)));
            }
        }
        true
    }

    /// Десять попыток найти место на поверхности рядом.
    fn foothold(&mut self, around: Pos, radius: i32, kind: usize) -> Option<[f64; 3]> {
        let look = self.shared.kinds.get(kind);
        for _ in 0..10 {
            let x = around.0 + self.random.next_int_bounded(radius * 2) - radius;
            let z = around.2 + self.random.next_int_bounded(radius * 2) - radius;
            let Some(y) = self.surface(x, z) else {
                continue;
            };
            let at = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            if self.solid_at([at[0], at[1] - 0.5, at[2]])
                && self.room_for(look.width, look.height, at)
            {
                return Some(at);
            }
        }
        None
    }

    /// Отсчет до ухода; ушедший уводит своих лам. `false`, если он ушел.
    pub(super) fn depart(&mut self, id: i32, mob: &mut Mob) -> bool {
        let Some(villager) = mob.villager.as_deref_mut().filter(|v| v.trader()) else {
            return true;
        };
        if !villager.outstayed() {
            return true;
        }
        let low = mob.position.map(|v| v - 16.0);
        let high = mob.position.map(|v| v + 16.0);
        for other in self.mobs_around(low, high) {
            let led = self.mobs.get(&other).is_some_and(|m| {
                matches!(m.leash.map(|l| l.holder), Some(Holder::Mob(held, _)) if held == id)
                    && self.shared.kinds.get(m.kind).name == LLAMA
            });
            if led {
                self.take_mob(other);
            }
        }
        false
    }
}
