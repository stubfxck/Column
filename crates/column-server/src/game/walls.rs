//! Граница мира в игре: пакеты, урон за стеной и запись.

use column_protocol::clientbound::play;

use super::Game;
use super::health::Cause;
use crate::border;
use column_worldgen::service::{ChunkPos, ChunkService};

/// `ServerPlayer`: ширина коробки стоящего игрока.
const PLAYER_WIDTH: f64 = 0.6;
/// `WorldBorder.absoluteMaxSize`.
const MAX_WORLD: i32 = 29_999_984;

impl Game<'_> {
    pub(super) fn border_packet(&self) -> Vec<u8> {
        let border = &self.border;
        play::initialize_border(
            border.center(),
            (border.size(), border.target(), border.lerp_time()),
            MAX_WORLD,
            (border.warning_blocks, border.warning_time),
        )
    }

    pub(super) fn save_border(&mut self) {
        let Some(saved) = self.saved else {
            return;
        };
        if !std::mem::take(&mut self.border.changed) {
            return;
        }
        let data = self.border.save();
        if let Err(e) = saved
            .dir
            .save_dimension_data(self.dimension, border::RECORD, data)
        {
            eprintln!("граница мира не сохранена: {e}");
        }
    }

    /// Урон стоящему далеко за стеной (`LivingEntity.baseTick`).
    pub(super) fn border_damage(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let [x, _, z] = player.position;
        let Some(amount) = self.border.damage_at(x, z, PLAYER_WIDTH) else {
            return;
        };
        if let Some(&kind) = self.shared.damage_types.get("minecraft:outside_border") {
            self.hurt(id, Cause::named(kind, false), amount, service);
        }
    }

    /// Стоит ли сущность внутри стен; о прочих, кроме игроков, мобов и дракона, не спрашивают.
    pub(super) fn entity_inside_border(&self, entity: i32) -> bool {
        self.camera_view(entity)
            .is_none_or(|([x, _, z], _)| self.border.contains(x, z))
    }

    /// Целиком ли чанк внутри стен: только в таких рождаются существа.
    pub(super) fn chunk_inside_border(&self, (x, z): ChunkPos) -> bool {
        let (x, z) = (x * 16, z * 16);
        self.border.contains_block(x, z) && self.border.contains_block(x + 15, z + 15)
    }
}
