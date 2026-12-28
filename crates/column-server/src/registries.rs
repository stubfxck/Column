//! Реестры и теги для стадии настройки. Содержимое записей клиент берет из своего набора
//! `minecraft:core`, серверу достаточно перечислить имена в порядке их номеров.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use column_protocol::clientbound::configuration;
use column_worldgen::data::{DataDir, full_id};
use serde_json::Value;

use crate::Result;

/// Реестры из наборов данных, которые клиент получает при настройке.
const SYNCED: &[&str] = &[
    "worldgen/biome",
    "chat_type",
    "trim_pattern",
    "trim_material",
    "wolf_variant",
    "wolf_sound_variant",
    "pig_variant",
    "pig_sound_variant",
    "frog_variant",
    "cat_variant",
    "cat_sound_variant",
    "cow_sound_variant",
    "cow_variant",
    "chicken_sound_variant",
    "chicken_variant",
    "zombie_nautilus_variant",
    "painting_variant",
    "sulfur_cube_archetype",
    "dimension_type",
    "damage_type",
    "banner_pattern",
    "enchantment",
    "jukebox_song",
    "instrument",
    "test_environment",
    "test_instance",
    "dialog",
    "world_clock",
    "timeline",
];

/// Встроенные реестры без тегов, номера из которых нужны серверу.
const BUILTIN_PLAIN: &[&str] = &[
    "block_entity_type",
    "attribute",
    "command_argument_type",
    "custom_stat",
    "data_component_type",
    "menu",
    "mob_effect",
    "particle_type",
    "recipe_book_category",
    "recipe_display",
    "slot_display",
    "sound_event",
    "stat_type",
    "villager_profession",
    "villager_type",
];

/// Встроенные реестры, для которых есть теги: номера их записей берутся из отчета.
const BUILTIN_TAGGED: &[&str] = &[
    "block",
    "entity_type",
    "fluid",
    "game_event",
    "item",
    "point_of_interest_type",
    "potion",
];

pub struct Registries {
    /// Имя реестра без пространства -> номера записей по полным именам.
    ids: BTreeMap<&'static str, HashMap<String, i32>>,
    /// Пакеты `registry_data` в порядке отправки и пакет тегов.
    pub packets: Vec<Vec<u8>>,
    /// Имя реестра -> тег -> номера записей.
    tags: BTreeMap<&'static str, HashMap<String, Vec<i32>>>,
}

impl Registries {
    pub fn load(data: &DataDir) -> Result<Self> {
        let root = data.root().join("data").join("minecraft");
        let mut ids = BTreeMap::new();
        let mut packets = Vec::new();
        for &registry in SYNCED {
            let names = entry_names(&root.join(registry))?;
            let entries: Vec<_> = names.iter().map(|n| (n.clone(), None)).collect();
            let id = full_id(registry);
            packets.push(configuration::registry_data(&id, &entries));
            let numbered = names.into_iter().zip(0..).collect();
            ids.insert(registry, numbered);
        }
        let report = data.report("registries")?;
        for &registry in BUILTIN_PLAIN.iter().chain(BUILTIN_TAGGED) {
            ids.insert(registry, report_ids(&report, registry)?);
        }

        let mut tags = Vec::new();
        let mut kept = BTreeMap::new();
        for (&registry, numbered) in &ids {
            let dir = root.join("tags").join(registry);
            if !dir.is_dir() {
                continue;
            }
            let resolved = resolve_tags(&dir, numbered)?;
            kept.insert(registry, resolved.iter().cloned().collect());
            tags.push((full_id(registry), resolved));
        }
        packets.push(configuration::update_tags(&tags));
        Ok(Self {
            ids,
            packets,
            tags: kept,
        })
    }

    /// Номер записи реестра, который клиент получает от сервера или знает сам.
    pub fn id(&self, registry: &str, name: &str) -> Result<i32> {
        self.ids
            .get(registry)
            .and_then(|r| r.get(name))
            .copied()
            .ok_or_else(|| format!("в реестре {registry} нет записи {name}"))
    }

