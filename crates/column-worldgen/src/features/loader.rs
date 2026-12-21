//! Загрузка размещённых и настроенных фич из данных (с кэшем по идентификатору).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::feature::ConfiguredFeature;
use super::level::BlockData;
use super::placement::{Modifier, PlacedFeature};
use super::providers::Vertical;
use crate::data::{DataDir, Result, full_id};

pub struct Loader<'a> {
    pub data: &'a DataDir,
    pub blocks: &'a BlockData,
    pub vert: Vertical,
    cache: RefCell<HashMap<String, Result<Arc<PlacedFeature>>>>,
    stack: RefCell<Vec<String>>,
}

impl<'a> Loader<'a> {
    pub fn new(data: &'a DataDir, blocks: &'a BlockData, vert: Vertical) -> Self {
        Self {
            data,
            blocks,
            vert,
            cache: RefCell::new(HashMap::new()),
            stack: RefCell::new(Vec::new()),
        }
    }

    /// Размещённая фича по идентификатору.
    pub fn placed_by_id(&self, id: &str) -> Result<Arc<PlacedFeature>> {
        let id = full_id(id);
        if let Some(r) = self.cache.borrow().get(&id) {
            return r.clone();
        }
        if self.stack.borrow().contains(&id) {
            return Err(format!("{id}: циклическая ссылка"));
        }
        self.stack.borrow_mut().push(id.clone());
        let result = self
            .data
            .worldgen("placed_feature", &id)
            .and_then(|json| self.placed_from_json(&id, &json).map(Arc::new))
            .map_err(|e| format!("{id}: {e}"));
        self.stack.borrow_mut().pop();
        self.cache.borrow_mut().insert(id, result.clone());
        result
    }

    /// Идентификатор или вложенный объект размещённой фичи.
    pub fn placed(&self, v: &Value) -> Result<Arc<PlacedFeature>> {
        match v {
            Value::String(id) => self.placed_by_id(id),
            Value::Object(_) => self.placed_from_json("<inline>", v).map(Arc::new),
            _ => Err("размещённая фича: ожидалась строка или объект".into()),
        }
    }

    fn placed_from_json(&self, id: &str, json: &Value) -> Result<PlacedFeature> {
        let feature = self.configured(json.get("feature").ok_or("нет feature")?)?;
        let modifiers = json
            .get("placement")
            .and_then(Value::as_array)
            .ok_or("нет placement")?
            .iter()
            .map(|m| Modifier::parse(self, m))
            .collect::<Result<Vec<_>>>()?;
        Ok(PlacedFeature {
            id: id.to_string(),
            feature: Arc::new(feature),
            modifiers,
        })
    }

    /// Идентификатор настроенной фичи или вложенный объект `{type, config}`.
    pub fn configured(&self, v: &Value) -> Result<ConfiguredFeature> {
        let owned;
        let json = match v {
            Value::String(id) => {
                owned = self.data.worldgen("configured_feature", id)?;
                &owned
            }
            other => other,
        };
        let kind = full_id(
            json.get("type")
                .and_then(Value::as_str)
                .ok_or("configured_feature без type")?,
        );
        let config = json.get("config").ok_or("нет config")?;
        ConfiguredFeature::parse(self, &kind, config).map_err(|e| format!("{kind}: {e}"))
    }
}
