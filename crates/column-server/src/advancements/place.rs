//! Условия на место, где что-то сделали: сам блок и соседние, биом, дым костра и предмет в руке
//! (`location_check`, `block_state_property`, `match_tool` и их объединения).

use std::fmt;

use column_worldgen::blocks::StateId;
use column_worldgen::data::full_id;
use column_worldgen::features::level::BlockData;
use serde_json::Value;

use super::{ItemMatch, Loader, only_key};

/// Что видно вокруг клетки.
pub struct Scene<'a> {
    pub data: &'a BlockData,
    /// Состояние клетки со смещением от той, где это произошло.
    pub at: &'a dyn Fn([i32; 3]) -> StateId,
    pub tool: Option<i32>,
    pub biome: &'a str,
}

impl fmt::Debug for Scene<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let here = self.data.reg.name((self.at)([0; 3]));
        write!(f, "Scene({here}, {:?})", self.tool)
    }
}

impl Scene<'_> {
    /// `CampfireBlock.isSmokeyPos`: горящий костер не ниже пяти блоков, дым ничем не закрыт.
    fn smokey(&self) -> bool {
        let lit = |depth: i32| {
            let state = (self.at)([0, -depth, 0]);
            self.data.reg.name(state).ends_with("campfire")
                && self.data.reg.property(state, "lit") == Some("true")
        };
        for depth in 1..=5 {
            if lit(depth) {
                return true;
            }
            // сквозь все, что задевает середину клетки, дым проходит только на один блок
            let state = (self.at)([0, -depth, 0]);
            let blocked = self
                .data
                .collision
                .boxes(state, (0, 0, 0))
                .iter()
                .any(|b| b[0] < 0.625 && b[3] > 0.375 && b[2] < 0.625 && b[5] > 0.375);
            if blocked {
                return lit(depth + 1);
            }
        }
        false
    }
}

#[derive(Debug)]
pub enum PlaceMatch {
    Block {
        offset: [i32; 3],
        blocks: Vec<String>,
        state: Vec<(String, String)>,
    },
    Biome(String),
    Smokey,
    Tool(ItemMatch),
    All(Vec<PlaceMatch>),
    Any(Vec<PlaceMatch>),
}

impl PlaceMatch {
    pub fn test(&self, scene: &Scene) -> bool {
        match self {
            Self::Block {
                offset,
                blocks,
                state,
            } => {
                let found = (scene.at)(*offset);
                let name = scene.data.reg.name(found);
                (blocks.is_empty() || blocks.iter().any(|b| b == name))
                    && state
                        .iter()
                        .all(|(key, value)| scene.data.reg.property(found, key) == Some(value))
            }
            Self::Biome(wanted) => {
                wanted.trim_start_matches("minecraft:")
                    == scene.biome.trim_start_matches("minecraft:")
            }
            Self::Smokey => scene.smokey(),
            Self::Tool(items) => scene.tool.is_some_and(|t| items.test(t)),
            Self::All(all) => all.iter().all(|m| m.test(scene)),
            Self::Any(any) => any.iter().any(|m| m.test(scene)),
        }
    }
}

/// Свойства блока, заданные точными значениями.
fn states(value: &Value) -> Option<Vec<(String, String)>> {
    let Some(fields) = value.as_object() else {
        return value.is_null().then(Vec::new);
    };
    fields
        .iter()
        .map(|(key, v)| Some((key.clone(), v.as_str()?.to_string())))
        .collect()
}

impl Loader<'_> {
    /// Список условий, которые должны выполняться все; `None`, когда есть незнакомое.
    pub(super) fn places(&self, list: &Value) -> Result<Option<PlaceMatch>, String> {
        let mut all = Vec::new();
        for entry in list.as_array().into_iter().flatten() {
            let Some(found) = self.place(entry)? else {
                return Ok(None);
            };
            all.push(found);
        }
        Ok((!all.is_empty()).then_some(PlaceMatch::All(all)))
    }

    fn place(&self, entry: &Value) -> Result<Option<PlaceMatch>, String> {
        let kind = entry["condition"].as_str().unwrap_or("");
        Ok(match kind.trim_start_matches("minecraft:") {
            "block_state_property" => {
                let block = entry["block"].as_str().map(full_id);
                block
                    .zip(states(&entry["properties"]))
                    .map(|(block, state)| PlaceMatch::Block {
                        offset: [0; 3],
                        blocks: vec![block],
                        state,
                    })
            }
            "location_check" => self.checked(entry)?,
            "match_tool" => self.tool(&entry["predicate"])?,
            "all_of" => self.places(&entry["terms"])?,
            "any_of" => {
                let mut any = Vec::new();
                for term in entry["terms"].as_array().into_iter().flatten() {
                    let Some(found) = self.place(term)? else {
                        return Ok(None);
                    };
                    any.push(found);
                }
                Some(PlaceMatch::Any(any))
            }
            _ => None,
        })
    }

    fn checked(&self, entry: &Value) -> Result<Option<PlaceMatch>, String> {
        let offset =
            ["offsetX", "offsetY", "offsetZ"].map(|k| entry[k].as_i64().unwrap_or(0) as i32);
        let mut parts = Vec::new();
        for (key, value) in entry["predicate"].as_object().into_iter().flatten() {
            match key.as_str() {
                "block" => {
                    let Some(state) = states(&value["state"]) else {
                        return Ok(None);
                    };
                    let blocks = match value.get("blocks") {
                        Some(blocks) => self.blocks(blocks)?,
                        None => Vec::new(),
                    };
                    parts.push(PlaceMatch::Block {
                        offset,
                        blocks,
                        state,
                    });
                }
                "biomes" => match value.as_str().filter(|b| !b.starts_with('#')) {
                    Some(biome) if offset == [0; 3] => {
                        parts.push(PlaceMatch::Biome(full_id(biome)));
                    }
                    _ => return Ok(None),
                },
                "smokey" if value.as_bool() == Some(true) && offset == [0; 3] => {
                    parts.push(PlaceMatch::Smokey);
                }
                _ => return Ok(None),
            }
        }
        Ok((!parts.is_empty()).then_some(PlaceMatch::All(parts)))
    }

    fn tool(&self, predicate: &Value) -> Result<Option<PlaceMatch>, String> {
        if predicate.get("items").is_some() && only_key(predicate) {
            return Ok(Some(PlaceMatch::Tool(self.matched(predicate)?)));
        }
        let disc = predicate["predicates"].get("minecraft:jukebox_playable");
        if disc.is_some() && only_key(predicate) {
            let all = self.registries.entries("item");
            let mut ids: Vec<i32> = all
                .filter(|e| e.0.starts_with("minecraft:music_disc_"))
                .map(|e| e.1)
                .collect();
            ids.sort_unstable();
            return Ok(Some(PlaceMatch::Tool(ItemMatch { ids })));
        }
        Ok(None)
    }
}
