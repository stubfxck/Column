//! Типы урона из данных (`data/minecraft/damage_type` и их теги). Свойства берутся из записи,
//! так что команды и наборы данных могут наносить любой тип, а не только те, что сервер наносит
//! сам.

use std::collections::HashMap;

use column_worldgen::data::DataDir;

use crate::Result;
use crate::registries::Registries;

#[derive(Debug, PartialEq)]
pub(crate) struct DamageType {
    /// Полное имя записи.
    pub name: String,
    /// Часть ключа сообщения о смерти.
    pub message: String,
    pub exhaustion: f32,
    pub bypasses_armor: bool,
    pub bypasses_invulnerability: bool,
    pub bypasses_resistance: bool,
    pub bypasses_enchantments: bool,
    pub fire: bool,
    pub explosion: bool,
    pub fall: bool,
    pub drowning: bool,
    pub no_knockback: bool,
}

// дробь здесь только из файла и не бывает «не числом»
impl Eq for DamageType {}

/// Записи живут столько же, сколько сервер, и передаются по ссылке.
pub(crate) type DamageTypes = HashMap<String, &'static DamageType>;

pub(crate) fn load(data: &DataDir, registries: &Registries) -> Result<DamageTypes> {
    let root = data.root().join("data/minecraft/damage_type");
    let mut out = DamageTypes::new();
    for (name, id) in registries.entries("damage_type") {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        let file = root.join(format!("{path}.json"));
        let broken = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
        let text = std::fs::read_to_string(&file).map_err(|e| broken(&e))?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| broken(&e))?;
        let tagged = |tag: &str| {
            registries
                .tag("damage_type", &format!("minecraft:{tag}"))
                .is_some_and(|list| list.contains(&id))
        };
        let kind = DamageType {
            name: name.to_string(),
            message: json["message_id"].as_str().unwrap_or("generic").to_string(),
            exhaustion: json["exhaustion"].as_f64().unwrap_or(0.0) as f32,
            bypasses_armor: tagged("bypasses_armor"),
            bypasses_invulnerability: tagged("bypasses_invulnerability"),
            bypasses_resistance: tagged("bypasses_resistance") || tagged("bypasses_effects"),
            bypasses_enchantments: tagged("bypasses_enchantments"),
            fire: tagged("is_fire"),
            explosion: tagged("is_explosion"),
            fall: tagged("is_fall"),
            drowning: tagged("is_drowning"),
            no_knockback: tagged("no_knockback"),
        };
        out.insert(name.to_string(), &*Box::leak(Box::new(kind)));
    }
    Ok(out)
}
