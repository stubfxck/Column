//! Ломание блоков игроком в выживании: твердость блоков, скорость и пригодность инструментов
//! (`Player.getDestroySpeed`, `BlockBehaviour.getDestroyProgress`, компонент `minecraft:tool`).

use crate::items::Items;
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::fxhash::FxHashMap;
use serde_json::Value;
use std::collections::HashSet;

struct Rule {
    blocks: HashSet<String>,
    speed: Option<f32>,
    correct: Option<bool>,
}

struct Tool {
    rules: Vec<Rule>,
    speed: f32,
    damage: i32,
}

/// Помехи и подспорья копающему.
pub struct Digger {
    /// Уровень эффективности на инструменте.
    pub efficiency: i32,
    /// Усиление спешки или силы источника и усталости, если они есть.
    pub haste: Option<i32>,
    pub fatigue: Option<i32>,
    /// Глаза под водой.
    pub submerged: bool,
    pub on_ground: bool,
}

pub struct Mining {
    /// Твердость (`-1` у неразрушимых) и нужен ли подходящий инструмент, по имени блока.
    blocks: FxHashMap<String, (f32, bool)>,
    /// Инструменты по номеру предмета.
    tools: FxHashMap<i32, Tool>,
}

impl Mining {
    pub fn load(data: &DataDir, items: &Items) -> Result<Self, String> {
        let mut blocks = FxHashMap::default();
        for line in data.derived("mining")?.lines() {
            let mut parts = line.split(' ');
            let entry = (|| {
                let name = parts.next()?;
                let hardness = parts.next()?.parse().ok()?;
                Some((name.to_string(), (hardness, parts.next()? == "1")))
            })();
            let (name, block) = entry.ok_or_else(|| format!("mining.txt: {line}"))?;
            blocks.insert(name, block);
        }
        let mut tools = FxHashMap::default();
        for (id, name) in (0..).zip(items.names()) {
            let path = name.strip_prefix("minecraft:").unwrap_or(name);
            let report = data.report(&format!("minecraft/components/item/{path}"))?;
            let tool = &report["components"]["minecraft:tool"];
            if tool.is_null() {
                continue;
            }
            let rules = tool["rules"].as_array().into_iter().flatten();
            let rules = rules
                .map(|rule| {
                    Ok(Rule {
                        blocks: block_set(data, &rule["blocks"])?,
                        speed: rule["speed"].as_f64().map(|v| v as f32),
                        correct: rule["correct_for_drops"].as_bool(),
                    })
                })
                .collect::<Result<_, String>>()?;
            let speed = tool["default_mining_speed"].as_f64().unwrap_or(1.0) as f32;
            let damage = tool["damage_per_block"].as_i64().unwrap_or(1) as i32;
            tools.insert(
                id,
                Tool {
                    rules,
                    speed,
                    damage,
                },
            );
        }
        Ok(Self { blocks, tools })
    }

    /// Твердость блока и нужен ли для добычи подходящий инструмент.
    pub fn block(&self, block: &str) -> (f32, bool) {
        self.blocks.get(block).copied().unwrap_or((0.0, false))
    }

    /// Износ инструмента за один блок: нуля не бывает только у инструментов.
    pub fn damage(&self, item: i32) -> Option<i32> {
        self.tools.get(&item).map(|tool| tool.damage)
    }

    /// `Tool.getMiningSpeed`: первое правило со скоростью, подходящее блоку.
    pub fn speed(&self, item: Option<i32>, block: &str) -> f32 {
        let Some(tool) = item.and_then(|item| self.tools.get(&item)) else {
            return 1.0;
        };
        let rules = tool.rules.iter();
        let mut rules = rules.filter(|rule| rule.blocks.contains(block));
        rules.find_map(|rule| rule.speed).unwrap_or(tool.speed)
    }

    /// `Tool.isCorrectForDrops`.
    pub fn suits(&self, item: Option<i32>, block: &str) -> bool {
        let tool = item.and_then(|item| self.tools.get(&item));
        let rules = tool.into_iter().flat_map(|tool| &tool.rules);
        let mut rules = rules.filter(|rule| rule.blocks.contains(block));
        rules.find_map(|rule| rule.correct).unwrap_or(false)
    }

    /// Выпадет ли добыча (`Player.hasCorrectToolForDrops`).
    pub fn harvests(&self, item: Option<i32>, block: &str) -> bool {
        !self.block(block).1 || self.suits(item, block)
    }

    /// `getDestroyProgress`: какую долю блока игрок ломает за тик.
    pub fn progress(&self, item: Option<i32>, block: &str, digger: &Digger) -> f32 {
        let (hardness, _) = self.block(block);
        if hardness == -1.0 {
            return 0.0;
        }
        let mut speed = self.speed(item, block);
        if speed > 1.0 && digger.efficiency > 0 {
            // зачарование прибавляет квадрат уровня и еще единицу
            speed += (digger.efficiency * digger.efficiency + 1) as f32;
        }
        if let Some(level) = digger.haste {
            speed *= 1.0 + (level + 1) as f32 * 0.2;
        }
        if let Some(level) = digger.fatigue {
            speed *= match level {
                0 => 0.3,
                1 => 0.09,
                2 => 0.0027,
                _ => 8.1e-4,
            };
        }
        if digger.submerged {
            speed *= 0.2;
        }
        if !digger.on_ground {
            speed /= 5.0;
        }
        let modifier = if self.harvests(item, block) {
            30.0
        } else {
            100.0
        };
        speed / hardness / modifier
    }
}

/// Блоки правила: тег, имя или перечень.
fn block_set(data: &DataDir, value: &Value) -> Result<HashSet<String>, String> {
    match value {
        Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => Ok(data.block_tag(tag)?.into_iter().collect()),
            None => Ok(HashSet::from([full_id(s)])),
        },
        Value::Array(list) => {
            let mut all = HashSet::new();
            for entry in list {
                all.extend(block_set(data, entry)?);
            }
            Ok(all)
        }
        _ => Err(format!("ожидался тег или перечень блоков, а не {value}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registries::Registries;

    #[test]
    fn tool_speeds_match_vanilla() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let mining = Mining::load(&data, &items).unwrap();
        let golden = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/mining_speed.txt"
        ))
        .unwrap();

        let mut tools = 0;
        for line in golden.lines() {
            let mut parts = line.split(' ');
            let item = items.id(parts.next().unwrap()).unwrap();
            let expected: FxHashMap<&str, (f32, bool)> = parts
                .map(|p| {
                    let f: Vec<&str> = p.split(',').collect();
                    (f[0], (f[1].parse().unwrap(), f[2] == "1"))
                })
                .collect();
            for block in mining.blocks.keys() {
                let actual = (
                    mining.speed(Some(item), block),
                    mining.suits(Some(item), block),
                );
                let expected = expected.get(block.as_str()).copied();
                assert_eq!(
                    actual,
                    expected.unwrap_or((1.0, false)),
                    "{} по {block}",
                    items.name(item)
                );
            }
            tools += 1;
        }
        assert_eq!(tools, mining.tools.len());
        assert!(tools > 30 && mining.blocks.len() > 1000);
    }
}
