//! Сущности чанков в формате ванили (`entities/r.X.Z.mca`). Записи чанка отдаются и принимаются
//! списком целиком: кого из них понимать, решает сервер.

use std::collections::HashMap;
use std::path::PathBuf;

use column_nbt::Tag;

use crate::region::RegionFile;
use crate::{DATA_VERSION, Result};

/// Сколько region-файлов держать открытыми.
const OPEN: usize = 64;

pub struct EntityFiles {
    dir: PathBuf,
    /// Открытые файлы; `None` запоминает, что файла нет.
    regions: HashMap<(i32, i32), Option<RegionFile>>,
}

fn text(e: impl std::fmt::Display) -> String {
    format!("сущности: {e}")
}

impl EntityFiles {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            regions: HashMap::new(),
        }
    }

    fn region(&mut self, x: i32, z: i32, create: bool) -> Result<Option<&mut RegionFile>> {
        let at = (x >> 5, z >> 5);
        let known = self.regions.get(&at);
        if known.is_none() || (create && known.is_some_and(Option::is_none)) {
            if create {
                std::fs::create_dir_all(&self.dir).map_err(text)?;
            }
            if self.regions.len() >= OPEN {
                self.regions.clear();
            }
            let region = RegionFile::open(&self.dir, at.0, at.1, create).map_err(text)?;
            self.regions.insert(at, region);
        }
        Ok(self.regions.get_mut(&at).and_then(Option::as_mut))
    }

    /// Записи сущностей чанка; без файла или записи список пуст.
    pub fn read(&mut self, (x, z): (i32, i32)) -> Result<Vec<Tag>> {
        let Some(region) = self.region(x, z, false)? else {
            return Ok(Vec::new());
        };
        let tag = region.read_tag(x, z).map_err(text)?;
        let list = tag.as_ref().and_then(|t| t.get("Entities"));
        Ok(list.and_then(Tag::as_list).unwrap_or_default().to_vec())
    }

    /// Заменяет записи чанка; пустой список стирает его из файла.
    pub fn write(&mut self, (x, z): (i32, i32), entities: Vec<Tag>) -> Result<()> {
        if entities.is_empty() {
            return match self.region(x, z, false)? {
                Some(region) => region.remove(x, z).map_err(text),
                None => Ok(()),
            };
        }
        let region = self
            .region(x, z, true)?
            .ok_or_else(|| text("region-файл не создан"))?;
        let tag = Tag::Compound(vec![
            ("DataVersion".into(), Tag::Int(DATA_VERSION)),
            ("Position".into(), Tag::IntArray(vec![x, z])),
            ("Entities".into(), Tag::List(entities)),
        ]);
        region.write_tag(x, z, &tag).map_err(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_keep_and_lose_their_entities() {
        let dir = std::env::temp_dir().join(format!("column-entities-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut files = EntityFiles::new(dir.clone());
        assert!(files.read((-1, 40)).unwrap().is_empty());
        files.write((-1, 40), Vec::new()).unwrap();
        assert!(!dir.exists(), "пустой список не заводит файлов");
        let entity = Tag::Compound(vec![("id".into(), Tag::String("minecraft:item".into()))]);
        files.write((-1, 40), vec![entity.clone()]).unwrap();
        files
            .write((3, 2), vec![entity.clone(), entity.clone()])
            .unwrap();
        let mut again = EntityFiles::new(dir.clone());
        assert_eq!(again.read((-1, 40)).unwrap(), vec![entity.clone()]);
        assert_eq!(again.read((3, 2)).unwrap().len(), 2);
        again.write((3, 2), Vec::new()).unwrap();
        assert!(again.read((3, 2)).unwrap().is_empty());
        assert!(
            EntityFiles::new(dir.clone())
                .read((3, 2))
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
