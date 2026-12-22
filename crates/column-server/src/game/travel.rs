//! Переход через портал Нижнего мира (`Entity.handlePortal`): игрок входит в портал, измерение
//! назначения готовит чанки и выход, затем игрок переезжает туда со всем своим.

use std::collections::BTreeSet;

use column_protocol::clientbound::play;
use column_storage::save_portals;
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::Heightmap;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::{CREATIVE_ABILITIES, Game, Player, around, chunk_of, entities, hold, unhold};
use crate::placement::{self, Pos, Rectangle};
use crate::tracking::Tracker;

/// `getDimensionChangingDelay` игрока: столько тиков вне портала, прежде чем он снова сработает.
const COOLDOWN: i32 = 10;
/// Ширина и высота игрока; в ванили они одинарной точности.
const WIDTH: f64 = 0.6f32 as f64;
const HEIGHT: f64 = 1.8f32 as f64;
const SNEAKING_HEIGHT: f64 = 1.5;

/// Игрок на пути в другое измерение.
pub(super) struct Journey {
    pub id: u64,
    pub from: usize,
    pub to: usize,
    /// Расчетная точка выхода в измерении назначения.
    target: Pos,
    /// Ось входного портала и место игрока в нем.
    x_axis: bool,
    offset: [f64; 3],
    size: (f64, f64),
    /// Чанки измерения назначения, что держатся до перехода, и найденный там портал.
    held: Vec<ChunkPos>,
    found: Option<Pos>,
}

/// Куда ставить прибывшего.
pub(super) struct Exit {
    position: [f64; 3],
    /// На сколько повернуть взгляд: порталы на разных осях.
    turn: f32,
}

impl Journey {
    /// Чанки отпущены: переход надо начать заново.
    pub(super) fn holds_nothing(&self) -> bool {
        self.held.is_empty()
    }
}

impl Player {
    fn size(&self) -> (f64, f64) {
        let height = if self.crouching() {
            SNEAKING_HEIGHT
        } else {
            HEIGHT
        };
        (WIDTH, height)
    }
}

fn block_of(position: [f64; 3]) -> Pos {
    let [x, y, z] = position.map(|v| v.floor() as i32);
    (x, y, z)
}

