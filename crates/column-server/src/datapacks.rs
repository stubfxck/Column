//! Наборы данных мира: папки и zip-архивы из `datapacks/`, их файлы и теги.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;

/// Имя встроенного набора ванили в списках.
pub const VANILLA: &str = "vanilla";

/// Набор на диске.
pub struct Pack {
    /// Как его зовут в `/datapack` и `level.dat`: `file/<имя>`.
    pub id: String,
    pub description: serde_json::Value,
    files: Files,
}

enum Files {
    Folder(PathBuf),
    Zip(Zip),
}

impl Pack {
    /// Пути всех файлов набора, начинающиеся с `prefix`, через прямую черту.
    pub fn list(&self, prefix: &str) -> Vec<String> {
        match &self.files {
            Files::Folder(root) => {
                let mut found = Vec::new();
                walk(root, &root.join(prefix), &mut found);
                found
            }
            Files::Zip(zip) => zip
                .entries
                .range(prefix.to_string()..)
                .take_while(|(name, _)| name.starts_with(prefix))
                .filter(|(name, _)| !name.ends_with('/'))
                .map(|(name, _)| name.clone())
                .collect(),
        }
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        match &self.files {
            Files::Folder(root) => std::fs::read(root.join(path)).ok(),
            Files::Zip(zip) => zip.read(path),
        }
    }

    pub fn namespaces(&self) -> BTreeSet<String> {
        match &self.files {
            Files::Folder(root) => {
                let inside = std::fs::read_dir(root.join("data")).into_iter().flatten();
                inside
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            }
            Files::Zip(zip) => zip
                .entries
                .keys()
                .filter_map(|name| name.strip_prefix("data/")?.split_once('/'))
                .map(|(space, _)| space.to_string())
                .collect(),
        }
    }
}

fn walk(root: &Path, at: &Path, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(at) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, found);
        } else if let Ok(inside) = path.strip_prefix(root) {
            let parts: Vec<_> = inside.iter().map(|p| p.to_string_lossy()).collect();
            found.push(parts.join("/"));
        }
    }
    found.sort_unstable();
}

/// Все наборы из папки мира, по имени. Без читаемого `pack.mcmeta` это не набор.
pub fn discover(world: &Path) -> Vec<Pack> {
    let entries = std::fs::read_dir(world.join("datapacks")).into_iter().flatten();
    let mut packs: Vec<Pack> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name().into_string().ok()?;
            let files = if path.is_dir() {
                Files::Folder(path)
            } else if name.ends_with(".zip") {
                Files::Zip(Zip::open(std::fs::read(path).ok()?)?)
            } else {
                return None;
            };
            let mut pack = Pack {
                id: format!("file/{name}"),
                description: serde_json::Value::Null,
                files,
            };
            let meta: serde_json::Value = serde_json::from_slice(&pack.read("pack.mcmeta")?).ok()?;
            pack.description = meta.get("pack")?.get("description")?.clone();
            Some(pack)
        })
        .collect();
    packs.sort_by(|a, b| a.id.cmp(&b.id));
    packs
}

/// Наборы мира и порядок включенных. Встроенный набор ванили всегда известен.
#[derive(Default)]
pub struct Repository {
    world: Option<PathBuf>,
    pub packs: Vec<Pack>,
    /// Включенные по порядку: поздний заменяет ранний.
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
}

impl Repository {
    pub fn open(world: Option<PathBuf>, enabled: Vec<String>, disabled: Vec<String>) -> Self {
        let enabled = if enabled.is_empty() && disabled.is_empty() {
            vec![VANILLA.to_string()]
        } else {
            enabled
        };
        let mut repository = Self {
            world,
            packs: Vec::new(),
            enabled,
            disabled,
        };
        repository.scan();
        repository
    }

    /// Перечитывает папку: пропавшие выпадают, новые и не выключенные включаются.
    pub fn scan(&mut self) {
        let Some(world) = &self.world else {
            return;
        };
        self.packs = discover(world);
        let packs = &self.packs;
        self.enabled
            .retain(|id| id == VANILLA || packs.iter().any(|p| p.id == *id));
        for pack in packs {
            if !self.enabled.contains(&pack.id) && !self.disabled.contains(&pack.id) {
                self.enabled.push(pack.id.clone());
            }
        }
    }

