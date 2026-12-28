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

/// Что чара добавляет удару.
#[derive(Default)]
struct Strike {
    damage: Option<Level>,
    /// Добавка против видов из тега: небесная кара и бич членистоногих.
    versus: Vec<(String, Level)>,
    knockback: Option<Level>,
    /// Добавка к доле брони.
    breach: Option<Level>,
    /// Секунды горения жертвы.
    ignite: Option<Level>,
    thorns: Option<Thorns>,
}

/// Шипы: с таким шансом бьют обидчика и изнашиваются сами.
struct Thorns {
    chance: Level,
    min: f32,
    max: f32,
    wear: i32,
}

/// Сработавшие бы шипы.
pub struct Prickle {
    pub chance: f32,
    pub min: f32,
    pub max: f32,
    pub wear: i32,
}

impl Strike {
    fn load(effects: &Value) -> Self {
        let mut found = Self::default();
        // с условиями остаются только чары против нежити и членистоногих, игроки не из них
        let plain = |key: &str| {
            let list = effects[key].as_array()?;
            let entry = list.iter().find(|e| e["requirements"].is_null())?;
            Level::parse(&entry["effect"]["value"])
        };
        found.damage = plain("minecraft:damage");
        let list = effects["minecraft:damage"].as_array().into_iter().flatten();
        found.versus = list
            .filter_map(|e| {
                let kinds = e["requirements"]["predicate"]["minecraft:entity_type"].as_str()?;
                let level = Level::parse(&e["effect"]["value"])?;
                Some((kinds.strip_prefix('#')?.to_string(), level))
            })
            .collect();
        found.knockback = plain("minecraft:knockback");
        found.breach = plain("minecraft:armor_effectiveness");
        for entry in effects["minecraft:post_attack"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let effect = &entry["effect"];
            let sides = (entry["enchanted"].as_str(), entry["affected"].as_str());
            match sides {
                (Some("attacker"), Some("victim")) if effect["type"] == "minecraft:ignite" => {
                    found.ignite = Level::parse(&effect["duration"]);
                }
                (Some("victim"), Some("attacker")) => found.thorns = Thorns::load(entry),
                _ => {}
            }
        }
        found
    }
}

impl Thorns {
    fn load(entry: &Value) -> Option<Self> {
        let parts = entry["effect"]["effects"].as_array()?;
        let part = |kind: &str| parts.iter().find(|p| p["type"] == kind);
        let harm = part("minecraft:damage_entity")?;
        let number = |v: &Value| v.as_f64().map(|v| v as f32);
        Some(Self {
            chance: Level::parse(&entry["requirements"]["chance"]["amount"])?,
            min: number(&harm["min_damage"])?,
            max: number(&harm["max_damage"])?,
            wear: part("minecraft:change_item_damage")
                .and_then(|p| number(&p["amount"]))
                .map_or(0, |v| v as i32),
        })
    }
}

/// Добавки чар по их именам.
pub struct Enchants(
    FxHashMap<String, Vec<Enchant>>,
    FxHashMap<String, Strike>,
    /// Добавки, что действуют только на подходящем месте (скорость душ).
    FxHashMap<String, Vec<Enchant>>,
);

impl Enchants {
    pub fn load(data: &DataDir, registries: &Registries) -> Result<Self> {
        let root = data.root().join("data/minecraft/enchantment");
        let mut found = FxHashMap::default();
        let mut strikes = FxHashMap::default();
        let mut located = FxHashMap::default();
        for (name, _) in registries.entries("enchantment") {
            let path = name.strip_prefix("minecraft:").unwrap_or(name);
            let file = root.join(format!("{path}.json"));
            let broken = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
            let text = std::fs::read_to_string(&file).map_err(|e| broken(&e))?;
            let json: Value = serde_json::from_str(&text).map_err(|e| broken(&e))?;
            strikes.insert(name.to_string(), Strike::load(&json["effects"]));
            let slots = json["slots"].as_array().into_iter().flatten();
            let slots = slots
                .filter_map(Value::as_str)
                .fold(0, |all, s| all | group(s));
            let enchant = |entry: &Value| {
                Some(Enchant {
                    slots,
                    attribute: registries
                        .id("attribute", entry["attribute"].as_str()?)
                        .ok()?,
                    id: entry["id"].as_str()?.to_string(),
                    amount: Level::parse(&entry["amount"])?,
                    operation: operation(entry["operation"].as_str()?)?,
                })
            };
            let list = json["effects"]["minecraft:attributes"].as_array();
            let list = list.into_iter().flatten();
            found.insert(name.to_string(), list.filter_map(enchant).collect());
            // у зависящих от места добавки лежат внутри `all_of`
            let placed = json["effects"]["minecraft:location_changed"].as_array();
            let placed = placed.into_iter().flatten().flat_map(|entry| {
                let inner = entry["effect"]["effects"].as_array();
                inner.into_iter().flatten()
            });
            let placed = placed.filter(|e| e["type"] == "minecraft:attribute");
            located.insert(name.to_string(), placed.filter_map(enchant).collect());
        }
        Ok(Self(found, strikes, located))
    }

