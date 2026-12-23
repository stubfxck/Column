//! Реестр блоков и их состояний по отчету `reports/blocks.json`.
//!
//! Идентификатор состояния это глобальный номер из ваниля (воздух = 0), он же
//! используется в сетевых палитрах. Состояния одного блока идут подряд, а номер
//! внутри блока это число в смешанной системе счисления по свойствам (свойства по
//! алфавиту, последнее меняется быстрее всего).

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::data::{DataDir, Result, full_id};

pub type StateId = u16;

#[derive(Debug, Clone)]
pub struct PropertyDef {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BlockInfo {
    pub name: String,
    /// `definition.type` отчета: класс поведения блока (`minecraft:button`, ...).
    pub kind: String,
    /// `definition.support_blocks`: тег блоков, на которых держится растение Нижнего мира.
    pub support_blocks: Option<String>,
    pub first_state: StateId,
    pub state_count: u32,
    pub default_state: StateId,
    pub properties: Vec<PropertyDef>,
}

#[derive(Debug)]
pub struct BlockRegistry {
    blocks: Vec<BlockInfo>,
    by_name: HashMap<String, u32>,
    /// Блок каждого состояния.
    state_block: Vec<u32>,
}

impl BlockRegistry {
    /// Общий реестр ванильных данных (читается один раз на процесс).
    pub fn vanilla(data: &DataDir) -> Result<Arc<Self>> {
        static CELL: OnceLock<std::result::Result<Arc<BlockRegistry>, String>> = OnceLock::new();
        CELL.get_or_init(|| Self::load(data).map(Arc::new)).clone()
    }