    pub fn known(&self, id: &str) -> bool {
        id == VANILLA || self.packs.iter().any(|p| p.id == id)
    }

    /// Все имена, ваниль первой.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(VANILLA).chain(self.packs.iter().map(|p| p.id.as_str()))
    }

    /// Включенные наборы с диска по порядку.
    pub fn active(&self) -> Vec<&Pack> {
        let found = |id: &String| self.packs.iter().find(|p| p.id == *id);
        self.enabled.iter().filter_map(found).collect()
    }

    /// Папка, где заводят новые наборы.
    pub fn folder(&self) -> Option<PathBuf> {
        self.world.as_ref().map(|w| w.join("datapacks"))
    }
}

/// Архив целиком в памяти и где в нем лежит каждый файл.
struct Zip {
    bytes: Vec<u8>,
    entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Copy)]
struct Entry {
    method: u16,
    size: usize,
    header: usize,
}

/// Больше одного файла набора мы не распаковываем.
const LARGEST: u64 = 64 << 20;

fn short(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(at..at + 2)?.try_into().ok()?,
    ))
}

fn word(bytes: &[u8], at: usize) -> Option<usize> {
    let four = bytes.get(at..at + 4)?.try_into().ok()?;
    usize::try_from(u32::from_le_bytes(four)).ok()
}

impl Zip {
    fn open(bytes: Vec<u8>) -> Option<Self> {
        // конец оглавления ищется с хвоста: за ним может идти только комментарий
        let tail = bytes.len().saturating_sub(22 + usize::from(u16::MAX));
        let end = (tail..bytes.len().checked_sub(21)?)
            .rev()
            .find(|&at| bytes[at..].starts_with(b"PK\x05\x06"))?;
        let count = short(&bytes, end + 10)?;
        let mut at = word(&bytes, end + 16)?;
        let mut entries = BTreeMap::new();
        for _ in 0..count {
            if !bytes.get(at..)?.starts_with(b"PK\x01\x02") {
                return None;
            }
            let name_length = usize::from(short(&bytes, at + 28)?);
            let extra = usize::from(short(&bytes, at + 30)?);
            let comment = usize::from(short(&bytes, at + 32)?);
            let name = bytes.get(at + 46..at + 46 + name_length)?;
            let entry = Entry {
                method: short(&bytes, at + 10)?,
                size: word(&bytes, at + 20)?,
                header: word(&bytes, at + 42)?,
            };
            entries.insert(String::from_utf8_lossy(name).into_owned(), entry);
            at += 46 + name_length + extra + comment;
        }
        Some(Self { bytes, entries })
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        let entry = self.entries.get(name)?;
        let header = entry.header;
        if !self.bytes.get(header..)?.starts_with(b"PK\x03\x04") {
            return None;
        }
        let name_length = usize::from(short(&self.bytes, header + 26)?);
        let extra = usize::from(short(&self.bytes, header + 28)?);
        let start = header + 30 + name_length + extra;
        let data = self.bytes.get(start..start.checked_add(entry.size)?)?;
        match entry.method {
            0 => Some(data.to_vec()),
            8 => {
                let mut out = Vec::new();
                let mut decoder = DeflateDecoder::new(data).take(LARGEST);
                decoder.read_to_end(&mut out).ok()?;
                Some(out)
            }
            _ => None,
        }
    }
}

/// Полное имя записи: без пространства это `minecraft`.
pub fn full_id(id: &str) -> String {
    match id.contains(':') {
        true => id.to_string(),
        false => format!("minecraft:{id}"),
    }
}

/// `data/<пространство>/<папка>/<путь><расширение>` → `пространство:путь`, для всех наборов по
/// порядку: поздний набор заменяет одноименную запись раннего.
pub fn resources<'a>(
    packs: &[&'a Pack],
    folder: &str,
    extension: &str,
) -> BTreeMap<String, (&'a Pack, String)> {
    let mut found = BTreeMap::new();
    for &pack in packs {
        for space in pack.namespaces() {
            let prefix = format!("data/{space}/{folder}/");
            for path in pack.list(&prefix) {
                let inside = path.strip_prefix(&prefix);
                if let Some(name) = inside.and_then(|p| p.strip_suffix(extension)) {
                    found.insert(format!("{space}:{name}"), (pack, path.clone()));
                }
            }
        }
    }
    found
}

