//! Список операторов в формате ванильного `ops.json`.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::Result;

/// Уровень прав, который дает команда `op` (`op-permission-level` у ванили).
pub const OP_LEVEL: u8 = 4;

#[derive(Debug, Clone)]
struct Op {
    uuid: u128,
    name: String,
    level: u8,
    bypasses_player_limit: bool,
}

#[derive(Debug, Default)]
pub struct Ops {
    /// `None`: список живет только в памяти.
    file: Option<PathBuf>,
    ops: Vec<Op>,
}

pub fn parse_uuid(text: &str) -> Option<u128> {
    u128::from_str_radix(&text.replace('-', ""), 16).ok()
}

pub fn format_uuid(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

impl Ops {
    /// Читает файл; если его нет, список пуст.
    pub fn load(file: Option<PathBuf>) -> Result<Self> {
        let Some(path) = &file else {
            return Ok(Self::default());
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    file,
                    ops: Vec::new(),
                });
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let json: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let ops = json
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                Some(Op {
                    uuid: parse_uuid(entry["uuid"].as_str()?)?,
                    name: entry["name"].as_str()?.to_string(),
                    level: entry["level"].as_u64()?.min(4) as u8,
                    bypasses_player_limit: entry["bypassesPlayerLimit"] == true,
                })
            })
            .collect();
        Ok(Self { file, ops })
    }

    pub fn level(&self, uuid: u128) -> u8 {
        self.ops
            .iter()
            .find(|o| o.uuid == uuid)
            .map_or(0, |o| o.level)
    }

    /// Пускать ли на заполненный сервер.
    pub fn bypasses_limit(&self, uuid: u128) -> bool {
        self.ops
            .iter()
            .any(|o| o.uuid == uuid && o.bypasses_player_limit)
    }

    pub fn is_empty(&self) -> bool {
        self.names().next().is_none()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.ops.iter().map(|op| op.name.as_str())
    }

    pub fn contains(&self, uuid: u128) -> bool {
        self.ops.iter().any(|o| o.uuid == uuid)
    }

    pub fn add(&mut self, uuid: u128, name: &str) {
        self.ops.push(Op {
            uuid,
            name: name.to_string(),
            level: OP_LEVEL,
            bypasses_player_limit: false,
        });
        self.save();
    }

    pub fn remove(&mut self, uuid: u128) {
        self.ops.retain(|o| o.uuid != uuid);
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.file else {
            return;
        };
        let entries: Vec<Value> = self
            .ops
            .iter()
            .map(|o| {
                json!({
                    "uuid": format_uuid(o.uuid),
                    "name": o.name,
                    "level": o.level,
                    "bypassesPlayerLimit": o.bypasses_player_limit,
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&entries).expect("список сериализуется");
        if let Err(e) = std::fs::write(path, text) {
            eprintln!("{}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_list_between_runs() {
        let path = std::env::temp_dir().join(format!("column-ops-{}.json", std::process::id()));
        let mut ops = Ops::load(Some(path.clone())).unwrap();
        ops.add(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef, "Steve");
        let again = Ops::load(Some(path.clone())).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            again.level(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef),
            OP_LEVEL
        );
        assert_eq!(again.level(1), 0);
        assert!(format_uuid(1).ends_with("-000000000001"));
    }
}
