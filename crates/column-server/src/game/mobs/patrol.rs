//! Дозоры разбойников (`PatrolSpawner`): днем вдали от деревень рядом с игроком изредка
//! появляется отряд с капитаном, чья смерть оставляет зловещую бутыль.

use column_worldgen::random::Random;

use super::Game;
use crate::game::survival::SPECTATOR;
use crate::rules::Rule;

const PILLAGER: &str = "minecraft:pillager";

impl Game<'_> {
    pub(in crate::game) fn tick_patrols(&mut self) {
        let rules = &self.shared.rules;
        if self.dimension.index() != 0
            || !rules.on(Rule::SpawnPatrols)
            || !rules.on(Rule::SpawnMonsters)
            || self.shared.difficulty() == 0
        {
            return;
        }
        self.raids.patrol -= 1;
        if self.raids.patrol > 0 {
            return;
        }
        self.raids.patrol += 12000 + self.random.next_int_bounded(1200);
        // первые пять дней по часам Верхнего мира дозоров нет (`timeline/early_game`)
        if self.day_time() < 120_000
            || self.sky_darken() >= 4
            || self.random.next_int_bounded(5) != 0
        {
            return;
        }
        let players: Vec<[f64; 3]> = self
            .players
            .values()
            .filter(|p| p.game_mode != SPECTATOR)
            .map(|p| p.position)
            .collect();
        if players.is_empty() {
            return;
        }
        let near = players[self.random.next_int_bounded(players.len() as i32) as usize];
        if self.village_at(near).is_some() {
            return;
        }
        let mut leg = || {
            let reach = 24 + self.random.next_int_bounded(24);
            if self.random.next_bool() {
                -reach
            } else {
                reach
            }
        };
        let (dx, dz) = (leg(), leg());
        let mut x = near[0].floor() as i32 + dx;
        let mut z = near[2].floor() as i32 + dz;
        // на грибных островах разбойники не ходят
        let ground = self.surface(x, z).unwrap_or_default();
        if self.biome_at((x, ground, z)) == "mushroom_fields" {
            return;
        }
        let group = 1 + self.shared.difficulty() as i32;
        for member in 0..group {
            if !self.send_patroller(x, z, member == 0) && member == 0 {
                return;
            }
            x += self.random.next_int_bounded(5) - self.random.next_int_bounded(5);
            z += self.random.next_int_bounded(5) - self.random.next_int_bounded(5);
        }
    }

    fn send_patroller(&mut self, x: i32, z: i32, leader: bool) -> bool {
        let Some(kind) = self.shared.kinds.find(PILLAGER) else {
            return false;
        };
        let Some(y) = self.surface(x, z) else {
            return false;
        };
        let middle = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
        let look = self.shared.kinds.get(kind);
        if self.light_at((x, y, z)).1 > 8 || !self.room_for(look.width, look.height, middle) {
            return false;
        }
        let id = self.spawn_mob(kind, middle, false);
        if let Some(mob) = self.mobs.get_mut(&id) {
            mob.captain = leader;
        }
        true
    }

    /// Капитан оставляет зловещую бутыль со случайной силой.
    pub(super) fn captain_fell(&mut self, at: [f64; 3]) {
        if !self.shared.rules.on(Rule::MobDrops) {
            return;
        }
        let table = &self.shared.item_table;
        let (Some(bottle), Some(kind)) = (
            table.id("minecraft:ominous_bottle"),
            table.component_kind("minecraft:ominous_bottle_amplifier"),
        ) else {
            return;
        };
        let mut stack = crate::items::Stack::new(bottle, 1);
        let amplifier = self.random.next_int_bounded(5);
        let mut wire = column_protocol::wire::Writer::new();
        wire.varint(amplifier);
        let value = (wire.into_vec(), column_worldgen::nbt::Tag::Int(amplifier));
        table.set_component(&mut stack, kind, Some(value));
        self.drop_item(at, [0.0, 0.2, 0.0], stack, 10);
    }
}
