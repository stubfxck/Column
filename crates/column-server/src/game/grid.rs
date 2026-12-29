//! Сущности по номерам и по клеткам: соседу, воронке или взрыву не приходится сверяться со всеми
//! сущностями мира.

use std::collections::{BTreeMap, BTreeSet};

use column_worldgen::fxhash::FxHashMap;

/// Сторона клетки.
const BUCKET: f64 = 4.0;

fn bucket(position: [f64; 3]) -> [i32; 3] {
    position.map(|v| (v / BUCKET).floor() as i32)
}

pub(super) trait Placed {
    fn position(&self) -> [f64; 3];
}

/// Место сущности меняется только между `remove` и `insert`.
pub(super) struct Grid<T> {
    items: BTreeMap<i32, T>,
    buckets: FxHashMap<[i32; 3], BTreeSet<i32>>,
}

impl<T> Default for Grid<T> {
    fn default() -> Self {
        Self {
            items: BTreeMap::new(),
            buckets: FxHashMap::default(),
        }
    }
}

impl<T: Placed> Grid<T> {
    pub(super) fn insert(&mut self, id: i32, item: T) {
        let at = bucket(item.position());
        self.buckets.entry(at).or_default().insert(id);
        self.items.insert(id, item);
    }

    pub(super) fn remove(&mut self, id: &i32) -> Option<T> {
        let item = self.items.remove(id)?;
        let at = bucket(item.position());
        if let Some(ids) = self.buckets.get_mut(&at) {
            ids.remove(id);
            if ids.is_empty() {
                self.buckets.remove(&at);
            }
        }
        Some(item)
    }

    pub(super) fn get(&self, id: &i32) -> Option<&T> {
        self.items.get(id)
    }

    pub(super) fn get_mut(&mut self, id: &i32) -> Option<&mut T> {
        self.items.get_mut(id)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&i32, &T)> {
        self.items.iter()
    }

    /// Место через эти ссылки не меняют: клетки остались бы прежними.
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (&i32, &mut T)> {
        self.items.iter_mut()
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &i32> {
        self.items.keys()
    }

    /// Номер, выданный последним.
    pub(super) fn newest(&self) -> Option<i32> {
        self.items.keys().next_back().copied()
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Номера сущностей, что могут лежать в коробке, по возрастанию; точную проверку делает
    /// вызывающий.
    pub(super) fn around(&self, low: [f64; 3], high: [f64; 3]) -> Vec<i32> {
        let (from, to) = (bucket(low), bucket(high));
        let cells: i64 = (0..3).map(|i| i64::from(to[i] - from[i] + 1)).product();
        // на большую коробку и мало сущностей дешевле назвать все
        if cells > self.items.len() as i64 {
            return self.items.keys().copied().collect();
        }
        let mut found = Vec::new();
        for x in from[0]..=to[0] {
            for y in from[1]..=to[1] {
                for z in from[2]..=to[2] {
                    if let Some(ids) = self.buckets.get(&[x, y, z]) {
                        found.extend(ids);
                    }
                }
            }
        }
        found.sort_unstable();
        found
    }
}