    pub fn load(data: &DataDir) -> Result<Self> {
        let json = data.report("blocks")?;
        let obj = json.as_object().ok_or("blocks.json: ожидался объект")?;
        let mut blocks = Vec::with_capacity(obj.len());
        for (name, def) in obj {
            let kind = def
                .pointer("/definition/type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let support_blocks = def
                .pointer("/definition/support_blocks")
                .and_then(Value::as_str)
                .map(str::to_string);
            let properties: Vec<PropertyDef> =
                match def.get("properties").and_then(Value::as_object) {
                    Some(props) => props
                        .iter()
                        .map(|(n, vals)| PropertyDef {
                            name: n.clone(),
                            values: vals
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|v| v.as_str().map(str::to_string))
                                        .collect()
                                })
                                .unwrap_or_default(),
                        })
                        .collect(),
                    None => Vec::new(),
                };
            let states = def
                .get("states")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("{name}: нет states"))?;
            let ids: Vec<u32> = states
                .iter()
                .filter_map(|s| s.get("id").and_then(Value::as_u64).map(|i| i as u32))
                .collect();
            let first = *ids
                .iter()
                .min()
                .ok_or_else(|| format!("{name}: пустые states"))?;
            let default = states
                .iter()
                .find(|s| s.get("default").and_then(Value::as_bool) == Some(true))
                .and_then(|s| s.get("id").and_then(Value::as_u64))
                .unwrap_or(first as u64);
            let expected: u32 = properties.iter().map(|p| p.values.len() as u32).product();
            if expected != ids.len() as u32
                || ids.iter().any(|&i| i < first || i >= first + expected)
            {
                return Err(format!("{name}: состояния идут не подряд"));
            }
            blocks.push(BlockInfo {
                name: name.clone(),
                kind,
                support_blocks,
                first_state: first as StateId,
                state_count: expected,
                default_state: default as StateId,
                properties,
            });
        }
        blocks.sort_by_key(|b| b.first_state);
        let total: usize = blocks.iter().map(|b| b.state_count as usize).sum();
        if total > StateId::MAX as usize + 1 {
            return Err("слишком много состояний для u16".into());
        }
        let mut state_block = vec![0u32; total];
        let mut by_name = HashMap::with_capacity(blocks.len());
        let mut next = 0u32;
        for (i, b) in blocks.iter().enumerate() {
            if b.first_state as u32 != next {
                return Err(format!("{}: дыра в нумерации состояний", b.name));
            }
            next += b.state_count;
            for s in 0..b.state_count {
                state_block[(b.first_state as u32 + s) as usize] = i as u32;
            }
            by_name.insert(b.name.clone(), i as u32);
        }
        Ok(Self {
            blocks,
            by_name,
            state_block,
        })
    }

    pub fn state_count(&self) -> usize {
        self.state_block.len()
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn block_index(&self, name: &str) -> Option<u32> {
        // имя чаще всего уже полное, тогда строку собирать незачем
        if let Some(&index) = self.by_name.get(name) {
            return Some(index);
        }
        self.by_name.get(&full_id(name)).copied()
    }

    pub fn block(&self, index: u32) -> &BlockInfo {
        &self.blocks[index as usize]
    }

    /// Блок состояния.
    pub fn block_of(&self, state: StateId) -> &BlockInfo {
        &self.blocks[self.state_block[state as usize] as usize]
    }

    pub fn block_index_of(&self, state: StateId) -> u32 {
        self.state_block[state as usize]
    }

    pub fn name(&self, state: StateId) -> &str {
        &self.block_of(state).name
    }

    pub fn default_state(&self, name: &str) -> Option<StateId> {
        self.block_index(name)
            .map(|b| self.blocks[b as usize].default_state)
    }

    /// Значение свойства состояния.
    pub fn property(&self, state: StateId, prop: &str) -> Option<&str> {
        let b = self.block_of(state);
        let mut idx = (state - b.first_state) as u32;
        let mut found = None;
        for p in b.properties.iter().rev() {
            let n = p.values.len() as u32;
            if p.name == prop {
                found = Some(p.values[(idx % n) as usize].as_str());
                break;
            }
            idx /= n;
        }
        found
    }

    /// Состояние с измененным свойством; `None`, если свойства или значения нет.
    pub fn with_property(&self, state: StateId, prop: &str, value: &str) -> Option<StateId> {
        let b = self.block_of(state);
        let idx = (state - b.first_state) as u32;
        let mut stride = 1u32;
        for p in b.properties.iter().rev() {
            let n = p.values.len() as u32;
            if p.name == prop {
                let new = p.values.iter().position(|v| v == value)? as u32;
                let old = (idx / stride) % n;
                let id = (state as i64 + (new as i64 - old as i64) * stride as i64) as StateId;
                return Some(id);
            }
            stride *= n;
        }
        None
    }

    /// `Block.withPropertiesOf`: состояние блока `block` с теми же свойствами, что у `state`.
    pub fn with_properties_of(&self, block: u32, state: StateId) -> StateId {
        let mut out = self.block(block).default_state;
        for p in &self.block_of(state).properties {
            if let Some(value) = self.property(state, &p.name)
                && let Some(next) = self.with_property(out, &p.name, value)
            {
                out = next;
            }
        }
        out
    }

    pub fn has_property(&self, state: StateId, prop: &str) -> bool {
        self.block_of(state)
            .properties
            .iter()
            .any(|p| p.name == prop)
    }

    /// Разбор `ns:имя` или `ns:имя[a=b,c=d]`; пропущенные свойства берутся по умолчанию.
    pub fn parse_state(&self, text: &str) -> Result<StateId> {
        let (name, props) = match text.split_once('[') {
            // Как `BlockStateParser`: все после первой `]` игнорируется (в данных ванили
            // есть `final_state` с лишней скобкой).
            Some((n, rest)) => (n, Some(rest.split_once(']').ok_or("нет закрывающей ]")?.0)),
            None => (text, None),
        };
        let mut state = self
            .default_state(name)
            .ok_or_else(|| format!("неизвестный блок {name}"))?;
        if let Some(props) = props.filter(|p| !p.is_empty()) {
            for kv in props.split(',') {
                let (k, v) = kv.split_once('=').ok_or("ожидалось имя=значение")?;
                state = self
                    .with_property(state, k.trim(), v.trim())
                    .ok_or_else(|| format!("{name}: нет свойства {k}={v}"))?;
            }
        }
        Ok(state)
    }

    /// Состояние из JSON `{"Name": "...", "Properties": {...}}`.
    pub fn state_from_json(&self, v: &Value) -> Result<StateId> {
        let name = v.get("Name").and_then(Value::as_str).ok_or("нет Name")?;
        let mut state = self
            .default_state(name)
            .ok_or_else(|| format!("неизвестный блок {name}"))?;
        if let Some(props) = v.get("Properties").and_then(Value::as_object) {
            for (k, val) in props {
                let val = val.as_str().ok_or("значение свойства не строка")?;
                state = self
                    .with_property(state, k, val)
                    .ok_or_else(|| format!("{name}: нет свойства {k}={val}"))?;
            }
        }
        Ok(state)
    }

    /// Каноническая запись состояния: `имя[свойство=значение,...]` (по алфавиту).
    pub fn format_state(&self, state: StateId) -> String {
        let b = self.block_of(state);
        if b.properties.is_empty() {
            return b.name.clone();
        }
        let mut parts = Vec::with_capacity(b.properties.len());
        let mut idx = (state - b.first_state) as u32;
        for p in b.properties.iter().rev() {
            let n = p.values.len() as u32;
            parts.push(format!("{}={}", p.name, p.values[(idx % n) as usize]));
            idx /= n;
        }
        parts.reverse();
        format!("{}[{}]", b.name, parts.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Option<Arc<BlockRegistry>> {
        DataDir::vanilla().map(|d| BlockRegistry::vanilla(&d).unwrap())
    }

    #[test]
    fn state_ids_match_vanilla() {
        let Some(r) = registry() else { return };
        let path = format!("{}/tests/golden/states.txt", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).unwrap();
        let mut it = text.split_whitespace().skip(1);
        let count: usize = it.next().unwrap().parse().unwrap();
        let want: i64 = it.next().unwrap().parse().unwrap();
        assert_eq!(r.state_count(), count);
        let mut h = 0i64;
        for s in 0..count {
            let id = crate::random::java_string_hash(&r.format_state(s as StateId)) as i64;
            h = h.wrapping_add(id.wrapping_mul(s as i64 * 2 + 1));
        }
        assert_eq!(h, want);
    }

    #[test]
    fn states_roundtrip() {
        let Some(r) = registry() else { return };
        assert_eq!(r.default_state("minecraft:air"), Some(0));
        for s in 0..r.state_count() as u32 {
            let text = r.format_state(s as StateId);
            assert_eq!(r.parse_state(&text).unwrap(), s as StateId, "{text}");
        }
        let log = r.parse_state("minecraft:oak_log[axis=x]").unwrap();
        assert_eq!(r.property(log, "axis"), Some("x"));
        let up = r.with_property(log, "axis", "y").unwrap();
        assert_eq!(r.parse_state("minecraft:oak_log").unwrap(), up);
        assert!(r.with_property(log, "facing", "north").is_none());
    }
}
