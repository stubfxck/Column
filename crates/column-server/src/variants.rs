//! Окрас животных при появлении: `spawn_conditions` из файлов вариантов, выбор как у
//! `VariantUtils.selectVariantToSpawn` (из подошедших берут высший приоритет).

use std::path::Path;

use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use serde_json::Value;

/// Виды, у которых окрас задан файлами вариантов.
const PAINTED: [&str; 6] = ["cat", "chicken", "cow", "frog", "pig", "wolf"];

pub(crate) struct Variant {
    pub name: String,
    rules: Vec<(i32, When)>,
}

enum When {
    Always,
    /// Имя биома или тег с решеткой.
    Biomes(Vec<String>),
    /// Яркость луны не меньше.
    Moon(f64),
    /// Условие по постройке: сервер его пока не проверяет.
    Never,
}

#[derive(Default)]
pub(crate) struct Variants {
    by_kind: FxHashMap<String, Vec<Variant>>,
}

impl Variants {
    pub fn load(data: &DataDir) -> Self {
        let mut by_kind = FxHashMap::default();
        for kind in PAINTED {
            let dir = data.root().join(format!("data/minecraft/{kind}_variant"));
            by_kind.insert(format!("minecraft:{kind}"), read(&dir));
        }
        Self { by_kind }
    }

    /// Подходящие здесь окрасы вида. `biome` назван так же, как в чанках, без пространства имен,
    /// а `tagged` отвечает, входит ли он в тег.
    pub fn matching(
        &self,
        kind: &str,
        biome: &str,
        tagged: impl Fn(&str) -> bool,
        moon: f64,
    ) -> Vec<&str> {
        let here = |spec: &str| match spec.strip_prefix('#') {
            Some(tag) => tagged(tag),
            None => spec.strip_prefix("minecraft:").unwrap_or(spec) == biome,
        };
        let mut best = i32::MIN;
        let mut found = Vec::new();
        for variant in self.by_kind.get(kind).into_iter().flatten() {
            let priority = variant
                .rules
                .iter()
                .filter(|(_, when)| match when {
                    When::Always => true,
                    When::Biomes(list) => list.iter().any(|spec| here(spec)),
                    When::Moon(least) => moon >= *least,
                    When::Never => false,
                })
                .map(|&(priority, _)| priority)
                .max();
            let Some(priority) = priority else {
                continue;
            };
            if priority > best {
                best = priority;
                found.clear();
            }
            if priority == best {
                found.push(variant.name.as_str());
            }
        }
        found
    }
}

/// Файлы каталога по именам, чтобы выбор не зависел от порядка обхода.
fn read(dir: &Path) -> Vec<Variant> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    paths
        .iter()
        .filter_map(|path| {
            let name = format!("minecraft:{}", path.file_stem()?.to_str()?);
            let json: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
            let rules = json["spawn_conditions"].as_array()?.iter().map(rule);
            Some(Variant {
                name,
                rules: rules.collect(),
            })
        })
        .collect()
}

fn rule(json: &Value) -> (i32, When) {
    let priority = json["priority"].as_i64().unwrap_or(0) as i32;
    let condition = &json["condition"];
    let when = match condition["type"].as_str() {
        None => When::Always,
        Some("minecraft:biome") => {
            let biomes = &condition["biomes"];
            let one = biomes.as_str().map(str::to_string);
            let many = biomes.as_array().into_iter().flatten();
            let many = many.filter_map(|v| v.as_str().map(str::to_string));
            When::Biomes(one.into_iter().chain(many).collect())
        }
        Some("minecraft:moon_brightness") => {
            When::Moon(condition["range"]["min"].as_f64().unwrap_or(0.0))
        }
        _ => When::Never,
    };
    (priority, when)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highest_priority_wins() {
        let Some(data) = DataDir::vanilla() else {
            return;
        };
        let variants = Variants::load(&data);
        let none = |_: &str| false;
        let taiga = variants.matching("minecraft:wolf", "snowy_taiga", none, 0.0);
        assert_eq!(taiga, ["minecraft:ashen"]);
        let plains = variants.matching("minecraft:wolf", "plains", none, 0.0);
        assert_eq!(plains, ["minecraft:pale"]);
        let cats = variants.matching("minecraft:cat", "plains", none, 0.0);
        assert!(!cats.contains(&"minecraft:all_black"));
        let night = variants.matching("minecraft:cat", "plains", none, 1.0);
        assert!(night.contains(&"minecraft:all_black"));
    }
}
