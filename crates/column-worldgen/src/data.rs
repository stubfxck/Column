//! Чтение данных мира (JSON датапака) с диска.
//!
//! Корень это каталог, где лежит `data/<пространство>/worldgen/...`. Для ванили это
//! вывод генератора данных (`reference/vanilla-data`).

use std::path::{Path, PathBuf};

use serde_json::Value;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone)]
pub struct DataDir {
    root: PathBuf,
}

/// Разбор идентификатора `ns:путь` (без пространства подставляется `minecraft`).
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

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Ванильные данные из `reference/vanilla-data` рядом с репозиторием, если они есть.
    pub fn vanilla() -> Option<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/vanilla-data");
        root.join("data").is_dir().then(|| Self::new(root))
    }

    /// Есть ли запись реестра worldgen.
    pub fn has_worldgen(&self, kind: &str, id: &str) -> bool {
        let (ns, path) = split_id(id);
        self.root
            .join("data")
            .join(ns)
            .join("worldgen")
            .join(kind)
            .join(format!("{path}.json"))
            .is_file()
    }

    /// Загружает запись реестра worldgen; `kind`: `density_function`, `noise`, `noise_settings`...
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

impl DataDir {
    /// Сжатый NBT шаблона постройки `data/<ns>/structure/<path>.nbt`.
    /// Есть ли шаблон постройки (`data/<ns>/structure/<путь>.nbt`).
    pub fn has_structure(&self, id: &str) -> bool {
        let (ns, path) = split_id(id);
        self.root
            .join("data")
            .join(ns)
            .join("structure")
            .join(format!("{path}.nbt"))
            .is_file()
    }

    pub fn structure(&self, id: &str) -> Result<Vec<u8>> {
        let (ns, path) = split_id(id);
        let file = self
            .root
            .join("data")
            .join(ns)
            .join("structure")
            .join(format!("{path}.nbt"));
        std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Блоки тега `tags/block/<id>.json` с раскрытием вложенных тегов (`#ns:имя`).
    pub fn block_tag(&self, id: &str) -> Result<std::collections::BTreeSet<String>> {
        Ok(self.block_tag_ordered(id)?.into_iter().collect())
    }

    /// Блоки тега в порядке загрузки ванили (вложенные теги раскрываются на месте, повторы
    /// отбрасываются): так выбирает `Registry.getRandomElementOf`.
    pub fn block_tag_ordered(&self, id: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        self.collect_tag(&["block"], id.trim_start_matches('#'), &mut out, &mut seen)?;
        Ok(out)
    }

    /// Записи тега `tags/<каталог>/<id>.json` в порядке загрузки ванили.
    pub fn tag_ordered(&self, dir: &str, id: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let dir: Vec<&str> = dir.split('/').collect();
        self.collect_tag(&dir, id.trim_start_matches('#'), &mut out, &mut seen)?;
        Ok(out)
    }

    /// Биомы тега `tags/worldgen/biome/<id>.json` (вложенные теги раскрываются).
    pub fn biome_tag(&self, id: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        self.collect_tag(
            &["worldgen", "biome"],
            id.trim_start_matches('#'),
            &mut out,
            &mut seen,
        )?;
        Ok(out)
    }

    fn collect_tag(
        &self,
        dir: &[&str],
        id: &str,
        out: &mut Vec<String>,
        seen: &mut std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let id = full_id(id);
        if !seen.insert(id.clone()) {
            return Ok(());
        }
        let (ns, path) = split_id(&id);
        let mut file = self.root.join("data").join(ns).join("tags");
        for part in dir {
            file = file.join(part);
        }
        let file = file.join(format!("{path}.json"));
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let json: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let values = json
            .get("values")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{}: нет values", file.display()))?;
        for v in values {
            let entry = match v {
                Value::String(s) => s.as_str(),
                Value::Object(o) => o
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or("запись тега без id")?,
                _ => return Err("неизвестная запись тега".into()),
            };
            if let Some(nested) = entry.strip_prefix('#') {
                self.collect_tag(dir, nested, out, seen)?;
            } else {
                let entry = full_id(entry);
                if !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
        Ok(())
    }
}

impl DataDir {
    /// Отчет генератора данных `reports/<имя>.json`.
    pub fn report(&self, name: &str) -> Result<Value> {
        let file = self.root.join("reports").join(format!("{name}.json"));
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
    }
}

impl DataDir {
    /// Таблица, выписанная инструментами из кода ванили: `derived/<имя>.txt`.
    pub fn derived(&self, name: &str) -> Result<String> {
        let file = self.root.join("derived").join(format!("{name}.txt"));
        std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))
    }
}
