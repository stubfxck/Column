//! Набор ресурсов сервера из `server.properties` (`resource-pack` и соседние ключи).

use column_protocol::clientbound::configuration;
use column_worldgen::nbt::Tag;
use serde_json::Value;

use crate::connection::name_uuid;

#[derive(Clone, Debug, Default)]
pub struct ResourcePack {
    pub url: String,
    /// SHA-1 набора, чтобы клиент не качал его заново.
    pub hash: String,
    /// Отказавшийся от обязательного набора не входит.
    pub required: bool,
    /// Номер набора; без него берется из адреса.
    pub id: Option<u128>,
    /// Пояснение к запросу: компонент текста в JSON или просто строка.
    pub prompt: String,
}

impl ResourcePack {
    pub(crate) fn packet(&self) -> Vec<u8> {
        let prompt = (!self.prompt.is_empty()).then(|| component(&self.prompt));
        configuration::resource_pack(
            self.id.unwrap_or_else(|| name_uuid(self.url.as_bytes())),
            &self.url,
            &self.hash,
            self.required,
            prompt.as_ref(),
        )
    }
}

fn component(text: &str) -> Tag {
    match serde_json::from_str::<Value>(text) {
        Ok(value @ (Value::Object(_) | Value::String(_) | Value::Array(_))) => tag(&value),
        _ => Tag::String(text.to_string()),
    }
}

fn tag(value: &Value) -> Tag {
    match value {
        Value::Null => Tag::String(String::new()),
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => match n.as_i64().and_then(|n| i32::try_from(n).ok()) {
            Some(n) => Tag::Int(n),
            None => Tag::Double(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => Tag::String(s.clone()),
        Value::Array(list) => Tag::List(list.iter().map(tag).collect()),
        Value::Object(map) => Tag::Compound(map.iter().map(|(k, v)| (k.clone(), tag(v))).collect()),
    }
}