    /// Номера записей тега.
    pub fn tag(&self, registry: &str, name: &str) -> Option<&[i32]> {
        self.tags.get(registry)?.get(name).map(Vec::as_slice)
    }

    pub fn entries(&self, registry: &str) -> impl Iterator<Item = (&str, i32)> {
        self.ids
            .get(registry)
            .into_iter()
            .flat_map(|r| r.iter().map(|(n, &i)| (n.as_str(), i)))
    }
}

/// Имена всех `.json` каталога (с подкаталогами) в порядке номеров: по пути.
pub(crate) fn entry_names(dir: &Path) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    collect(dir, "", &mut paths)?;
    paths.sort();
    Ok(paths
        .into_iter()
        .map(|p| format!("minecraft:{p}"))
        .collect())
}

fn collect(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map_err(fail)?.is_dir() {
            collect(&entry.path(), &format!("{prefix}{name}/"), out)?;
        } else if let Some(stem) = name.strip_suffix(".json") {
            out.push(format!("{prefix}{stem}"));
        }
    }
    Ok(())
}

fn report_ids(report: &Value, registry: &str) -> Result<HashMap<String, i32>> {
    let entries = report
        .get(full_id(registry))
        .and_then(|r| r.get("entries"))
        .and_then(Value::as_object)
        .ok_or_else(|| format!("registries.json: нет реестра {registry}"))?;
    entries
        .iter()
        .map(|(name, entry)| {
            let id = entry
                .get("protocol_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("registries.json: {registry}/{name} без номера"))?;
            Ok((name.clone(), id as i32))
        })
        .collect()
}

/// Все теги каталога с раскрытыми вложенными ссылками: номера записей без повторов, по порядку.
fn resolve_tags(dir: &Path, ids: &HashMap<String, i32>) -> Result<Vec<(String, Vec<i32>)>> {
    let mut raw = BTreeMap::new();
    for name in entry_names(dir)? {
        let file = dir.join(format!("{}.json", name.trim_start_matches("minecraft:")));
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let json: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let values = json
            .get("values")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{}: нет values", file.display()))?;
        let parsed: Vec<(String, bool)> = values
            .iter()
            .map(|v| match v {
                Value::String(s) => Ok((s.clone(), true)),
                other => other
                    .get("id")
                    .and_then(Value::as_str)
                    .map(|id| {
                        let required = other.get("required").and_then(Value::as_bool);
                        (id.to_string(), required.unwrap_or(true))
                    })
                    .ok_or_else(|| format!("{}: непонятное значение", file.display())),
            })
            .collect::<Result<_>>()?;
        raw.insert(name, parsed);
    }

    let mut out = Vec::with_capacity(raw.len());
    for name in raw.keys() {
        let mut list = Vec::new();
        expand(name, &raw, ids, &mut HashSet::new(), &mut list)?;
        out.push((name.clone(), list));
    }
    Ok(out)
}

fn expand(
    tag: &str,
    raw: &BTreeMap<String, Vec<(String, bool)>>,
    ids: &HashMap<String, i32>,
    seen: &mut HashSet<i32>,
    out: &mut Vec<i32>,
) -> Result<()> {
    let values = raw.get(tag).ok_or_else(|| format!("нет тега {tag}"))?;
    for (value, required) in values {
        if let Some(nested) = value.strip_prefix('#') {
            let nested = full_id(nested);
            if *required || raw.contains_key(&nested) {
                expand(&nested, raw, ids, seen, out)?;
            }
            continue;
        }
        match ids.get(&full_id(value)) {
            Some(&id) => {
                if seen.insert(id) {
                    out.push(id);
                }
            }
            None if *required => return Err(format!("тег {tag}: нет записи {value}")),
            None => {}
        }
    }
    Ok(())
}
