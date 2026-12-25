//! Постоянно загруженные чанки (`forceload`): держатся без игроков и живут своей жизнью.
//! Пишутся билетами в `data/minecraft/chunk_tickets.dat` измерения.

use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkPos;

use super::{Game, hold, unhold};

/// Имя записи в данных измерения.
const RECORD: &str = "chunk_tickets";
const FORCED: &str = "minecraft:forced";
/// `ChunkMap.FORCED_TICKET_LEVEL`: в чанке тикают и сущности.
const LEVEL: i32 = 31;

/// Порядок списка как у ванили: по упакованному в `long` положению.
fn packed((x, z): ChunkPos) -> i64 {
    i64::from(x as u32) | i64::from(z) << 32
}

fn is_forced(ticket: &Tag) -> bool {
    matches!(ticket.get("type"), Some(Tag::String(kind)) if kind == FORCED)
}

fn tickets(data: Option<&Tag>) -> Vec<Tag> {
    match data.and_then(|d| d.get("tickets")) {
        Some(Tag::List(all)) => all.clone(),
        _ => Vec::new(),
    }
}

impl Game<'_> {
    /// Держит чанки загруженными, пока команда их не дождется и не обработает.
    pub(super) fn keep_chunks(&mut self, chunks: &[ChunkPos]) {
        for &pos in chunks {
            super::hold(&mut self.slots, &mut self.dirty, pos);
        }
    }

    pub(super) fn release_chunks(&mut self, chunks: &[ChunkPos]) {
        for &pos in chunks {
            super::unhold(&mut self.slots, &mut self.dirty, pos);
        }
    }

    /// Берет под постоянную загрузку записанное в мире.
    pub(super) fn load_forced(&mut self) {
        for ticket in tickets(self.ticket_data().as_ref()) {
            if !is_forced(&ticket) {
                continue;
            }
            if let Some(Tag::IntArray(at)) = ticket.get("chunk_pos")
                && let [x, z] = at[..]
            {
                self.force((x, z), true);
            }
        }
        self.forced_changed = false;
    }

    fn ticket_data(&self) -> Option<Tag> {
        let found = self.saved?.dir.dimension_data(self.dimension, RECORD);
        found.unwrap_or_else(|e| {
            eprintln!("постоянные чанки не прочитаны: {e}");
            None
        })
    }

    pub(super) fn save_forced(&mut self) {
        let Some(saved) = self.saved else {
            return;
        };
        if !std::mem::take(&mut self.forced_changed) {
            return;
        }
        // чужие билеты остаются как были
        let mut all = tickets(self.ticket_data().as_ref());
        all.retain(|t| !is_forced(t));
        for (x, z) in self.forced_list() {
            all.push(Tag::Compound(vec![
                ("chunk_pos".into(), Tag::IntArray(vec![x, z])),
                ("type".into(), Tag::String(FORCED.into())),
                ("level".into(), Tag::Int(LEVEL)),
            ]));
        }
        let data = Tag::Compound(vec![("tickets".into(), Tag::List(all))]);
        if let Err(e) = saved
            .dir
            .save_dimension_data(self.dimension, RECORD, data)
        {
            eprintln!("постоянные чанки не сохранены: {e}");
        }
    }

    /// Начинает или перестает держать чанк; `false`, если так уже и было.
    pub(super) fn force(&mut self, pos: ChunkPos, keep: bool) -> bool {
        let changed = if keep {
            self.forced.insert((packed(pos), pos))
        } else {
            self.forced.remove(&(packed(pos), pos))
        };
        if changed {
            if keep {
                hold(&mut self.slots, &mut self.dirty, pos);
            } else {
                unhold(&mut self.slots, &mut self.dirty, pos);
            }
            self.forced_changed = true;
        }
        changed
    }

    pub(super) fn forced_list(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.forced.iter().map(|&(_, pos)| pos)
    }

    pub(super) fn is_forced(&self, pos: ChunkPos) -> bool {
        self.forced.contains(&(packed(pos), pos))
    }
}
