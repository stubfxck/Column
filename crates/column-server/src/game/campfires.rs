//! Костры в мире. Тикают те, где что-то жарится или остывает; в данные блока состояние пишется
//! при смене еды, перед выгрузкой чанка и при сохранении мира.

use super::Game;
use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::furnaces::same;
use super::survival::SPECTATOR;
use crate::campfire::{self, Campfire};
use crate::placement::{self, Pos};
use column_protocol::clientbound::play;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::service::{ChunkPos, ChunkService, Spilled};
use std::sync::Arc;

pub(super) struct Live {
    fire: Campfire,
    /// Данные блока, с которыми `fire` сходится: чужая правка заставляет перечитать их.
    nbt: Option<Arc<Tag>>,
    /// Счетчики ушли вперед от записанных.
    unsaved: bool,
}

impl Game<'_> {
    /// Горит ли костер на этом месте; `None`, если там не костер.
    fn campfire_lit(&self, pos: Pos) -> Option<bool> {
        let blocks = &self.shared.world.blocks;
        let state = self.block(pos);
        (placement::kind(blocks, state) == "campfire")
            .then(|| blocks.reg.property(state, "lit") == Some("true"))
    }

    /// Берет костер на этом месте под присмотр. `false`, если его там нет или чанк не готов.
    fn watch_campfire(&mut self, pos: Pos) -> bool {
        let (Some(nbt), Some(_)) = (self.block_entity_at(pos), self.campfire_lit(pos)) else {
            self.campfires.remove(&pos);
            return false;
        };
        if self.campfires.get(&pos).is_some_and(|l| same(&l.nbt, &nbt)) {
            return true;
        }
        let fire = Campfire::load(&self.shared.item_table, nbt.as_deref());
        let live = Live {
            fire,
            nbt,
            unsaved: false,
        };
        self.campfires.insert(pos, live);
        true
    }

    /// Костры загруженного чанка с начатым делом продолжают его.
    pub(super) fn wake_campfires(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if self.campfire_lit(pos).is_none() {
                continue;
            }
            let fire = Campfire::load(&self.shared.item_table, Some(nbt));
            if fire.busy() {
                let live = Live {
                    fire,
                    nbt: Some(nbt.clone()),
                    unsaved: false,
                };
                self.campfires.insert(pos, live);
            }
        }
    }

    /// Щелчок по костру едой: она ложится на свободное место. `true`, если щелчок на этом кончен.
    pub(super) fn use_campfire(
        &mut self,
        id: u64,
        pos: Pos,
        slot: usize,
        service: &ChunkService,
    ) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if player.game_mode == SPECTATOR {
            return false;
        }
        let hands = [HOTBAR + player.held, OFFHAND];
        if player.sneaking && hands.iter().any(|&i| player.inventory[i].is_some()) {
            return false;
        }
        let Some(stack) = player.inventory[slot].clone() else {
            return false;
        };
        let recipes = &self.shared.recipes;
        if self.campfire_lit(pos).is_none() || recipes.campfire_cooking(&stack).is_none() {
            return false;
        }
        if !self.watch_campfire(pos) {
            return true;
        }
        let shared = self.shared;
        let placed = self
            .campfires
            .get_mut(&pos)
            .is_some_and(|l| l.fire.place(&stack, &shared.recipes));
        if placed {
            self.save_campfire(pos, service);
            self.show_campfire(pos);
            self.consume(id, slot);
            self.award_custom(id, "interact_with_campfire", 1);
        }
        true
    }

    fn save_campfire(&mut self, pos: Pos, service: &ChunkService) {
        let Some(live) = self.campfires.get(&pos) else {
            return;
        };
        let fire = &live.fire;
        let table = &self.shared.item_table;
        let result = service.edit(chunk_of_block(pos), |view| {
            let nbt = Arc::new(fire.store(table, view.block_entity(pos).as_deref()));
            view.set_block_entity(pos, nbt.clone());
            nbt
        });
        if let Some((nbt, edited)) = result {
            if let Some(live) = self.campfires.get_mut(&pos) {
                live.nbt = Some(nbt);
                live.unsaved = false;
            }
            self.publish(edited);
        }
    }

    /// Еда на костре видна всем: блок и его данные уходят смотрящим чанк.
    fn show_campfire(&mut self, pos: Pos) {
        let state = self.block(pos);
        let Some(Some(nbt)) = self.block_entity_at(pos) else {
            return;
        };
        let Some(kind) = self
            .shared
            .encoder
            .block_entity_kind(&self.shared.world.blocks, state)
        else {
            return;
        };
        let block = play::block_update(pos, u32::from(state));
        let data = play::block_entity_data(pos, kind, &campfire::shown(Some(&nbt)));
        self.send_to_viewers(chunk_of_block(pos), &block, None);
        self.send_to_viewers(chunk_of_block(pos), &data, None);
    }

    /// Дописывает ушедшие вперед счетчики костров: всех или только из этих чанков.
    pub(super) fn flush_campfires(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let stale: Vec<Pos> = self
            .campfires
            .iter()
            .filter(|(pos, live)| {
                live.unsaved && chunks.is_none_or(|c| c.contains(&chunk_of_block(**pos)))
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            let nbt = self.block_entity_at(pos);
            let live = self.campfires.get(&pos);
            if live.is_some_and(|l| nbt.is_none_or(|n| same(&l.nbt, &n))) {
                self.save_campfire(pos, service);
            }
        }
        if let Some(chunks) = chunks {
            self.campfires
                .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
        }
    }

    /// Тик всех костров под присмотром в тикающих чанках.
    pub(super) fn tick_campfires(&mut self, service: &ChunkService) {
        let mut positions: Vec<Pos> = self.campfires.keys().copied().collect();
        positions.sort_unstable();
        for pos in positions {
            if !super::ticking(&self.slots, chunk_of_block(pos)) || !self.watch_campfire(pos) {
                continue;
            }
            let Some(lit) = self.campfire_lit(pos) else {
                continue;
            };
            let shared = self.shared;
            let Some(live) = self.campfires.get_mut(&pos) else {
                continue;
            };
            if !live.fire.busy() {
                if live.unsaved {
                    self.save_campfire(pos, service);
                }
                self.campfires.remove(&pos);
                continue;
            }
            let before = live.fire.progress;
            let done = live.fire.tick(lit, &shared.recipes);
            live.unsaved |= before != live.fire.progress;
            if !done.is_empty() {
                self.save_campfire(pos, service);
                self.show_campfire(pos);
                for stack in done {
                    self.drop_contents(pos, stack);
                }
            }
        }
    }

    /// Еда с разрушенного костра высыпается.
    pub(super) fn spill_campfire(&mut self, gone: &Spilled) {
        let fire = Campfire::load(&self.shared.item_table, gone.nbt.as_deref());
        for stack in fire.items.into_iter().flatten() {
            self.drop_contents(gone.pos, stack);
        }
    }
}
