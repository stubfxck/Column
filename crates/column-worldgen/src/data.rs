//! Чтение данных мира (JSON датапака) с диска.
//!
//! Корень — каталог, где лежит `data/<пространство>/worldgen/...`. Для ванили это
//! вывод генератора данных (`reference/vanilla-data`).

use std::path::{Path, PathBuf};

use serde_json::Value;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone)]
pub struct DataDir {
    root: PathBuf,
}

/// Разбор идентификатора `ns:путь` (без пространства — `minecraft`).
pub fn split_id(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("minecraft", id))
}

/// Полный вид идентификатора: `minecraft:путь`.
pub fn full_id(id: &str) -> String {
    let (ns, path) = split_id(id);
    format!("{ns}:{path}")
}

impl DataDir {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    /// Ванильные данные из `reference/vanilla-data` рядом с репозиторием, если они есть.
    pub fn vanilla() -> Option<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/vanilla-data");
        root.join("data").is_dir().then(|| Self::new(root))
    }

    /// Загружает запись реестра worldgen: `kind` — `density_function`, `noise`, `noise_settings`…
    pub fn worldgen(&self, kind: &str, id: &str) -> Result<Value> {
        let (ns, path) = split_id(id);
        let file = self
            .root
            .join("data")
            .join(ns)
            .join("worldgen")
            .join(kind)
            .join(format!("{path}.json"));
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
    }
}