/// Теги: записи всех наборов складываются, `replace` начинает заново. Тег с пропавшей
/// обязательной записью не существует.
pub fn tags(
    packs: &[&Pack],
    folder: &str,
    exists: &dyn Fn(&str) -> bool,
) -> BTreeMap<String, Vec<String>> {
    let mut raw: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    for &pack in packs {
        for (name, (_, path)) in resources(&[pack], &format!("tags/{folder}"), ".json") {
            let Some(bytes) = pack.read(&path) else {
                continue;
            };
            let Ok(tag) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let entries = raw.entry(name).or_default();
            if tag["replace"].as_bool() == Some(true) {
                entries.clear();
            }
            for value in tag["values"].as_array().into_iter().flatten() {
                let entry = match value.as_str() {
                    Some(id) => Some((id, true)),
                    None => value["id"]
                        .as_str()
                        .map(|id| (id, value["required"].as_bool() != Some(false))),
                };
                if let Some((id, required)) = entry {
                    entries.push((id.to_string(), required));
                }
            }
        }
    }
    let mut done = BTreeMap::new();
    for name in raw.keys() {
        if let Some(list) = resolve(&raw, name, exists, &mut BTreeSet::new()) {
            done.insert(name.clone(), list);
        }
    }
    done
}

fn resolve(
    raw: &BTreeMap<String, Vec<(String, bool)>>,
    name: &str,
    exists: &dyn Fn(&str) -> bool,
    seen: &mut BTreeSet<String>,
) -> Option<Vec<String>> {
    // тег, ссылающийся сам на себя, не собирается
    if !seen.insert(name.to_string()) {
        return None;
    }
    let mut list: Vec<String> = Vec::new();
    for (id, required) in raw.get(name)? {
        let found = match id.strip_prefix('#') {
            Some(tag) => resolve(raw, &full_id(tag), exists, seen),
            None => Some(full_id(id))
                .filter(|id| exists(id))
                .map(|id| vec![id]),
        };
        match found {
            Some(ids) => {
                for id in ids {
                    if !list.contains(&id) {
                        list.push(id);
                    }
                }
            }
            None if *required => return None,
            None => {}
        }
    }
    seen.remove(name);
    Some(list)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    use super::Zip;

    /// Архив из двух файлов: один как есть, другой сжатый.
    fn archive() -> Vec<u8> {
        let mut out = Vec::new();
        let mut contents = Vec::new();
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"say hi\nsay hi\nsay hi").unwrap();
        let packed = encoder.finish().unwrap();
        let files: [(&str, u16, &[u8]); 2] =
            [("pack.mcmeta", 0, b"{}"), ("data/a/function/b.mcfunction", 8, &packed)];
        for (name, method, data) in files {
            let header = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[0; 22]);
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0; 2]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            contents.extend_from_slice(b"PK\x01\x02");
            contents.extend_from_slice(&[0; 6]);
            contents.extend_from_slice(&method.to_le_bytes());
            contents.extend_from_slice(&[0; 8]);
            contents.extend_from_slice(&(data.len() as u32).to_le_bytes());
            contents.extend_from_slice(&[0; 4]);
            contents.extend_from_slice(&(name.len() as u16).to_le_bytes());
            contents.extend_from_slice(&[0; 12]);
            contents.extend_from_slice(&header.to_le_bytes());
            contents.extend_from_slice(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend_from_slice(&contents);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&[2, 0, 2, 0]);
        out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }

    #[test]
    fn reads_stored_and_deflated_files() {
        let zip = Zip::open(archive()).unwrap();
        assert_eq!(zip.read("pack.mcmeta").unwrap(), b"{}");
        let function = zip.read("data/a/function/b.mcfunction").unwrap();
        assert_eq!(function, b"say hi\nsay hi\nsay hi");
        assert_eq!(zip.read("data/a/function/c.mcfunction"), None);
        assert!(Zip::open(b"not an archive at all".to_vec()).is_none());
    }
}
