//! Варочные стойки в мире. Как у печей: тикают те, что варят, могут начать или ждут топлива, их
//! счетчики держатся здесь, а в данные блока пишутся при смене предметов, перед выгрузкой чанка и
//! при сохранении мира.

use super::Game;
use super::actions::chunk_of_block;
use super::furnaces::same;
use crate::brewing::Stand;
use crate::items::Stack;
use crate::placement::{self, Pos};
use column_worldgen::features::level::BlockView;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::service::{ChunkPos, ChunkService};
use std::sync::Arc;

/// Событие уровня: стойка булькнула готовым.
const BREWED: i32 = 1035;

pub(super) struct Live {
    pub(super) stand: Stand,
    /// Данные блока, с которыми `stand` сходится: чужая правка заставляет перечитать их.
    nbt: Option<Arc<Tag>>,
    /// Счетчики ушли вперед от записанных.
    unsaved: bool,
}

impl Game<'_> {
    fn is_stand(&self, pos: Pos) -> bool {
        placement::kind(&self.shared.world.blocks, self.block(pos)) == "brewing_stand"
    }

    /// Стойка на этом месте такой, какая она сейчас. `None`, если ее там нет или чанк не готов.
    pub(super) fn stand_state(&self, pos: Pos) -> Option<Stand> {
        let nbt = self.block_entity_at(pos)?;
        if !self.is_stand(pos) {
            return None;
        }
        match self.stands.get(&pos) {
            Some(live) if same(&live.nbt, &nbt) => Some(live.stand.clone()),
            _ => Some(Stand::load(&self.shared.item_table, nbt.as_deref())),
        }
    }

    /// Берет стойку на этом месте под присмотр. `false`, если ее там нет.
    pub(super) fn watch_stand(&mut self, pos: Pos) -> bool {
        let (Some(stand), Some(nbt)) = (self.stand_state(pos), self.block_entity_at(pos)) else {
            self.stands.remove(&pos);
            return false;
        };
        if self.stands.get(&pos).is_some_and(|l| same(&l.nbt, &nbt)) {
            return true;
        }
        let live = Live {
            stand,
            nbt,
            unsaved: false,
        };
        self.stands.insert(pos, live);
        true
    }

    /// Стойки загруженного чанка продолжают работу.
    pub(super) fn wake_stands(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        let (table, mixes) = (&self.shared.item_table, &self.shared.recipes.brewing);
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if !self.is_stand(pos) {
                continue;
            }
            let stand = Stand::load(table, Some(nbt));
            if stand.active(table, mixes) {
                let live = Live {
                    stand,
                    nbt: Some(nbt.clone()),
                    unsaved: false,
                };
                self.stands.insert(pos, live);
            }
        }
    }

    /// Записывает стойку в данные блока и показывает на нем пузырьки; `brewed` это готовая варка.
    pub(super) fn save_stand(&mut self, pos: Pos, brewed: bool, service: &ChunkService) {
        let Some(live) = self.stands.get(&pos) else {
            return;
        };
        let stand = &live.stand;
        let data = &self.shared.world.blocks;
        let table = &self.shared.item_table;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            let state = view.get(pos.0, pos.1, pos.2);
            let bottles = stand.bottles().into_iter().enumerate();
            let shown = bottles.fold(state, |state, (i, stands)| {
                let value = if stands { "true" } else { "false" };
                data.reg
                    .with_property(state, &format!("has_bottle_{i}"), value)
                    .unwrap_or(state)
            });
            if shown != state {
                placement::replace_quietly(data, view, pos, shown, random);
            }
            let nbt = Arc::new(stand.store(table, view.block_entity(pos).as_deref()));
            view.set_block_entity(pos, nbt.clone());
            if brewed {
                view.level_event(pos, BREWED, 0);
            }
            placement::contents_changed(data, view, pos, random);
            nbt
        });
        if let Some((nbt, edited)) = result {
            if let Some(live) = self.stands.get_mut(&pos) {
                live.nbt = Some(nbt);
                live.unsaved = false;
            }
            self.publish(edited);
        }
    }

    /// Кладет в стойку новое содержимое: из окна или из воронки.
    pub(super) fn fill_stand(&mut self, pos: Pos, slots: &[Option<Stack>], service: &ChunkService) {
        if !self.watch_stand(pos) {
            return;
        }
        if let Some(live) = self.stands.get_mut(&pos) {
            live.stand.items.clone_from_slice(slots);
        }
        self.save_stand(pos, false, service);
    }

    /// Дописывает ушедшие вперед счетчики стоек: всех или только из этих чанков.
    pub(super) fn flush_stands(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let stale: Vec<Pos> = self
            .stands
            .iter()
            .filter(|(pos, live)| {
                live.unsaved && chunks.is_none_or(|c| c.contains(&chunk_of_block(**pos)))
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            // данные могли смениться без нас: тогда записывать нечего
            let nbt = self.block_entity_at(pos);
            let live = self.stands.get(&pos);
            if live.is_some_and(|l| nbt.is_none_or(|n| same(&l.nbt, &n))) {
                self.save_stand(pos, false, service);
            }
        }
        if let Some(chunks) = chunks {
            self.stands
                .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
        }
    }

    /// Тик всех стоек под присмотром в тикающих чанках.
    pub(super) fn tick_stands(&mut self, service: &ChunkService) {
        let mut positions: Vec<Pos> = self.stands.keys().copied().collect();
        positions.sort_unstable();
        for pos in positions {
            if !super::ticking(&self.slots, chunk_of_block(pos)) || !self.watch_stand(pos) {
                continue;
            }
            let watched = self.watched_stand(pos);
            let shared = self.shared;
            let (table, recipes) = (&shared.item_table, &shared.recipes);
            let Some(live) = self.stands.get_mut(&pos) else {
                continue;
            };
            if !live.stand.active(table, &recipes.brewing) {
                if live.unsaved {
                    self.save_stand(pos, false, service);
                }
                if !watched {
                    self.stands.remove(&pos);
                }
                continue;
            }
            let before = (live.stand.time, live.stand.fuel);
            let ticked = live
                .stand
                .tick(table, &recipes.brewing, |item| recipes.remainder(item));
            live.unsaved |= before != (live.stand.time, live.stand.fuel);
            if ticked.changed {
                self.save_stand(pos, ticked.brewed, service);
                self.refresh_windows(&[pos]);
            }
            if let Some(stack) = ticked.dropped {
                self.drop_contents(pos, stack);
            }
        }
    }
}
