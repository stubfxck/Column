//! Настройки спавнеров испытаний: реестр `trial_spawner` из датапака.

use std::sync::Arc;

use column_worldgen::data::{DataDir, full_id};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use serde_json::Value;

const EJECT: [&str; 2] = [
    "minecraft:spawners/trial_chamber/consumables",
    "minecraft:spawners/trial_chamber/key",
];

#[derive(Debug, Clone, PartialEq)]
pub struct TrialConfig {
    pub spawn_range: f64,
    total: f32,
    total_per_player: f32,
    simultaneous: f32,
    simultaneous_per_player: f32,
    pub ticks_between_spawn: i64,
    /// Из чего выбирается следующее существо: вес и `SpawnData`.
    pub potentials: Vec<(i32, Tag)>,
    /// Таблицы наград: вес и имя.
    pub eject: Vec<(i32, String)>,
}

impl Default for TrialConfig {
    fn default() -> Self {
        Self {
            spawn_range: 4.0,
            total: 6.0,
            total_per_player: 2.0,
            simultaneous: 2.0,
            simultaneous_per_player: 1.0,
            ticks_between_spawn: 40,
            potentials: Vec::new(),
            eject: EJECT.iter().map(|&t| (1, t.to_string())).collect(),
        }
    }
}

impl TrialConfig {
    /// Сколько всего существ за испытание, когда игроков `extra` сверх первого.
    pub fn total_mobs(&self, extra: usize) -> i32 {
        (self.total + self.total_per_player * extra as f32).floor() as i32
    }

    /// Сколько их может быть разом.
    pub fn simultaneous_mobs(&self, extra: usize) -> usize {
        (self.simultaneous + self.simultaneous_per_player * extra as f32).floor() as usize
    }

    pub fn parse(json: &Value) -> Self {
        let mut config = Self::default();
        let float = |name: &str, fallback: f32| {
            let value = json[name].as_f64();
            value.map_or(fallback, |v| v as f32)
        };
        config.total = float("total_mobs", config.total);
        config.total_per_player = float("total_mobs_added_per_player", config.total_per_player);
        config.simultaneous = float("simultaneous_mobs", config.simultaneous);
        config.simultaneous_per_player = float(
            "simultaneous_mobs_added_per_player",
            config.simultaneous_per_player,
        );
        if let Some(range) = json["spawn_range"].as_f64() {
            config.spawn_range = range;
        }
        if let Some(ticks) = json["ticks_between_spawn"].as_i64() {
            config.ticks_between_spawn = ticks;
        }
        let weight = |entry: &Value| entry["weight"].as_i64().unwrap_or(1) as i32;
        if let Some(list) = json["spawn_potentials"].as_array() {
            config.potentials = list
                .iter()
                .map(|e| (weight(e), crate::advancements::component(&e["data"])))
                .collect();
        }
        if let Some(list) = json["loot_tables_to_eject"].as_array() {
            config.eject = list
                .iter()
                .filter_map(|e| Some((weight(e), full_id(e["data"].as_str()?))))
                .collect();
        }
        config
    }
}

#[derive(Debug, Default)]
pub struct TrialConfigs {
    named: FxHashMap<String, Arc<TrialConfig>>,
}

impl TrialConfigs {
    pub fn load(data: &DataDir) -> Result<Self, String> {
        let root = data.root().join("data/minecraft/trial_spawner");
        let mut named = FxHashMap::default();
        let mut folders = vec![(root, String::new())];
        while let Some((folder, prefix)) = folders.pop() {
            // в урезанных данных реестра может не быть: тогда настройки только из блока
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries {
                let path = entry.map_err(|e| e.to_string())?.path();
                let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                let Some(stem) = stem else {
                    continue;
                };
                if path.is_dir() {
                    folders.push((path, format!("{prefix}{stem}/")));
                    continue;
                }
                let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let json: Value =
                    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                let name = format!("minecraft:{prefix}{stem}");
                named.insert(name, Arc::new(TrialConfig::parse(&json)));
            }
        }
        Ok(Self { named })
    }

    pub fn get(&self, name: &str) -> Option<Arc<TrialConfig>> {
        self.named.get(&full_id(name)).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_chamber_configs_load() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let configs = TrialConfigs::load(&data).unwrap();
        let name = "minecraft:trial_chamber/melee/zombie/ominous";
        let ominous = configs.get(name).expect(name);
        assert_eq!(ominous.ticks_between_spawn, 20);
        assert_eq!(ominous.total_mobs(0), 6);
        assert_eq!(ominous.simultaneous_mobs(2), 4);
        assert_eq!(ominous.potentials.len(), 1);
        let key = "minecraft:spawners/ominous/trial_chamber/key";
        assert!(ominous.eject.contains(&(3, key.to_string())));
    }
}
