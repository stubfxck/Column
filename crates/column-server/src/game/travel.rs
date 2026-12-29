//! Переход через порталы Нижнего мира и Края (`Entity.handlePortal`): игрок входит в портал,
//! измерение назначения готовит чанки и выход, затем игрок переезжает туда со всем своим.

use std::collections::BTreeSet;

use column_protocol::clientbound::play;
use column_storage::{LIGHTNING_ROD, NETHER_PORTAL, save_points as write_points};
use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::Heightmap;
use column_worldgen::nbt::Tag;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::gateway::Traveller;
use super::grid::Placed;
use super::sleeping::Respawn;
use super::survival::{CREATIVE, SPECTATOR};
use super::{Game, Player, around, chunk_of, entities, hold, playerdata, survival, unhold};
use crate::placement::{self, Pos, Rectangle};
use crate::rules::Rule;
use crate::tracking::Tracker;

/// `getDimensionChangingDelay` игрока: столько тиков вне портала, прежде чем он снова сработает.
const COOLDOWN: i32 = 10;
const PORTAL_TRAVEL: i32 = 1032;
/// `ClientboundGameEventPacket.NO_RESPAWN_BLOCK_AVAILABLE`.
const NO_RESPAWN_BLOCK: u8 = 0;

/// Игрок на пути в другое измерение.
pub(super) struct Journey {
    pub id: u64,
    pub from: usize,
    pub to: usize,
    route: Route,
    /// Чанки измерения назначения, что держатся до перехода.
    held: Vec<ChunkPos>,
}

enum Route {
    Nether {
        /// Расчетная точка выхода в измерении назначения.
        target: Pos,
        /// Ось входного портала и место игрока в нем.
        x_axis: bool,
        offset: [f64; 3],
        size: (f64, f64),
        /// Найденный в измерении назначения портал.
        found: Option<Pos>,
    },
    /// Через портал Края на площадку в Краю.
    Platform,
    /// В свою точку возрождения или в точку появления мира.
    Home(Homeward),
}

#[derive(Clone, Copy)]
struct Homeward {
    reason: Reason,
    respawn: Option<Respawn>,
    /// Точки возрождения на месте не оказалось.
    missing: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Reason {
    Death,
    /// Конец титров.
    Credits,
    /// Выход из Края порталом.
    Portal,
}

/// Куда ставить прибывшего.
pub(super) struct Exit {
    position: [f64; 3],
    facing: Facing,
}

enum Facing {
    /// Повернуть взгляд на столько градусов: порталы Нижнего мира на разных осях.
    Turn(f32),
    /// Сменить только поворот по горизонтали.
    Yaw(f32),
    Set(f32, f32),
}

/// Что задела коробка игрока.
enum Touched {
    Nether(Pos),
    End,
    Gateway(Pos),
}

impl Journey {
    fn home(id: u64, from: usize, respawn: Option<Respawn>, reason: Reason) -> Self {
        Self {
            id,
            from,
            to: respawn.map_or(Dimension::OVERWORLD.index(), |r| r.dimension),
            route: Route::Home(Homeward {
                reason,
                respawn,
                missing: false,
            }),
            held: Vec::new(),
        }
    }

