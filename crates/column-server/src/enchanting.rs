//! Стол зачарований (`EnchantmentMenu`): полки вокруг, цены строк, подсказки и сами чары.
//!
//! Все выводится из зерна игрока и числа полок, поэтому совпадает с ванилью число в число.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::BlockData;
use column_worldgen::random::{LegacyRandom, Random};

use crate::loot::Loot;
use crate::placement::{Pos, tagged};

/// Что стол предлагает за лежащую в нем вещь.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Offer {
    /// Требуемый уровень каждой строки; 0 у пустой.
    pub costs: [i32; 3],
    /// Номер чар из подсказки и их уровень; -1 без подсказки.
    pub clue: [i32; 3],
    pub level: [i32; 3],
}

impl Default for Offer {
    fn default() -> Self {
        Self {
            costs: [0; 3],
            clue: [-1; 3],
            level: [-1; 3],
        }
    }
}

impl Offer {
    /// Полоски окна по порядку: цены, зерно, подсказки, уровни подсказок.
    pub fn data(&self, seed: i32) -> [i16; 10] {
        let [a, b, c] = self.costs.map(|v| v as i16);
        let [d, e, f] = self.clue.map(|v| v as i16);
        let [g, h, i] = self.level.map(|v| v as i16);
        [a, b, c, seed as i16, d, e, f, g, h, i]
    }
}

/// Полки из `BOOKSHELF_OFFSETS`, от которых стол не загорожен (`isValidBookShelf`).
pub fn bookshelves(data: &BlockData, table: Pos, block: impl Fn(Pos) -> StateId) -> i32 {
    let mut count = 0;
    for dx in -2..=2i32 {
        for dz in -2..=2i32 {
            if dx.abs() != 2 && dz.abs() != 2 {
                continue;
            }
            for dy in 0..=1 {
                let shelf = (table.0 + dx, table.1 + dy, table.2 + dz);
                let near = (table.0 + dx / 2, table.1 + dy, table.2 + dz / 2);
                if tagged(data, "minecraft:enchantment_power_provider", block(shelf))
                    && tagged(data, "minecraft:enchantment_power_transmitter", block(near))
                {
                    count += 1;
                }
            }
        }
    }
    count
}

/// Случайные числа строки стола.
fn row_random(seed: i32, row: usize) -> LegacyRandom {
    LegacyRandom::new(i64::from(seed.wrapping_add(row as i32)))
}

/// Цены и подсказки (`slotsChanged`).
pub fn offer(loot: &Loot, item: i32, seed: i32, shelves: i32) -> Offer {
    let mut offer = Offer::default();
    let mut random = LegacyRandom::new(i64::from(seed));
    for (row, cost) in offer.costs.iter_mut().enumerate() {
        *cost = loot.table_cost(&mut random, row as i32, shelves, item);
        if *cost < row as i32 + 1 {
            *cost = 0;
        }
    }
    for row in 0..3 {
        if offer.costs[row] == 0 {
            continue;
        }
        let mut random = row_random(seed, row);
        let list = loot.table_list(&mut random, item, offer.costs[row]);
        if !list.is_empty() {
            let (number, level) = list[random.next_int_bounded(list.len() as i32) as usize];
            offer.clue[row] = number as i32;
            offer.level[row] = level;
        }
    }
    offer
}

/// Чары, которые наложит строка `row` с такой ценой.
pub fn chosen(loot: &Loot, item: i32, seed: i32, row: usize, cost: i32) -> Vec<(usize, i32)> {
    loot.table_list(&mut row_random(seed, row), item, cost)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use column_worldgen::data::DataDir;

    use super::*;
    use crate::items::Items;
    use crate::registries::Registries;

    #[test]
    fn table_offers_match_vanilla() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let blocks = BlockData::load(&data).unwrap();
        let state = |name: &str| blocks.reg.default_state(name).unwrap();
        let (shelf, stone) = (state("minecraft:bookshelf"), state("minecraft:stone"));
        let golden = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/enchant_table.txt"
        ))
        .unwrap();

        let (mut cases, mut full) = (0, 0);
        for line in golden.lines() {
            let parts: Vec<&str> = line.split(' ').collect();
            let item: i32 = parts[0].parse().unwrap();
            let seed: i32 = parts[1].parse().unwrap();
            let mut world = HashMap::new();
            for (list, block) in [(parts[2], shelf), (parts[3], stone)] {
                for at in list.split(',').skip(1) {
                    let mut axis = at.split('/').map(|v| v.parse::<i32>().unwrap());
                    let mut next = || axis.next().unwrap();
                    world.insert((next(), next(), next()), block);
                }
            }
            let shelves = bookshelves(&blocks, (0, 0, 0), |pos| {
                world.get(&pos).copied().unwrap_or(blocks.air)
            });
            let got = offer(&loot, item, seed, shelves);
            for row in 0..3 {
                let shown = format!("{}:{}:{}", got.costs[row], got.clue[row], got.level[row]);
                assert_eq!(shown, parts[4 + row], "строка {row}: {line}");
                let want = parts[7 + row];
                if want == "-" {
                    assert!(
                        got.costs[row] == 0
                            || chosen(&loot, item, seed, row, got.costs[row]).is_empty(),
                        "строка {row}: {line}"
                    );
                    continue;
                }
                let mut ours = chosen(&loot, item, seed, row, got.costs[row]);
                let mut theirs: Vec<(usize, i32)> = want
                    .split(',')
                    .skip(1)
                    .map(|e| {
                        let (number, level) = e.split_once(':').unwrap();
                        (number.parse().unwrap(), level.parse().unwrap())
                    })
                    .collect();
                ours.sort_unstable();
                theirs.sort_unstable();
                assert_eq!(ours, theirs, "строка {row}: {line}");
            }
            cases += 1;
            full += usize::from(got.costs[2] == 30);
        }
        assert!(
            cases >= 3000 && full > 0,
            "случаев {cases}, с полным набором полок {full}"
        );
    }
}