impl Game<'_> {
    /// Состояние блока в загруженном чанке; вне его и вне высоты воздух.
    fn block(&self, (x, y, z): Pos) -> StateId {
        let vert = self.dimension.vert;
        let air = self.shared.world.blocks.air;
        if y < vert.min_y || y >= vert.min_y + vert.height {
            return air;
        }
        let Some(cached) = self
            .slots
            .get(&(x >> 4, z >> 4))
            .and_then(|s| s.chunk.as_ref())
        else {
            return air;
        };
        let index = ((y - vert.min_y) as usize) << 8 | ((z & 15) as usize) << 4 | (x & 15) as usize;
        cached.full.chunk.blocks[index]
    }

    /// Портал, который задевает коробка игрока.
    fn touched_portal(&self, player: &Player) -> Option<Pos> {
        const DEFLATE: f64 = 1.0e-5;
        let (width, height) = player.size();
        let [x, y, z] = player.position;
        let low = block_of([
            x - width / 2.0 + DEFLATE,
            y + DEFLATE,
            z - width / 2.0 + DEFLATE,
        ]);
        let high = block_of([
            x + width / 2.0 - DEFLATE,
            y + height - DEFLATE,
            z + width / 2.0 - DEFLATE,
        ]);
        let data = &self.shared.world.blocks;
        (low.1..=high.1)
            .flat_map(|y| (low.2..=high.2).map(move |z| (y, z)))
            .flat_map(|(y, z)| (low.0..=high.0).map(move |x| (x, y, z)))
            .find(|&pos| placement::is_portal(data, self.block(pos)))
    }

    /// Раз в тик: кто из игроков уходит через портал.
    pub(super) fn portal_entries(&mut self) -> Vec<Journey> {
        let from = self.dimension.index();
        let mut entered = Vec::new();
        for (&id, player) in &self.players {
            if player.teleport.is_none() && !player.travelling {
                entered.push((id, self.touched_portal(player)));
            }
        }
        let mut journeys = Vec::new();
        for (id, touched) in entered {
            let journey = touched
                .filter(|_| self.players[&id].portal_cooldown == 0)
                .map(|entry| self.journey(id, from, entry));
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            // стоящий в портале после прибытия не уходит обратно, пока не выйдет из него
            player.portal_cooldown = if touched.is_some() && journey.is_none() {
                COOLDOWN
            } else {
                (player.portal_cooldown - 1).max(0)
            };
            if let Some(journey) = journey {
                player.travelling = true;
                journeys.push(journey);
            }
        }
        journeys
    }

    fn journey(&self, id: u64, from: usize, entry: Pos) -> Journey {
        let player = &self.players[&id];
        let data = &self.shared.world.blocks;
        let state = self.block(entry);
        let x_axis = placement::portal_x_axis(data, state);
        let inside = placement::rectangle(|p| self.block(p) == state, entry, x_axis);
        let to = placement::other_side(self.dimension);
        let scale = self.dimension.coordinate_scale / to.coordinate_scale;
        let [x, y, z] = player.position;
        let size = player.size();
        Journey {
            id,
            from,
            to: to.index(),
            target: block_of([x * scale, y, z * scale]),
            x_axis,
            offset: placement::relative(inside, x_axis, player.position, size),
            size,
            held: Vec::new(),
            found: None,
        }
    }

    /// Держит чанки, нужные для выхода; `true`, когда все они на месте.
    pub(super) fn prepare(&mut self, journey: &mut Journey) -> bool {
        if journey.held.is_empty() {
            journey.found = self.nearest_portal(journey.target);
            let (x, _, z) = journey.found.unwrap_or(journey.target);
            journey.held = around((x >> 4, z >> 4)).collect();
            for &pos in &journey.held {
                hold(&mut self.slots, &mut self.dirty, pos);
            }
        }
        journey
            .held
            .iter()
            .flat_map(|&p| around(p))
            .all(|p| self.slots.get(&p).is_some_and(|s| s.chunk.is_some()))
    }

    /// Ближайший известный портал в квадрате поиска.
    fn nearest_portal(&self, target: Pos) -> Option<Pos> {
        let radius = placement::search_radius(self.dimension);
        let square = |p: &Pos| {
            let d = |a: i32, b: i32| i64::from(a - b) * i64::from(a - b);
            d(p.0, target.0) + d(p.1, target.1) + d(p.2, target.2)
        };
        self.portals
            .iter()
            .filter(|p| (p.0 - target.0).abs() <= radius && (p.2 - target.2).abs() <= radius)
            .min_by_key(|p| (square(p), p.1))
            .copied()
    }

    /// Отпускает чанки, что держались ради перехода.
    pub(super) fn release(&mut self, journey: &mut Journey) {
        for pos in journey.held.drain(..) {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
    }

    /// Выход из портала: найденного или только что построенного. `None`, если стоит подождать
    /// еще (запись о портале устарела) или поставить портал негде.
    pub(super) fn exit(&mut self, journey: &mut Journey, service: &ChunkService) -> Option<Exit> {
        let shared = self.shared;
        let data = &shared.world.blocks;
        let (rectangle, x_axis) = if let Some(found) = journey.found {
            let state = self.block(found);
            if !placement::is_portal(data, state) {
                self.forget_portal(found);
                self.release(journey);
                return None;
            }
            let x_axis = placement::portal_x_axis(data, state);
            let rectangle = placement::rectangle(|p| self.block(p) == state, found, x_axis);
            (rectangle, x_axis)
        } else {
            (self.build_portal(journey, service)?, journey.x_axis)
        };
        Some(Exit {
            position: placement::arrival(rectangle, x_axis, journey.offset, journey.size),
            turn: if x_axis == journey.x_axis { 0.0 } else { 90.0 },
        })
    }

    fn build_portal(&mut self, journey: &Journey, service: &ChunkService) -> Option<Rectangle> {
        let shared = self.shared;
        let data = &shared.world.blocks;
        let dimension = self.dimension;
        // карты высот нужны по всему квадрату поиска, считаются один раз на чанк
        let heights: std::collections::HashMap<ChunkPos, [u16; 256]> = journey
            .held
            .iter()
            .flat_map(|&p| around(p))
            .filter_map(|p| {
                let chunk = self.slots.get(&p)?.chunk.as_ref()?;
                let heights = chunk
                    .full
                    .chunk
                    .surface_heights(Heightmap::MotionBlocking, data);
                Some((p, heights))
            })
            .collect();
        let height = |x: i32, z: i32| {
            let column = ((z & 15) << 4 | (x & 15)) as usize;
            let top = heights.get(&(x >> 4, z >> 4)).map_or(0, |h| h[column]);
            dimension.vert.min_y + i32::from(top)
        };
        let spot = placement::find_spot(
            data,
            dimension,
            |p| self.block(p),
            height,
            journey.target,
            journey.x_axis,
        )?;
        let (x, _, z) = spot.corner;
        let random = &mut self.random;
        let ((), edited) = service.edit((x >> 4, z >> 4), |view| {
            placement::build_portal(data, view, spot, random);
        })?;
        self.publish(edited);
        Some(Rectangle {
            corner: spot.corner,
            width: 2,
            height: 3,
        })
    }

    /// Забирает игрока из этого измерения.
    pub(super) fn take(&mut self, id: u64) -> Option<Player> {
        let player = self.players.remove(&id)?;
        for pos in player.tracker.tracked() {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        self.focus_changed = true;
        self.forget_player(id, &player);
        Some(player)
    }

    /// Принимает игрока из другого измерения (`ServerPlayer.teleport`).
    pub(super) fn receive(&mut self, id: u64, mut player: Player, exit: Exit) {
        let teleport = self.shared.teleport_id();
        player.position = exit.position;
        player.rotation.0 += exit.turn;
        player.teleport = Some(teleport);
        player.travelling = false;
        player.portal_cooldown = COOLDOWN;
        player.on_ground = false;
        player.tracker = Tracker::default();
        player.watchers = BTreeSet::new();
        player.sent = entities::Sent::new(player.position, player.skin_parts, player.main_hand);

        let out = &player.out;
        out.packet(play::respawn(&self.spawn_info(), 3));
        out.packet(play::change_difficulty(2, false));
        out.packet(play::entity_event(player.entity_id, 24));
        let (yaw, pitch) = player.rotation;
        out.packet(play::player_position(
            teleport,
            player.position,
            [0.0; 3],
            yaw,
            pitch,
            0,
        ));
        out.packet(play::player_abilities(CREATIVE_ABILITIES, 0.05, 0.1));
        self.send_level_info(&player);
        out.packet(play::container_set_content(0, &player.inventory));
        out.packet(play::set_held_slot(player.held as i32));
        let center = chunk_of(player.position);
        out.packet(play::set_chunk_cache_center(center.0, center.1));

        self.players.insert(id, player);
        self.focus_changed = true;
        self.update_view(id);
    }

    /// Переход сорвался: игрок остается здесь.
    pub(super) fn stay(&mut self, id: u64) {
        if let Some(player) = self.players.get_mut(&id) {
            player.travelling = false;
            player.portal_cooldown = COOLDOWN;
        }
    }

    pub(super) fn forget_portal(&mut self, pos: Pos) {
        if self.portals.remove(&pos) {
            self.changed_portals.insert((pos.0 >> 4, pos.2 >> 4));
        }
    }

    /// Следит за порталами по изменениям блоков.
    pub(super) fn note_block(&mut self, pos: Pos, state: StateId) {
        if placement::is_portal(&self.shared.world.blocks, state) {
            if self.portals.insert(pos) {
                self.changed_portals.insert((pos.0 >> 4, pos.2 >> 4));
            }
        } else {
            self.forget_portal(pos);
        }
    }

    /// Дописывает изменившиеся порталы в файлы мира.
    pub(super) fn save_portals(&mut self) {
        let Some(saved) = self.saved else {
            return;
        };
        let dir = saved.dir.poi_dir(self.dimension);
        match save_portals(&dir, &self.changed_portals, &self.portals) {
            Ok(()) => self.changed_portals.clear(),
            Err(e) => eprintln!("порталы не сохранены: {e}"),
        }
    }
}
