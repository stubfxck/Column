//! Врата Края (`TheEndGatewayBlockEntity`): игрока и брошенный жемчуг переносят на дальние
//! острова и обратно. Выход ищется при первом переходе и запоминается в блок-сущности врат.

use std::collections::BTreeMap;
use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, Heightmap};
use column_worldgen::nbt::Tag;
use column_worldgen::random::LegacyRandom;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::projectiles::Shot;
use super::{Game, around, hold, unhold};
use crate::placement::{self, Pos};

/// Столько тиков врата отдыхают после перехода.
const COOLDOWN: i64 = 40;
/// Дальше от середины стоят только врата обратно, их выход известен заранее.
const OUTER: f64 = 512.0;
/// Столько тиков держится чанк выхода после перехода (`TicketType.PORTAL`).
const PORTAL_TICKET: i64 = 300;
/// Точка появления в Краю.
const RETURN: Pos = (100, 50, 0);
/// На таком расстоянии по лучу от середины через врата ищется остров.
const REACH: f64 = 1024.0;
const STEPS: i32 = 16;
/// Ниже этой высоты камень Края за место для выхода не считается.
const FLOOR: i32 = 30;

/// Кто переходит.
pub(super) enum Traveller {
    Player(u64),
    /// Брошенный жемчуг: пока ищется выход, его нет среди летящих.
    Pearl(i32, Box<Shot>),
}

struct Crossing {
    who: Traveller,
    gateway: Pos,
    /// Чанки, что держатся, пока ищется выход.
    held: Vec<ChunkPos>,
}

#[derive(Default)]
pub(super) struct Gateways {
    /// До какого тика отдыхают.
    resting: BTreeMap<Pos, i64>,
    crossings: Vec<Crossing>,
    /// Чанки выходов, что еще держатся, и до какого тика.
    kept: Vec<(i64, ChunkPos)>,
}

/// Чем кончился поиск выхода.
enum Search {
    /// Чанки еще готовятся.
    Wait,
    Nowhere,
    Found(Pos),
}

