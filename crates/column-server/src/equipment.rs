//! Добавки атрибутов от надетого и взятого в руки: свои у предметов (`attribute_modifiers`) и от
//! чар (`data/minecraft/enchantment`). Сервер считает их сам: клиент добавки из вещей не берет.

use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use serde_json::Value;

use crate::Result;
use crate::effects::{Modifier, Operation};
use crate::registries::Registries;

/// Ячейки снаряжения игрока в порядке `EquipmentSlot`: по биту на каждую.
pub const SLOTS: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];

/// Биты ячеек группы (`EquipmentSlotGroup`).
fn group(name: &str) -> u8 {
    match name {
        "any" => 0b11_1111,
        "hand" => 0b00_0011,
        "armor" => 0b11_1100,
        name => SLOTS
            .iter()
            .position(|&s| s == name)
            .map_or(0, |at| 1 << at),
    }
}

fn operation(name: &str) -> Option<Operation> {
    Some(match name {
        "add_value" => Operation::Add,
        "add_multiplied_base" => Operation::MultipliedBase,
        "add_multiplied_total" => Operation::MultipliedTotal,
        _ => return None,
    })
}

/// Добавка предмета и ячейки, в которых она действует.
#[derive(Clone, Debug)]
pub struct Worn {
    pub slots: u8,
    pub modifier: Modifier,
}

/// Собственные добавки предмета из его компонентов по умолчанию.
pub fn of_item(components: &Value, registries: &Registries) -> Vec<Worn> {
    let list = components["minecraft:attribute_modifiers"].as_array();
    let one = |entry: &Value| {
        Some(Worn {
            slots: group(entry["slot"].as_str().unwrap_or("any")),
            modifier: Modifier {
                key: entry["id"].as_str()?.to_string(),
                attribute: registries.id("attribute", entry["type"].as_str()?).ok()?,
                amount: entry["amount"].as_f64()?,
                operation: operation(entry["operation"].as_str()?)?,
            },
        })
    };
    list.into_iter().flatten().filter_map(one).collect()
}

/// `LevelBasedValue`: величина добавки по уровню чары.
enum Level {
    Constant(f32),
    Linear(f32, f32),
    Squared(f32),
    Fraction(Box<Level>, Box<Level>),
}

impl Level {
    fn at(&self, level: i32) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Linear(base, step) => base + step * (level - 1) as f32,
            Self::Squared(added) => (level * level) as f32 + added,
            Self::Fraction(top, bottom) => match bottom.at(level) {
                0.0 => 0.0,
                bottom => top.at(level) / bottom,
            },
        }
    }

    fn parse(value: &Value) -> Option<Self> {
        if let Some(constant) = value.as_f64() {
            return Some(Self::Constant(constant as f32));
        }
        let number = |key: &str| value[key].as_f64().map(|v| v as f32);
        Some(match value["type"].as_str()? {
            "minecraft:linear" => Self::Linear(number("base")?, number("per_level_above_first")?),
            "minecraft:levels_squared" => Self::Squared(number("added")?),
            "minecraft:fraction" => Self::Fraction(
                Box::new(Self::parse(&value["numerator"])?),
                Box::new(Self::parse(&value["denominator"])?),
            ),
            _ => return None,
        })
    }
}

struct Enchant {
    slots: u8,
    attribute: i32,
    id: String,
    amount: Level,
    operation: Operation,
}

/// Добавки чар по их именам.
pub struct Enchants(FxHashMap<String, Vec<Enchant>>);

impl Enchants {
    pub fn load(data: &DataDir, registries: &Registries) -> Result<Self> {
        let root = data.root().join("data/minecraft/enchantment");
        let mut found = FxHashMap::default();
        for (name, _) in registries.entries("enchantment") {
            let path = name.strip_prefix("minecraft:").unwrap_or(name);
            let file = root.join(format!("{path}.json"));
            let broken = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
            let text = std::fs::read_to_string(&file).map_err(|e| broken(&e))?;
            let json: Value = serde_json::from_str(&text).map_err(|e| broken(&e))?;
            // добавки, зависящие от места (скорость душ), сюда не входят
            let Some(list) = json["effects"]["minecraft:attributes"].as_array() else {
                continue;
            };
            let slots = json["slots"].as_array().into_iter().flatten();
            let slots = slots
                .filter_map(Value::as_str)
                .fold(0, |all, s| all | group(s));
            let effects: Vec<Enchant> = list
                .iter()
                .filter_map(|entry| {
                    Some(Enchant {
                        slots,
                        attribute: registries
                            .id("attribute", entry["attribute"].as_str()?)
                            .ok()?,
                        id: entry["id"].as_str()?.to_string(),
                        amount: Level::parse(&entry["amount"])?,
                        operation: operation(entry["operation"].as_str()?)?,
                    })
                })
                .collect();
            found.insert(name.to_string(), effects);
        }
        Ok(Self(found))
    }

    /// Добавки чары уровня `level` на вещи в ячейке с номером `slot`.
    pub fn of(&self, name: &str, level: i32, slot: usize) -> impl Iterator<Item = Modifier> {
        let held = self.0.get(name).map_or(&[][..], Vec::as_slice);
        held.iter()
            .filter(move |e| e.slots & (1 << slot) != 0)
            .map(move |e| Modifier {
                // одна чара на разных вещах не должна затирать саму себя
                key: format!("{}/{}", e.id, SLOTS[slot]),
                attribute: e.attribute,
                amount: f64::from(e.amount.at(level)),
                operation: e.operation,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enchantment_values_follow_their_levels() {
        let efficiency = Level::Squared(1.0);
        assert_eq!(efficiency.at(1), 2.0);
        assert_eq!(efficiency.at(5), 26.0);
        let strider = Level::Linear(1.0 / 3.0, 1.0 / 3.0);
        assert_eq!(strider.at(3), 1.0);
        let sweep = Level::Fraction(
            Box::new(Level::Linear(1.0, 1.0)),
            Box::new(Level::Linear(2.0, 1.0)),
        );
        assert_eq!(sweep.at(3), 0.75);
    }

    #[test]
    fn slot_groups_cover_their_slots() {
        assert_eq!(group("hand"), group("mainhand") | group("offhand"));
        assert_eq!(group("armor") | group("hand"), group("any"));
        assert_eq!(group("body"), 0);
    }
}
