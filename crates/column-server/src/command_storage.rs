//! Общее хранилище `/data ... storage` (`CommandStorage`): по файлу на пространство имен,
//! читается при первом обращении.

use std::collections::BTreeMap;

use column_worldgen::nbt::Tag;

#[derive(Default)]
struct Space {
    contents: BTreeMap<String, Tag>,
    dirty: bool,
}

#[derive(Default)]
pub struct CommandStorage {
    spaces: BTreeMap<String, Space>,
}

impl CommandStorage {
    /// `load` отдает файл пространства имен; зовется один раз.
    fn space(&mut self, name: &str, load: impl FnOnce(&str) -> Option<Tag>) -> &mut Space {
        self.spaces.entry(name.to_string()).or_insert_with(|| {
            let contents = match load(name).as_ref().and_then(|data| data.get("contents")) {
                Some(Tag::Compound(fields)) => fields.iter().cloned().collect(),
                _ => BTreeMap::new(),
            };
            Space {
                contents,
                dirty: false,
            }
        })
    }

    /// Запись `id` вида `пространство:путь`; чего нет, то пустое.
    /// Имена всех записей прочитанных пространств.
    pub fn ids(&self) -> impl Iterator<Item = String> {
        self.spaces.iter().flat_map(|(space, s)| {
            s.contents.keys().map(move |path| format!("{space}:{path}"))
        })
    }

    pub fn get(&mut self, id: &str, load: impl FnOnce(&str) -> Option<Tag>) -> Tag {
        let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let found = self.space(space, load).contents.get(path).cloned();
        found.unwrap_or_else(|| Tag::Compound(Vec::new()))
    }

    /// Пустая запись убирается.
    pub fn set(&mut self, id: &str, value: Tag, load: impl FnOnce(&str) -> Option<Tag>) {
        let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let space = self.space(space, load);
        if matches!(&value, Tag::Compound(fields) if fields.is_empty()) {
            space.contents.remove(path);
        } else {
            space.contents.insert(path.to_string(), value);
        }
        space.dirty = true;
    }

    /// Изменившиеся пространства имен с их содержимым для записи.
    pub fn take_changed(&mut self) -> Vec<(String, Tag)> {
        let changed = self.spaces.iter_mut().filter(|(_, s)| s.dirty);
        changed
            .map(|(name, space)| {
                space.dirty = false;
                let fields = space.contents.clone().into_iter().collect();
                let contents = ("contents".to_string(), Tag::Compound(fields));
                (name.clone(), Tag::Compound(vec![contents]))
            })
            .collect()
    }
}