fn full(data: &BlockData, state: StateId, pos: Pos) -> bool {
    *data.collision.boxes(state, pos) == [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
}

fn chunk_at(pos: Pos) -> ChunkPos {
    (pos.0 >> 4, pos.2 >> 4)
}

/// Записанный в блок-сущности выход и точный ли он.
fn exit_of(record: Option<&Tag>) -> Option<(Pos, bool)> {
    let record = record?;
    let at = match record.get("exit_portal") {
        Some(Tag::IntArray(at)) if at.len() == 3 => (at[0], at[1], at[2]),
        _ => return None,
    };
    let exact = record
        .get("ExactTeleport")
        .and_then(Tag::as_int)
        .is_some_and(|v| v != 0);
    Some((at, exact))
}

fn record(exit: Pos, exact: bool) -> Tag {
    let mut fields = vec![
        ("Age".to_string(), Tag::Long(200)),
        (
            "exit_portal".to_string(),
            Tag::IntArray(vec![exit.0, exit.1, exit.2]),
        ),
    ];
    if exact {
        fields.push(("ExactTeleport".to_string(), Tag::Byte(1)));
    }
    Tag::Compound(fields)
}

/// Что клиент получает с чанком: старые врата без луча появления.
pub(crate) fn shown(record: Option<&Tag>) -> Tag {
    let mut fields = vec![("Age".to_string(), Tag::Long(200))];
    for name in ["exit_portal", "ExactTeleport"] {
        if let Some(value) = record.and_then(|r| r.get(name)) {
            fields.push((name.to_string(), value.clone()));
        }
    }
    Tag::Compound(fields)
}

impl Game<'_> {
    /// Кто-то задел врата. Отдыхающие не берут; остальные с этого тика отдыхают.
    pub(super) fn wake_gateway(&mut self, gateway: Pos) -> bool {
        let now = self.game_time;
        self.gateways.resting.retain(|_, &mut until| until > now);
        if self.gateways.resting.contains_key(&gateway) {
            return false;
        }
        self.gateways.resting.insert(gateway, now + COOLDOWN);
        if let Ok(block) = self.shared.registries.id("block", "minecraft:end_gateway") {
            let event = play::block_event(gateway, 1, 0, block);
            self.send_to_viewers(chunk_at(gateway), &event, None);
        }
        true
    }

    /// Перенос начинается: выход может понадобиться искать несколько тиков.
    pub(super) fn cross_gateway(&mut self, who: Traveller, gateway: Pos) {
        self.gateways.crossings.push(Crossing {
            who,
            gateway,
            held: Vec::new(),
        });
    }

    /// Уже переходит.
    pub(super) fn crossing(&self, id: u64) -> bool {
        let mut crossings = self.gateways.crossings.iter();
        crossings.any(|c| matches!(c.who, Traveller::Player(other) if other == id))
    }

    pub(super) fn tick_gateways(&mut self, service: &ChunkService) {
        let now = self.game_time;
        let (slots, dirty) = (&mut self.slots, &mut self.dirty);
        self.gateways.kept.retain(|&(until, pos)| {
            let stays = until > now;
            if !stays {
                unhold(slots, dirty, pos);
            }
            stays
        });
        if self.gateways.crossings.is_empty() {
            return;
        }
        for mut crossing in std::mem::take(&mut self.gateways.crossings) {
            let gone = match crossing.who {
                Traveller::Player(id) => !self.players.contains_key(&id),
                Traveller::Pearl(..) => false,
            };
            let search = if gone {
                Search::Nowhere
            } else {
                self.gateway_exit(crossing.gateway, &mut crossing.held, service)
            };
            match search {
                Search::Wait => {
                    self.gateways.crossings.push(crossing);
                    continue;
                }
                Search::Found(exit) => {
                    // выход остается загруженным, чтобы жемчуг мог долететь
                    let pos = chunk_at(exit);
                    hold(&mut self.slots, &mut self.dirty, pos);
                    self.gateways.kept.push((now + PORTAL_TICKET, pos));
                    let position = [
                        f64::from(exit.0) + 0.5,
                        f64::from(exit.1),
                        f64::from(exit.2) + 0.5,
                    ];
                    match crossing.who {
                        Traveller::Player(id) => self.carry_through(id, position),
                        Traveller::Pearl(id, shot) => self.arrive_shot(id, *shot, position),
                    }
                }
                Search::Nowhere => {}
            }
            for pos in crossing.held {
                unhold(&mut self.slots, &mut self.dirty, pos);
            }
        }
    }

    /// Переносит игрока, оставляя ему взгляд и скорость (`Relative.DELTA` и `ROTATION`).
    fn carry_through(&mut self, id: u64, position: [f64; 3]) {
        const RELATIVE: i32 = 0b1_1111_1000;
        let teleport = self.shared.teleport_id();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.position = position;
        player.combat.halt();
        player.teleport = Some(teleport);
        player.out.packet(play::player_position(
            teleport, position, [0.0; 3], 0.0, 0.0, RELATIVE,
        ));
        self.update_view(id);
    }

    /// Держит чанки, пока ищется выход; `true`, когда все они и соседи на месте: без соседей
    /// чанк не правится, а их блоки читались бы воздухом.
    fn need(&mut self, held: &mut Vec<ChunkPos>, wanted: &[ChunkPos]) -> bool {
        for &pos in wanted {
            if !held.contains(&pos) {
                held.push(pos);
                hold(&mut self.slots, &mut self.dirty, pos);
            }
        }
        wanted
            .iter()
            .flat_map(|&p| around(p))
            .all(|p| self.slots.get(&p).is_some_and(|s| s.chunk.is_some()))
    }

    fn gateway_record(&self, pos: Pos, service: &ChunkService) -> Option<Option<Arc<Tag>>> {
        let found = service.edit(chunk_at(pos), |view| view.block_entity(pos));
        found.map(|(record, _)| record)
    }

    fn keep_gateway(&mut self, pos: Pos, exit: Pos, exact: bool, service: &ChunkService) {
        let nbt = Arc::new(record(exit, exact));
        let result = service.edit(chunk_at(pos), |view| view.set_block_entity(pos, nbt));
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// `getPortalPosition`: куда выносят врата.
    fn gateway_exit(
        &mut self,
        gateway: Pos,
        held: &mut Vec<ChunkPos>,
        service: &ChunkService,
    ) -> Search {
        if !self.need(held, &[chunk_at(gateway)]) {
            return Search::Wait;
        }
        let Some(stored) = self.gateway_record(gateway, service) else {
            return Search::Wait;
        };
        let known = match exit_of(stored.as_deref()) {
            Some(known) => known,
            None if self.dimension.id != Dimension::END.id => return Search::Nowhere,
            None if f64::from(gateway.0).hypot(f64::from(gateway.2)) > OUTER => {
                self.keep_gateway(gateway, RETURN, true, service);
                (RETURN, true)
            }
            None => match self.make_exit(gateway, held, service) {
                Search::Found(exit) => {
                    self.keep_gateway(gateway, exit, false, service);
                    (exit, false)
                }
                other => return other,
            },
        };
        let (exit, exact) = known;
        if exact {
            return Search::Found(exit);
        }
        if !self.need(held, &[chunk_at(exit)]) {
            return Search::Wait;
        }
        // `findExitPosition`: над самым высоким полным блоком рядом
        let around = (exit.0, exit.1 + 2, exit.2);
        let top = self.tallest_block(around, 5, false);
        Search::Found((top.0, top.1 + 1, top.2))
    }

    /// Ищет остров за вратами, при нужде создает его, и ставит там врата обратно.
    fn make_exit(
        &mut self,
        gateway: Pos,
        held: &mut Vec<ChunkPos>,
        service: &ChunkService,
    ) -> Search {
        let length = f64::from(gateway.0).hypot(f64::from(gateway.2));
        let (dx, dz) = if length < 1.0e-4 {
            (0.0, 0.0)
        } else {
            (f64::from(gateway.0) / length, f64::from(gateway.2) / length)
        };
        let chunk = |(x, z): (f64, f64)| ((x / 16.0).floor() as i32, (z / 16.0).floor() as i32);
        // вся полоса, по которой может пройти поиск
        let mut line = Vec::new();
        for k in -STEPS..=STEPS {
            let far = REACH + f64::from(k) * 16.0;
            let pos = chunk((dx * far, dz * far));
            if !line.contains(&pos) {
                line.push(pos);
            }
        }
        if !self.need(held, &line) {
            return Search::Wait;
        }
        let empty = |game: &Self, at: (f64, f64)| {
            let slot = game.slots.get(&chunk(at));
            slot.and_then(|s| s.chunk.as_ref())
                .is_none_or(|c| c.full.chunk.blank())
        };
        let mut at = (dx * REACH, dz * REACH);
        let mut left = STEPS;
        while !empty(self, at) && left > 0 {
            left -= 1;
            at = (at.0 - dx * 16.0, at.1 - dz * 16.0);
        }
        left = STEPS;
        while empty(self, at) && left > 0 {
            left -= 1;
            at = (at.0 + dx * 16.0, at.1 + dz * 16.0);
        }
        let end = chunk(at);
        if !self.need(held, &[end]) {
            return Search::Wait;
        }
        let spot = match self.end_stone_spot(end) {
            Some(spot) => spot,
            None => {
                let spot = ((at.0 + 0.5).floor() as i32, 75, (at.1 + 0.5).floor() as i32);
                if !self.need(held, &[chunk_at(spot)]) {
                    return Search::Wait;
                }
                if !self.raise_island(spot, service) {
                    return Search::Wait;
                }
                spot
            }
        };
        if !self.need(held, &[chunk_at(spot)]) {
            return Search::Wait;
        }
        let top = self.tallest_block(spot, 16, true);
        let exit = (top.0, top.1 + 10, top.2);
        if !self.need(held, &[chunk_at(exit)]) {
            return Search::Wait;
        }
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let nbt = Arc::new(record(gateway, false));
        let result = service.edit(chunk_at(exit), |view| {
            placement::gateway(data, view, exit, random);
            view.set_block_entity(exit, nbt);
        });
        let Some(((), edited)) = result else {
            return Search::Wait;
        };
        self.publish(edited);
        Search::Found(exit)
    }

    /// Остров под выход (`EndIslandFeature`) с генератором от места.
    fn raise_island(&mut self, origin: Pos, service: &ChunkService) -> bool {
        // `BlockPos.asLong`
        let (x, y, z) = (
            i64::from(origin.0),
            i64::from(origin.1),
            i64::from(origin.2),
        );
        let packed = (x & 0x3FF_FFFF) << 38 | (z & 0x3FF_FFFF) << 12 | (y & 0xFFF);
        let data = &self.shared.world.blocks;
        let mut random = LegacyRandom::new(packed);
        let result = service.edit(chunk_at(origin), |view| {
            placement::end_island(data, view, origin, &mut random);
        });
        let Some(((), edited)) = result else {
            return false;
        };
        self.publish(edited);
        true
    }

    /// `findValidSpawnInChunk`: ближайший к середине камень Края с двумя неполными клетками над
    /// ним. Колонки идут от ближней, и перебор кончается, как только ближе уже не будет.
    fn end_stone_spot(&self, (cx, cz): ChunkPos) -> Option<Pos> {
        let data = &self.shared.world.blocks;
        let cached = self.slots.get(&(cx, cz))?.chunk.as_ref()?;
        let chunk = &cached.full.chunk;
        if chunk.blank() {
            return None;
        }
        let stone = data.reg.default_state("minecraft:end_stone")?;
        let flat = |x: i32, z: i32| {
            let (fx, fz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
            fx * fx + fz * fz
        };
        let mut columns: Vec<(i32, i32)> = (0..256)
            .map(|i| (cx * 16 + (i & 15), cz * 16 + (i >> 4)))
            .collect();
        columns.sort_by(|a, b| flat(a.0, a.1).total_cmp(&flat(b.0, b.1)));
        let floor = f64::from(FLOOR) + 0.5;
        let mut best: Option<(f64, i32, i32, i32)> = None;
        let min_y = self.dimension.vert.min_y;
        for (x, z) in columns {
            if best.is_some_and(|b| flat(x, z) + floor * floor > b.0) {
                break;
            }
            let top = chunk.top(Heightmap::WorldSurface, x & 15, z & 15, data, min_y);
            let found = (FLOOR..top).find(|&y| {
                self.block((x, y, z)) == stone
                    && [1, 2].iter().all(|&up| {
                        let above = (x, y + up, z);
                        !full(data, self.block(above), above)
                    })
            });
            let Some(y) = found else {
                continue;
            };
            let fy = f64::from(y) + 0.5;
            let candidate = (flat(x, z) + fy * fy, z, y, x);
            // равные берутся в порядке обхода клеток: по x, затем y, затем z
            let better = best.is_none_or(|b| {
                candidate.0 < b.0 || candidate.0 == b.0 && (z, y, x) < (b.1, b.2, b.3)
            });
            if better {
                best = Some(candidate);
            }
        }
        best.map(|(_, z, y, x)| (x, y, z))
    }

    /// `findTallestBlock`: самый высокий полный блок в квадрате; без него сама середина.
    fn tallest_block(&self, around: Pos, reach: i32, bedrock_too: bool) -> Pos {
        let data = &self.shared.world.blocks;
        let min_y = self.dimension.vert.min_y;
        let bedrock = data.reg.default_state("minecraft:bedrock");
        let mut tallest: Option<Pos> = None;
        for xd in -reach..=reach {
            for zd in -reach..=reach {
                if xd == 0 && zd == 0 && !bedrock_too {
                    continue;
                }
                let (x, z) = (around.0 + xd, around.2 + zd);
                let top = self
                    .slots
                    .get(&(x >> 4, z >> 4))
                    .and_then(|s| s.chunk.as_ref())
                    .map_or(min_y, |c| {
                        let map = Heightmap::WorldSurface;
                        c.full.chunk.top(map, x & 15, z & 15, data, min_y)
                    });
                let floor = tallest.map_or(min_y, |t| t.1);
                let found = (floor + 1..top).rev().find(|&y| {
                    let state = self.block((x, y, z));
                    full(data, state, (x, y, z)) && (bedrock_too || Some(state) != bedrock)
                });
                if let Some(y) = found {
                    tallest = Some((x, y, z));
                }
            }
        }
        tallest.unwrap_or(around)
    }

    /// Врата в клетке пути, если они там есть.
    pub(super) fn gateway_on_path(&self, from: [f64; 3], to: [f64; 3]) -> Option<Pos> {
        let data = &self.shared.world.blocks;
        placement::ray::passes(from, to, |pos| {
            placement::is_end_gateway(data, self.block(pos))
        })
    }
}