    /// Чанки отпущены: переход надо начать заново.
    pub(super) fn holds_nothing(&self) -> bool {
        self.held.is_empty()
    }
}

pub(super) fn block_of(position: [f64; 3]) -> Pos {
    let [x, y, z] = position.map(|v| v.floor() as i32);
    (x, y, z)
}

impl Game<'_> {
    /// Состояние блока в загруженном чанке; вне его и вне высоты воздух.
    pub(super) fn block(&self, (x, y, z): Pos) -> StateId {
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
    fn touched_portal(&self, player: &Player) -> Option<Touched> {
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
            .find_map(|pos| {
                let state = self.block(pos);
                if placement::is_portal(data, state) {
                    return Some(Touched::Nether(pos));
                }
                if placement::is_end_gateway(data, state) {
                    return Some(Touched::Gateway(pos));
                }
                // у портала Края действует только слой от 6 до 12 шестнадцатых клетки
                let floor = f64::from(pos.1);
                let inside = y + DEFLATE < floor + 0.75 && y + height - DEFLATE > floor + 0.375;
                (inside && placement::is_end_portal(data, state)).then_some(Touched::End)
            })
    }

    /// Копит время в портале Нижнего мира (`PortalProcessor`); `true`, когда его хватает.
    fn charge_portal(&mut self, id: u64, touched: Option<&Touched>) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !matches!(touched, Some(Touched::Nether(_))) {
            player.portal_time = (player.portal_time - 4).max(0);
            return false;
        }
        let immortal = matches!(player.game_mode, CREATIVE | SPECTATOR);
        let needed = self.shared.rules.get(if immortal {
            Rule::NetherPortalCreativeDelay
        } else {
            Rule::NetherPortalDefaultDelay
        });
        if player.portal_cooldown > 0 {
            return false;
        }
        player.portal_time += 1;
        player.portal_time > needed
    }

