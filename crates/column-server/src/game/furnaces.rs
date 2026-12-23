//! Печи в мире. Тикают только те, что горят, остывают или могут начать: их состояние держится
//! здесь, а в данные блока записывается при смене предметов и огня, перед выгрузкой чанка и при
//! сохранении мира.

use super::Game;
use super::actions::chunk_of_block;
use crate::furnace::{Cooker, Furnace};
use crate::placement::{self, Pos};
use column_worldgen::features::level::BlockView;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::service::{ChunkPos, ChunkService};
use std::sync::Arc;

pub(super) struct Live {
    pub(super) furnace: Furnace,
    /// Данные блока, с которыми `furnace` сходится: чужая правка заставляет перечитать их.
    nbt: Option<Arc<Tag>>,
    /// Счетчики ушли вперед от записанных.
    unsaved: bool,
}

impl Game<'_> {
    fn cooker_at(&self, pos: Pos) -> Option<Cooker> {
        Cooker::of(placement::kind(&self.shared.world.blocks, self.block(pos)))
    }

    /// Данные блока-сущности в готовом чанке; `None` снаружи, если самого чанка нет.
    pub(super) fn block_entity_at(&self, pos: Pos) -> Option<Option<Arc<Tag>>> {
        let slot = self.slots.get(&chunk_of_block(pos))?;
        let chunk = &slot.chunk.as_ref()?.full.chunk;
        Some(chunk.block_entity_nbt.get(&pos).cloned())
    }

    /// Печь на этом месте такой, какая она сейчас. `None`, если ее там нет или чанк не готов.
    pub(super) fn furnace_state(&self, pos: Pos) -> Option<Furnace> {
        let nbt = self.block_entity_at(pos)?;
        let cooker = self.cooker_at(pos)?;
        match self.furnaces.get(&pos) {
            Some(live) if live.furnace.cooker == cooker && same(&live.nbt, &nbt) => {
                Some(live.furnace.clone())
            }
            _ => {
                let table = &self.shared.item_table;
                Some(Furnace::load(cooker, table, nbt.as_deref()))
            }
        }
    }

    /// Берет печь на этом месте под присмотр. `false`, если ее там нет.
    pub(super) fn watch_furnace(&mut self, pos: Pos) -> bool {
        let (Some(furnace), Some(nbt)) = (self.furnace_state(pos), self.block_entity_at(pos))
        else {
            self.furnaces.remove(&pos);
            return false;
        };
        let known = self.furnaces.get(&pos);
        if known.is_some_and(|l| l.furnace.cooker == furnace.cooker && same(&l.nbt, &nbt)) {
            return true;
        }
        let live = Live {
            furnace,
            nbt,
            unsaved: false,
        };
        self.furnaces.insert(pos, live);
        true
    }

    /// Горящие печи загруженного чанка продолжают работу.
    pub(super) fn wake_furnaces(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            let Some(cooker) = self.cooker_at(pos) else {
                continue;
            };
            let furnace = Furnace::load(cooker, &self.shared.item_table, Some(nbt));
            if furnace.active() {
                let live = Live {
                    furnace,
                    nbt: Some(nbt.clone()),
                    unsaved: false,
                };
                self.furnaces.insert(pos, live);
            }
        }
    }

    /// Записывает печь в данные блока; `lit` переключает огонь в состоянии блока.
    pub(super) fn save_furnace(&mut self, pos: Pos, lit: Option<bool>, service: &ChunkService) {
        let Some(live) = self.furnaces.get(&pos) else {
            return;
        };
        let furnace = &live.furnace;
        let data = &self.shared.world.blocks;
        let table = &self.shared.item_table;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            if let Some(lit) = lit {
                let state = view.get(pos.0, pos.1, pos.2);
                let value = if lit { "true" } else { "false" };
                if let Some(next) = data.reg.with_property(state, "lit", value) {
                    placement::replace(data, view, pos, next, random);
                }
            }
            let nbt = Arc::new(furnace.store(table, view.block_entity(pos).as_deref()));
            view.set_block_entity(pos, nbt.clone());
            placement::contents_changed(data, view, pos, random);
            nbt
        });
        if let Some((nbt, edited)) = result {
            if let Some(live) = self.furnaces.get_mut(&pos) {
                live.nbt = Some(nbt);
                live.unsaved = false;
            }
            self.publish(edited);
        }
    }

    /// Дописывает ушедшие вперед счетчики печей: всех или только из этих чанков.
    pub(super) fn flush_furnaces(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let stale: Vec<Pos> = self
            .furnaces
            .iter()
            .filter(|(pos, live)| {
                live.unsaved && chunks.is_none_or(|c| c.contains(&chunk_of_block(**pos)))
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            // данные могли смениться без нас: тогда записывать нечего
            let nbt = self.block_entity_at(pos);
            let live = self.furnaces.get(&pos);
            if live.is_some_and(|l| nbt.is_none_or(|n| same(&l.nbt, &n))) {
                self.save_furnace(pos, None, service);
            }
        }
        if let Some(chunks) = chunks {
            self.furnaces
                .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
        }
    }

    /// Тик всех печей под присмотром в тикающих чанках.
    pub(super) fn tick_furnaces(&mut self, service: &ChunkService) {
        let mut positions: Vec<Pos> = self.furnaces.keys().copied().collect();
        positions.sort_unstable();
        for pos in positions {
            if !super::ticking(&self.slots, chunk_of_block(pos)) || !self.watch_furnace(pos) {
                continue;
            }
            let watched = self.watched_furnace(pos);
            let shared = self.shared;
            let Some(live) = self.furnaces.get_mut(&pos) else {
                continue;
            };
            if !live.furnace.active() {
                if live.unsaved {
                    self.save_furnace(pos, None, service);
                }
                if !watched {
                    self.furnaces.remove(&pos);
                }
                continue;
            }
            let before = (live.furnace.lit, live.furnace.cooking);
            let changed = live.furnace.tick(&shared.recipes, &shared.item_table);
            let lit = live.furnace.lit > 0;
            let switched = (before.0 > 0) != lit;
            live.unsaved |= before != (live.furnace.lit, live.furnace.cooking);
            if changed || switched {
                self.save_furnace(pos, switched.then_some(lit), service);
                self.refresh_windows(&[pos]);
            }
        }
    }
}

/// Те же ли это данные блока, что и были.
pub(super) fn same(known: &Option<Arc<Tag>>, now: &Option<Arc<Tag>>) -> bool {
    match (known, now) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}
