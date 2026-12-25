//! Падающие блоки в мире: тики, кто их видит и посадка.

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::{Game, chunk_of, ticking};
use crate::placement::{Falling, Pos};

/// Дальность, с которой виден падающий блок (`clientTrackingRange` 10 чанков).
const RANGE: f64 = 160.0;
/// Как часто передается место в полете (`updateInterval`).
const INTERVAL: i32 = 20;

pub(super) struct Thrown {
    entity_id: i32,
    uuid: u128,
    start: Pos,
    body: Falling,
    pub(super) watchers: BTreeSet<u64>,
    gone: bool,
}

impl Thrown {
    /// Коробка сущности: в ней нельзя ничего поставить.
    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        self.body.bounds()
    }

    fn chunk(&self) -> ChunkPos {
        chunk_of(self.body.position)
    }
}

impl Game<'_> {
    /// Блок, снятый тиком с места `pos`, становится сущностью. Зрители узнают о ней на этом же тике.
    pub(super) fn drop_block(&mut self, pos: Pos, state: u16) {
        let uuid = (self.random.next_long() as u128) << 64 | self.random.next_long() as u64 as u128;
        self.falling.push(Thrown {
            entity_id: self.shared.entity_id(),
            uuid,
            start: pos,
            body: Falling::new(&self.shared.world.blocks, pos, state),
            watchers: BTreeSet::new(),
            gone: false,
        });
    }

    /// Показывает падающий блок тем, у кого есть его чанк, и убирает у остальных.
    fn track(&self, thrown: &mut Thrown) {
        let position = thrown.body.position;
        let chunk = thrown.chunk();
        let limit = self.shared.config.view_distance.max(2);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|&(_, p)| {
                let range = RANGE.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - position[0];
                let dz = p.position[2] - position[2];
                p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&id, _)| id)
            .collect();
        for &viewer in now.difference(&thrown.watchers) {
            let out = &self.players[&viewer].out;
            out.packet(play::bundle_delimiter());
            out.packet(play::add_entity(&play::AddEntity {
                entity_id: thrown.entity_id,
                uuid: thrown.uuid,
                kind: self.shared.falling_type,
                position,
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: i32::from(thrown.body.state),
            }));
            let start = [EntityData::FallStart(thrown.start)];
            out.packet(play::set_entity_data(thrown.entity_id, &start));
            out.packet(play::bundle_delimiter());
        }
        for viewer in thrown.watchers.difference(&now) {
            if let Some(player) = self.players.get(viewer) {
                player
                    .out
                    .packet(play::remove_entities(&[thrown.entity_id]));
            }
        }
        thrown.watchers = now;
    }

    fn send_to(&self, viewers: &BTreeSet<u64>, packet: &[u8]) {
        for viewer in viewers {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(packet.to_vec());
            }
        }
    }

    /// Тик падающих блоков в чанках, где идут тики.
    pub(super) fn run_falling(&mut self, service: &ChunkService) {
        self.move_falling(service, true);
    }

    /// Перед остановкой доводит все падающие блоки до земли: сущности на диск еще не пишутся.
    pub(super) fn settle_falling(&mut self, service: &ChunkService) {
        // предел жизни падающего блока в тиках
        for _ in 0..=600 {
            if self.falling.is_empty() {
                break;
            }
            self.move_falling(service, false);
        }
    }

    fn move_falling(&mut self, service: &ChunkService, only_ticking: bool) {
        let mut falling = std::mem::take(&mut self.falling);
        // соседи по чанку идут одной правкой, и свет после посадок считается один раз
        falling.sort_by_key(Thrown::chunk);
        for group in falling.chunk_by_mut(|a, b| a.chunk() == b.chunk()) {
            let chunk = group[0].chunk();
            for thrown in group.iter_mut() {
                self.track(thrown);
            }
            if !only_ticking || self.running && ticking(&self.slots, chunk) {
                self.step(service, chunk, group);
            }
        }
        for thrown in falling.iter().filter(|t| t.gone) {
            self.send_to(
                &thrown.watchers,
                &play::remove_entities(&[thrown.entity_id]),
            );
        }
        falling.retain(|t| !t.gone);
        self.falling = falling;
    }

    /// Один тик падающих блоков одного чанка.
    fn step(&mut self, service: &ChunkService, chunk: ChunkPos, group: &mut [Thrown]) {
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit(chunk, |view| {
            for thrown in group.iter_mut() {
                thrown.gone = thrown.body.tick(data, view, random);
            }
        });
        let Some(((), edited)) = result else {
            return;
        };
        self.publish(edited);
        for thrown in group.iter() {
            if thrown.gone && thrown.body.drops {
                self.drop_as_item(thrown.body.position, thrown.body.state);
            }
            if !thrown.gone && thrown.body.time % INTERVAL == 0 {
                let packet = play::entity_position_sync(
                    thrown.entity_id,
                    thrown.body.position,
                    [0.0, thrown.body.speed, 0.0],
                    (0.0, 0.0),
                    false,
                );
                self.send_to(&thrown.watchers, &packet);
            }
        }
    }
}