    /// Раз в тик: кто из игроков уходит через портал.
    pub(super) fn portal_entries(&mut self) -> Vec<Journey> {
        let from = self.dimension.index();
        let mut entered = Vec::new();
        for (&id, player) in &self.players {
            if player.teleport.is_none() && !player.travelling && !player.won && !player.lying() {
                // зритель блоки не задевает (`Entity.isAffectedByBlocks`)
                let touched = (player.game_mode != SPECTATOR)
                    .then(|| self.touched_portal(player))
                    .flatten();
                entered.push((id, touched));
            }
        }
        let allowed =
            self.shared.rules.on(Rule::AllowNetherPortals) || from == Dimension::NETHER.index();
        let mut journeys = Vec::new();
        for (id, touched) in entered {
            let charged = self.charge_portal(id, touched.as_ref());
            // первый выход из Края идет через титры, задержка портала ему не помеха
            let ending =
                matches!(touched, Some(Touched::End)) && self.dimension.id == Dimension::END.id;
            if ending && !self.players[&id].seen_credits {
                self.show_credits(id);
                continue;
            }
            if let Some(Touched::Gateway(gateway)) = touched {
                self.touch_gateway(id, gateway);
            }
            let journey = touched
                .as_ref()
                .filter(|touched| !matches!(touched, Touched::Gateway(_)))
                .filter(|_| self.players[&id].portal_cooldown == 0)
                .filter(|touched| match touched {
                    Touched::Nether(_) => charged && allowed,
                    Touched::End => true,
                    Touched::Gateway(_) => false,
                })
                .map(|touched| match *touched {
                    Touched::Nether(entry) => self.journey(id, from, entry),
                    _ => self.end_journey(id, from),
                });
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            // стоящий в портале после прибытия не уходит обратно, пока не выйдет из него
            let settled = touched.is_some() && journey.is_none() && player.portal_cooldown > 0;
            player.portal_cooldown = if settled {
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

    /// Игрок задел врата Края (`EndGatewayBlock.entityInside`).
    fn touch_gateway(&mut self, id: u64, gateway: Pos) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let cooled = player.portal_cooldown == 0;
        if !player.vitals.alive() || player.riding.is_some() || self.crossing(id) {
            return;
        }
        if self.wake_gateway(gateway) && cooled {
            if let Some(player) = self.players.get_mut(&id) {
                player.portal_cooldown = COOLDOWN;
            }
            self.cross_gateway(Traveller::Player(id), gateway);
        }
    }

    fn journey(&self, id: u64, from: usize, entry: Pos) -> Journey {
        let player = &self.players[&id];
        self.passage(id, from, entry, player.position, player.size())
    }

    fn passage(
        &self,
        id: u64,
        from: usize,
        entry: Pos,
        position: [f64; 3],
        size: (f64, f64),
    ) -> Journey {
        let data = &self.shared.world.blocks;
        let state = self.block(entry);
        let x_axis = placement::portal_x_axis(data, state);
        let inside = placement::rectangle(|p| self.block(p) == state, entry, x_axis);
        let to = placement::other_side(self.dimension);
        let scale = self.dimension.coordinate_scale / to.coordinate_scale;
        let [x, y, z] = position;
        Journey {
            id,
            from,
            to: to.index(),
            route: Route::Nether {
                target: block_of([x * scale, y, z * scale]),
                x_axis,
                offset: placement::relative(inside, x_axis, position, size),
                size,
                found: None,
            },
            held: Vec::new(),
        }
    }

    fn end_journey(&self, id: u64, from: usize) -> Journey {
        if self.dimension.id == Dimension::END.id {
            let respawn = self.players.get(&id).and_then(|p| p.respawn);
            return Journey::home(id, from, respawn, Reason::Portal);
        }
        Journey {
            id,
            from,
            to: Dimension::END.index(),
            route: Route::Platform,
            held: Vec::new(),
        }
    }

    /// Возрождение после смерти или конца титров: переход в свою точку или в точку появления.
    pub(super) fn go_home(&mut self, id: u64) -> Option<Journey> {
        let from = self.dimension.index();
        let player = self.players.get_mut(&id).filter(|p| !p.travelling)?;
        player.travelling = true;
        let reason = if player.vitals.alive() {
            Reason::Credits
        } else {
            Reason::Death
        };
        Some(Journey::home(id, from, player.respawn, reason))
    }

    /// `ServerPlayer.showEndCredits`: игрок пропадает из мира, пока клиент показывает титры.
    fn show_credits(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.won = true;
        player.seen_credits = true;
        player.out.packet(play::game_event(play::WIN_GAME, 0.0));
        for pos in std::mem::take(&mut player.tracker).held() {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        let watchers = std::mem::take(&mut player.watchers);
        let entity = play::remove_entities(&[player.entity_id]);
        self.focus_changed = true;
        for (&other, seen) in &mut self.players {
            if watchers.contains(&other) {
                seen.out.packet(entity.clone());
            }
            seen.watchers.remove(&id);
        }
    }

    /// Держит чанки, нужные для выхода; `true`, когда все они на месте.
    pub(super) fn prepare(&mut self, journey: &mut Journey) -> bool {
        if journey.held.is_empty() {
            let (x, _, z) = match &mut journey.route {
                Route::Nether { target, found, .. } => {
                    *found = self.nearest_portal(*target);
                    found.unwrap_or(*target)
                }
                Route::Platform => placement::PLATFORM,
                Route::Home(home) => home.respawn.map_or_else(|| self.spawn_block(), |r| r.pos),
            };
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
        let (target, entry_axis, offset, size, found) = match journey.route {
            Route::Nether {
                target,
                x_axis,
                offset,
                size,
                found,
            } => (target, x_axis, offset, size, found),
            Route::Platform => return self.platform(service),
            Route::Home(home) => return self.home_exit(journey, home, service),
        };
        // пока чанки грузились, выход мог построить тот, кто шел рядом
        let found = found.or_else(|| self.nearest_portal(target));
        let (rectangle, x_axis) = if let Some(found) = found {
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
            let built = self.build_portal(&journey.held, target, entry_axis, service)?;
            (built, entry_axis)
        };
        Some(Exit {
            position: placement::arrival(rectangle, x_axis, offset, size),
            facing: Facing::Turn(if x_axis == entry_axis { 0.0 } else { 90.0 }),
        })
    }

    /// Обсидиановая площадка заново и место на ней.
    fn platform(&mut self, service: &ChunkService) -> Option<Exit> {
        let data = &self.shared.world.blocks;
        let (x, y, z) = placement::PLATFORM;
        let random = &mut self.random;
        let ((), edited) = service.edit((x >> 4, z >> 4), |view| {
            placement::end_platform(data, view, placement::PLATFORM, random);
        })?;
        self.publish(edited);
        Some(Exit {
            position: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            facing: Facing::Yaw(90.0),
        })
    }

    fn build_portal(
        &mut self,
        held: &[ChunkPos],
        target: Pos,
        x_axis: bool,
        service: &ChunkService,
    ) -> Option<Rectangle> {
        let shared = self.shared;
        let data = &shared.world.blocks;
        let dimension = self.dimension;
        // карты высот нужны по всему квадрату поиска, считаются один раз на чанк
        let heights: std::collections::HashMap<ChunkPos, [u16; 256]> = held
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
        let spot =
            placement::find_spot(data, dimension, |p| self.block(p), height, target, x_axis)?;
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
        self.drop_window(id);
        self.leave_fight(id);
        self.leave_withers(id);
        let mut player = self.players.remove(&id)?;
        player.riding = None;
        for pos in player.tracker.held() {
            unhold(&mut self.slots, &mut self.dirty, pos);
        }
        self.focus_changed = true;
        self.forget_player(id, &player);
        Some(player)
    }

    fn home_exit(
        &mut self,
        journey: &mut Journey,
        home: Homeward,
        service: &ChunkService,
    ) -> Option<Exit> {
        if let Some(respawn) = home.respawn {
            let found = self.find_respawn(respawn, home.reason == Reason::Death, service);
            let Some((position, (yaw, pitch))) = found else {
                // своей точки больше нет: в обычное место появления
                self.release(journey);
                journey.to = Dimension::OVERWORLD.index();
                journey.route = Route::Home(Homeward {
                    respawn: None,
                    missing: true,
                    ..home
                });
                return None;
            };
            return Some(Exit {
                position,
                facing: Facing::Set(yaw, pitch),
            });
        }
        let (yaw, pitch) = self.spawn_angle;
        Some(Exit {
            position: self.spawn,
            facing: Facing::Set(yaw, pitch),
        })
    }

    /// Ставит прибывшего на выходе из перехода.
    pub(super) fn arrive_from(&mut self, journey: &Journey, player: Player, exit: Exit) {
        match journey.route {
            Route::Home(home) if home.reason != Reason::Portal => {
                self.homecoming(journey.id, player, exit, home);
            }
            Route::Home(home) => {
                if home.missing {
                    let event = play::game_event(NO_RESPAWN_BLOCK, 0.0);
                    player.out.packet(event);
                }
                self.receive_from_portal(journey.id, player, exit);
            }
            _ => self.receive_from_portal(journey.id, player, exit),
        }
    }

    /// Принимает игрока из другого измерения (`ServerPlayer.teleport`).
    pub(super) fn receive(&mut self, id: u64, player: Player, exit: Exit) {
        // `KEEP_ALL_DATA`: смена измерения без смерти
        self.settle_in(id, player, exit, 3);
    }

    /// Переход через портал: после него прибывший слышит свой портал.
    pub(super) fn receive_from_portal(&mut self, id: u64, player: Player, exit: Exit) {
        self.receive(id, player, exit);
        if let Some(player) = self.players.get(&id) {
            player
                .out
                .packet(play::level_event(PORTAL_TRAVEL, (0, 0, 0), 0));
        }
    }

    /// Конец титров или возрождение после смерти (`PlayerList.respawn`).
    fn homecoming(&mut self, id: u64, mut player: Player, exit: Exit, home: Homeward) {
        // после смерти все начинается заново, после титров сохраняются свойства
        let keep = u8::from(player.vitals.alive());
        if !player.vitals.alive() {
            player.vitals = Default::default();
            playerdata::forget_on_death(&mut player);
            if !self.shared.rules.on(Rule::KeepInventory) && player.game_mode != SPECTATOR {
                player.xp.forget();
            }
        }
        player.won = false;
        if home.missing {
            player.respawn = None;
            player.out.packet(play::game_event(NO_RESPAWN_BLOCK, 0.0));
        }
        let respawn = player.respawn.filter(|_| home.reason == Reason::Death);
        // `KEEP_ATTRIBUTE_MODIFIERS`
        self.settle_in(id, player, exit, keep);
        if let Some(respawn) = respawn {
            self.hear_anchor(id, respawn.pos);
        }
    }

    fn settle_in(&mut self, id: u64, mut player: Player, exit: Exit, keep: u8) {
        let teleport = self.shared.teleport_id();
        player.position = exit.position;
        match exit.facing {
            Facing::Turn(turn) => player.rotation.0 += turn,
            Facing::Yaw(yaw) => player.rotation.0 = yaw,
            Facing::Set(yaw, pitch) => player.rotation = (yaw, pitch),
        }
        player.teleport = Some(teleport);
        player.travelling = false;
        // клиент после возрождения и смены измерения забывает полоску опыта
        player.xp.sent = None;
        player.portal_cooldown = COOLDOWN;
        player.on_ground = false;
        player.vitals.fall = 0.0;
        player.vitals.forget_sent();
        player.tracker = Tracker::default();
        player.watchers = BTreeSet::new();
        player.sent = entities::Sent::new(player.position, player.skin_parts, player.main_hand);

        let out = &player.out;
        out.packet(play::respawn(&self.spawn_info(player.game_mode, player.death), keep));
        let difficulty = self.shared.difficulty();
        out.packet(play::change_difficulty(i32::from(difficulty), false));
        let level = self.permission(player.uuid);
        out.packet(play::entity_event(player.entity_id, 24 + level));
        let (yaw, pitch) = player.rotation;
        out.packet(play::player_position(
            teleport,
            player.position,
            [0.0; 3],
            yaw,
            pitch,
            0,
        ));
        let abilities = survival::abilities(player.game_mode, player.flying);
        out.packet(play::player_abilities(abilities, 0.05, 0.1));
        self.send_level_info(&player);
        out.packet(play::set_held_slot(player.held as i32));
        let center = chunk_of(player.position);
        out.packet(play::set_chunk_cache_center(center.0, center.1));

        self.players.insert(id, player);
        self.send_inventory(id);
        self.resend_effects(id);
        self.focus_changed = true;
        self.update_view(id);
    }

    /// Переносит сюда игрока из другого измерения командой: задержка портала у него прежняя.
    pub(super) fn arrive(
        &mut self,
        id: u64,
        mut player: Player,
        position: [f64; 3],
        rotation: (f32, f32),
    ) {
        let cooldown = player.portal_cooldown;
        player.rotation = rotation;
        self.receive(
            id,
            player,
            Exit {
                position,
                facing: Facing::Turn(0.0),
            },
        );
        if let Some(player) = self.players.get_mut(&id) {
            player.portal_cooldown = cooldown;
        }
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
        let kind = placement::kind(&self.shared.world.blocks, state);
        // черепа же считаются, только когда их ставят руками или раздатчиком
        if super::construct::pumpkin(self.shared.world.blocks.reg.name(state)) {
            self.constructs.push(pos);
        }
        let hopper = kind == "hopper";
        let rod = matches!(kind, "lightning_rod" | "weathering_lightning_rod");
        self.note_hopper(pos, hopper);
        self.note_hive(pos, kind == "beehive");
        match kind {
            "beacon" => drop(self.beacons.entry(pos).or_default()),
            "conduit" => drop(self.conduits.entry(pos).or_default()),
            "vault" => self.watch_vault(pos),
            "trial_spawner" => self.watch_trial(pos),
            _ => {}
        }
        let moved = if rod {
            self.rods.insert(pos)
        } else {
            self.rods.remove(&pos)
        };
        if moved {
            self.changed_rods.insert((pos.0 >> 4, pos.2 >> 4));
        }
        if placement::is_portal(&self.shared.world.blocks, state) {
            if self.portals.insert(pos) {
                self.changed_portals.insert((pos.0 >> 4, pos.2 >> 4));
            }
        } else {
            self.forget_portal(pos);
        }
    }

    /// Дописывает изменившиеся порталы и громоотводы в файлы мира.
    pub(super) fn save_points(&mut self) {
        let Some(saved) = self.saved else {
            return;
        };
        let dir = saved.dir.poi_dir(self.dimension);
        match write_points(&dir, &self.changed_portals, NETHER_PORTAL, &self.portals) {
            Ok(()) => self.changed_portals.clear(),
            Err(e) => eprintln!("порталы не сохранены: {e}"),
        }
        match write_points(&dir, &self.changed_rods, LIGHTNING_ROD, &self.rods) {
            Ok(()) => self.changed_rods.clear(),
            Err(e) => eprintln!("громоотводы не сохранены: {e}"),
        }
    }
}

/// Сколько тиков прибывшая сущность, не выходя из портала, не уходит обратно.
const SETTLED: i32 = 300;

/// Вещь, существо или сфера опыта на пути через портал Нижнего мира.
pub(super) struct Shipment {
    pub journey: Journey,
    pub record: Tag,
}

impl Game<'_> {
    /// Забирает тех, кроме игроков, кто вошел в портал. Им ждать в портале не нужно.
    pub(super) fn portal_cargo(&mut self) -> Vec<Shipment> {
        let from = self.dimension.index();
        let allowed = from == Dimension::NETHER.index()
            || from == Dimension::OVERWORLD.index()
                && self.shared.rules.on(Rule::AllowNetherPortals);
        if !allowed {
            return Vec::new();
        }
        let data = &self.shared.world.blocks;
        let inside =
            |position: [f64; 3]| placement::is_portal(data, self.block(block_of(position)));
        let mut touching: Vec<(i32, [f64; 3], (f64, f64))> = Vec::new();
        for (&id, item) in self.drops.iter() {
            if inside(item.position()) {
                touching.push((id, item.position(), (0.25, 0.25)));
            }
        }
        for (&id, orb) in self.orbs.iter() {
            if inside(orb.position()) {
                touching.push((id, orb.position(), (0.5, 0.5)));
            }
        }
        for (&id, mob) in self.mobs.iter() {
            if mob.travels() && inside(mob.position()) {
                let kind = self.shared.kinds.get(mob.kind);
                touching.push((id, mob.position(), (kind.width, kind.height)));
            }
        }
        self.settled.retain(|_, wait| {
            *wait -= 1;
            *wait > 0
        });
        let mut shipments = Vec::new();
        for (id, position, size) in touching {
            if let Some(wait) = self.settled.get_mut(&id) {
                *wait = SETTLED;
                continue;
            }
            let journey = self.passage(0, from, block_of(position), position, size);
            let record = if let Some(item) = self.drops.remove(&id) {
                self.forget_drop(id, &item);
                item.save(&self.shared.item_table)
            } else if let Some(orb) = self.orbs.remove(&id) {
                self.forget_orb(id, &orb);
                orb.save()
            } else if let Some(mob) = self.take_mob(id) {
                let kind = self.shared.kinds.get(mob.kind);
                mob.save(kind, self.shared, self.dimension.id)
            } else {
                continue;
            };
            shipments.push(Shipment { journey, record });
        }
        shipments
    }

    /// Ставит прибывшего у выхода.
    pub(super) fn unship(&mut self, mut record: Tag, exit: &Exit) {
        if let Tag::Compound(fields) = &mut record {
            for (name, value) in fields {
                if name == "Pos" {
                    *value = Tag::List(exit.position.map(Tag::Double).to_vec());
                }
            }
        }
        let before = [self.drops.newest(), self.orbs.newest(), self.mobs.newest()];
        if !self.raise(&record) {
            return;
        }
        let after = [self.drops.newest(), self.orbs.newest(), self.mobs.newest()];
        for (old, new) in before.into_iter().zip(after) {
            if let Some(id) = new.filter(|_| new != old) {
                self.settled.insert(id, SETTLED);
            }
        }
    }
}