    /// Что чара добавляет к урону удара.
    pub fn damage(&self, name: &str, level: i32) -> f32 {
        self.strike(name, |s| &s.damage, level)
    }

    /// Что чара добавляет против существ из тегов, что подходят под `fits`.
    pub fn damage_against(&self, name: &str, level: i32, fits: impl Fn(&str) -> bool) -> f32 {
        let versus = self.1.get(name).map_or(&[][..], |s| &s.versus);
        versus
            .iter()
            .filter(|v| fits(&v.0))
            .map(|v| v.1.at(level))
            .sum()
    }

    /// Насколько чара меняет долю урона, что держит броня цели (пролом).
    pub fn armor_effectiveness(&self, name: &str, level: i32) -> f32 {
        self.strike(name, |s| &s.breach, level)
    }

    /// Добавка к силе отбрасывания.
    pub fn knockback(&self, name: &str, level: i32) -> f32 {
        self.strike(name, |s| &s.knockback, level)
    }

    /// Сколько секунд после удара горит жертва.
    pub fn ignite(&self, name: &str, level: i32) -> f32 {
        self.strike(name, |s| &s.ignite, level)
    }

    fn strike(&self, name: &str, part: fn(&Strike) -> &Option<Level>, level: i32) -> f32 {
        let value = self.1.get(name).and_then(|s| part(s).as_ref());
        value.map_or(0.0, |v| v.at(level))
    }

    /// Шипы этой чары, если они у нее есть.
    pub fn thorns(&self, name: &str, level: i32) -> Option<Prickle> {
        let thorns = self.1.get(name)?.thorns.as_ref()?;
        Some(Prickle {
            chance: thorns.chance.at(level),
            min: thorns.min,
            max: thorns.max,
            wear: thorns.wear,
        })
    }

    /// Добавки чары уровня `level` на вещи в ячейке с номером `slot`.
    pub fn of(&self, name: &str, level: i32, slot: usize) -> impl Iterator<Item = Modifier> {
        Self::fitting(self.0.get(name), level, slot)
    }

    /// То же для добавок, что действуют только на подходящем месте.
    pub fn located(&self, name: &str, level: i32, slot: usize) -> impl Iterator<Item = Modifier> {
        Self::fitting(self.2.get(name), level, slot)
    }

    fn fitting(
        held: Option<&Vec<Enchant>>,
        level: i32,
        slot: usize,
    ) -> impl Iterator<Item = Modifier> {
        let held = held.map_or(&[][..], Vec::as_slice);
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
    fn strikes_read_their_parts() {
        let linear = |base: f64, step: f64| {
            serde_json::json!({
                "type": "minecraft:linear", "base": base, "per_level_above_first": step
            })
        };
        let add =
            |value| serde_json::json!({ "effect": { "type": "minecraft:add", "value": value } });
        let mut against_undead = add(linear(2.5, 2.5));
        against_undead["requirements"] =
            serde_json::json!({ "condition": "minecraft:entity_properties" });
        let effects = serde_json::json!({
            "minecraft:damage": [against_undead],
            "minecraft:knockback": [add(linear(1.0, 1.0))],
            "minecraft:post_attack": [
                {
                    "enchanted": "attacker", "affected": "victim",
                    "effect": { "type": "minecraft:ignite", "duration": linear(4.0, 4.0) }
                },
                {
                    "enchanted": "victim", "affected": "attacker",
                    "requirements": { "chance": { "amount": linear(0.15, 0.15) } },
                    "effect": { "type": "minecraft:all_of", "effects": [
                        { "type": "minecraft:damage_entity", "min_damage": 1.0, "max_damage": 5.0 },
                        { "type": "minecraft:change_item_damage", "amount": 2.0 }
                    ] }
                }
            ]
        });
        let strike = Strike::load(&effects);
        // урон только против нежити к игроку не прибавляется
        assert!(strike.damage.is_none());
        assert_eq!(strike.knockback.unwrap().at(2), 2.0);
        assert_eq!(strike.ignite.unwrap().at(2), 8.0);
        let thorns = strike.thorns.unwrap();
        assert_eq!((thorns.min, thorns.max, thorns.wear), (1.0, 5.0, 2));
        assert!((thorns.chance.at(3) - 0.45).abs() < 1e-6);
    }

    #[test]
    fn slot_groups_cover_their_slots() {
        assert_eq!(group("hand"), group("mainhand") | group("offhand"));
        assert_eq!(group("armor") | group("hand"), group("any"));
        assert_eq!(group("body"), 0);
    }
}
