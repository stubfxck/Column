//! Молнии (`ServerLevel.tickThunder` и `LightningBolt`): выбор цели, вспышки, огонь и удар по
//! тем, кто рядом. Лошади-ловушки не появляются: верхом сервер пока не умеет.

use std::collections::BTreeSet;

use column_protocol::clientbound::play;
use column_worldgen::features::level::{BlockView, Heightmap};
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::health::Cause;
use super::mobs::Blow;
use super::survival::SPECTATOR;
use super::{Game, chunk_of};
use crate::advancements::{Event, Subject};
use crate::placement::{self, Pos};

const DAMAGE: f32 = 5.0;
/// Дальность, на которой громоотвод перехватывает удар.
const ROD_RANGE: i64 = 128;

pub(super) struct Bolt {
    position: [f64; 3],
    life: i32,
    flashes: i32,
    /// Только вид и гром: никого не задевает и не поджигает.
    visual: bool,
    watchers: BTreeSet<u64>,
    /// Игрок, чей трезубец ее вызвал.
    pub(super) cause: Option<u64>,
    /// Кого задела и сколько огней оставила: по этому судят достижения.
    struck: BTreeSet<i32>,
    fires: u32,
}

impl Game<'_> {
    /// Гроза в тикающих чанках: каждый раз в сто тысяч тиков в нем бьет молния.
    pub(super) fn thunder(&mut self, chunks: &[ChunkPos], service: &ChunkService) {
        let (rain, thunder) = self.weather.levels();
        if rain <= 0.2 || thunder <= 0.9 {
            return;
        }
        for &(cx, cz) in chunks {
            if self.random.next_int_bounded(100_000) != 0 {
                continue;
            }
            let x = cx * 16 + self.random.next_int_bounded(16);
            let z = cz * 16 + self.random.next_int_bounded(16);
            let (tx, ty, tz) = self.lightning_target(x, z);
            let pelted = service.edit((tx >> 4, tz >> 4), |view| view.rain_at(tx, ty, tz));
            if pelted.is_some_and(|(rained, _)| rained) {
                let at = [f64::from(tx) + 0.5, f64::from(ty), f64::from(tz) + 0.5];
                self.strike_lightning(at, false);
            }
        }
    }

    /// Первое свободное место над верхним блоком колонки, если ее чанк загружен.
    pub(super) fn column_top(&self, map: Heightmap, x: i32, z: i32) -> Option<i32> {
        let chunk = self.slots.get(&(x >> 4, z >> 4))?.chunk.as_ref()?;
        let data = &self.shared.world.blocks;
        let min_y = self.dimension.vert.min_y;
        Some(chunk.full.chunk.top(map, x, z, data, min_y))
    }

    /// `findLightningTargetAround`: громоотвод рядом, потом живые под небом, потом поверхность.
    fn lightning_target(&mut self, x: i32, z: i32) -> Pos {
        let floor = self.dimension.vert.min_y;
        let top = self
            .column_top(Heightmap::MotionBlocking, x, z)
            .unwrap_or(floor);
        let center = (x, top, z);
        let far = |&(rx, ry, rz): &Pos| {
            let d = [rx - x, ry - top, rz - z].map(i64::from);
            d.iter().map(|v| v * v).sum::<i64>()
        };
        let rod = self
            .rods
            .iter()
            .filter(|p| far(p) <= ROD_RANGE * ROD_RANGE)
            .filter(|p| {
                let open = self.column_top(Heightmap::WorldSurface, p.0, p.2);
                open == Some(p.1 + 1)
            })
            .min_by_key(|p| far(p));
        if let Some(&(x, y, z)) = rod {
            return (x, y + 1, z);
        }
        let ceiling = self.dimension.vert.min_y + self.dimension.vert.height;
        let low = [f64::from(x) - 3.0, f64::from(top) - 3.0, f64::from(z) - 3.0];
        let high = [
            f64::from(x) + 4.0,
            f64::from(ceiling) + 4.0,
            f64::from(z) + 4.0,
        ];
        let inside =
            |min: [f64; 3], max: [f64; 3]| (0..3).all(|a| min[a] < high[a] && max[a] > low[a]);
        let players = self.players.values().filter(|p| {
            let (width, height) = p.size();
            let [px, py, pz] = p.position;
            p.game_mode != SPECTATOR
                && p.vitals.alive()
                && inside(
                    [px - width / 2.0, py, pz - width / 2.0],
                    [px + width / 2.0, py + height, pz + width / 2.0],
                )
        });
        let mut found: Vec<[f64; 3]> = players.map(|p| p.position).collect();
        for target in self.blast_mobs(low, high) {
            if inside(target.min, target.max) {
                found.push(target.position);
            }
        }
        found.retain(|at| {
            let [px, py, pz] = at.map(|v| v.floor() as i32);
            let open = self.column_top(Heightmap::WorldSurface, px, pz);
            open.is_some_and(|open| open <= py)
        });
        if !found.is_empty() {
            let pick = self.random.next_int_bounded(found.len() as i32) as usize;
            let [px, py, pz] = found[pick].map(|v| v.floor() as i32);
            return (px, py, pz);
        }
        // пустая колонка: молния бьет чуть выше дна мира
        if top <= floor {
            return (x, floor + 1, z);
        }
        center
    }

    /// Ставит молнию; `visual` значит без огня и урона.
    pub(super) fn strike_lightning(&mut self, position: [f64; 3], visual: bool) -> Option<i32> {
        let shared = self.shared;
        let Ok(kind) = shared
            .registries
            .id("entity_type", "minecraft:lightning_bolt")
        else {
            return None;
        };
        let id = shared.entity_id();
        let flashes = self.random.next_int_bounded(3) + 1;
        let uuid = self.new_uuid();
        let packet = play::add_entity(&play::AddEntity {
            entity_id: id,
            uuid,
            kind,
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        });
        let chunk = chunk_of(position);
        let watchers: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| p.tracker.has_sent(chunk))
            .map(|(&viewer, _)| viewer)
            .collect();
        self.send_to_all(&watchers, &packet);
        let bolt = Bolt {
            position,
            life: 2,
            flashes,
            visual,
            watchers,
            cause: None,
            struck: BTreeSet::new(),
            fires: 0,
        };
        self.bolts.insert(id, bolt);
        Some(id)
    }

    /// Молния от "громовержца": кого она заденет, идет в достижения бросившего.
    pub(super) fn channel_lightning(&mut self, position: [f64; 3], by: Option<u64>) {
        let bolt = self.strike_lightning(position, false);
        if let Some(bolt) = bolt.and_then(|id| self.bolts.get_mut(&id)) {
            bolt.cause = by;
        }
    }

    pub(super) fn tick_bolts(&mut self, service: &ChunkService) {
        let ids: Vec<i32> = self.bolts.keys().copied().collect();
        for id in ids {
            let Some(mut bolt) = self.bolts.remove(&id) else {
                continue;
            };
            if !self.running || self.tick_bolt(&mut bolt, service) {
                self.bolts.insert(id, bolt);
            } else {
                self.send_to_all(&bolt.watchers, &play::remove_entities(&[id]));
            }
        }
    }

    /// Тик молнии; `false`, когда вспышки кончились.
    fn tick_bolt(&mut self, bolt: &mut Bolt, service: &ChunkService) -> bool {
        if bolt.life == 2 {
            if !bolt.visual {
                // огонь только на нормальной и высокой сложности
                let extra = if self.shared.difficulty() >= 2 {
                    Some(4)
                } else {
                    None
                };
                if let Some(extra) = extra {
                    bolt.fires += self.strike_fire(bolt.position, extra, service);
                }
            }
            self.strike_ground(bolt.position, service);
        }
        bolt.life -= 1;
        if bolt.life < 0 {
            if bolt.flashes == 0 {
                self.witness_lightning(bolt);
                return false;
            }
            if bolt.life < -self.random.next_int_bounded(10) {
                bolt.flashes -= 1;
                bolt.life = 1;
                if !bolt.visual {
                    bolt.fires += self.strike_fire(bolt.position, 0, service);
                }
            }
        }
        if bolt.life >= 0 && !bolt.visual {
            self.electrocute(bolt, service);
        }
        true
    }

    /// Достижения тех, кто видел удар: что стояло рядом и осталось целым.
    fn witness_lightning(&mut self, bolt: &Bolt) {
        let at = bolt.position;
        let low = [at[0] - 15.0, at[1] - 15.0, at[2] - 15.0];
        let high = [at[0] + 15.0, at[1] + 21.0, at[2] + 15.0];
        let spared: Vec<i32> = self
            .mobs_around(low, high)
            .into_iter()
            .filter(|id| !bolt.struck.contains(id) && self.mob_box(*id).is_some())
            .collect();
        let near: Vec<(u64, f64)> = self
            .players
            .iter()
            .map(|(&id, p)| {
                let apart: f64 = (0..3).map(|a| (p.position[a] - at[a]).powi(2)).sum();
                (id, apart.sqrt())
            })
            .filter(|&(_, distance)| distance < 256.0)
            .collect();
        let names: Vec<String> = spared
            .iter()
            .filter_map(|&id| self.mob_kind_name(id).map(str::to_string))
            .collect();
        let bystanders: Vec<Subject> = names.iter().map(|name| Subject::of(name)).collect();
        for (id, distance) in near {
            let event = Event::Lightning {
                fires: bolt.fires,
                distance,
                bystanders: &bystanders,
            };
            self.achieve(id, event);
        }
    }

    fn strike_fire(&mut self, position: [f64; 3], extra: i32, service: &ChunkService) -> u32 {
        let [x, y, z] = position.map(|v| v.floor() as i32);
        let data = &self.shared.world.blocks;
        let players = self.player_positions();
        let random = &mut self.random;
        let edited = service.edit((x >> 4, z >> 4), |view| {
            view.set_players(players);
            placement::strike_fire(data, view, (x, y, z), extra, random)
        });
        edited.map_or(0, |(lit, edited)| {
            self.publish(edited);
            lit
        })
    }

    /// Громоотвод и медь под молнией.
    fn strike_ground(&mut self, position: [f64; 3], service: &ChunkService) {
        let [x, y, z] = [position[0], position[1] - 1.0e-6, position[2]].map(|v| v.floor() as i32);
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let edited = service.edit((x >> 4, z >> 4), |view| {
            placement::strike_block(data, view, (x, y, z), random);
        });
        if let Some(((), edited)) = edited {
            self.publish(edited);
        }
    }

    /// `thunderHit` всех, кто в коробке удара. Само попадание никого не поджигает (в 26.2
    /// поджигает только огонь, оставленный молнией), рамки, картины и стойки не страдают.
    fn electrocute(&mut self, bolt: &mut Bolt, service: &ChunkService) {
        let at = bolt.position;
        let low = [at[0] - 3.0, at[1] - 3.0, at[2] - 3.0];
        let high = [at[0] + 3.0, at[1] + 9.0, at[2] + 3.0];
        let hit: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let (width, height) = p.size();
                let [x, y, z] = p.position;
                p.game_mode != SPECTATOR
                    && p.vitals.alive()
                    && x - width / 2.0 < high[0]
                    && x + width / 2.0 > low[0]
                    && y < high[1]
                    && y + height > low[1]
                    && z - width / 2.0 < high[2]
                    && z + width / 2.0 > low[2]
            })
            .map(|(&id, _)| id)
            .collect();
        for id in hit {
            self.hurt(id, Cause::Lightning, DAMAGE, service);
        }
        let inside = |target: &super::tnt::Target| {
            (0..3).all(|a| target.min[a] < high[a] && target.max[a] > low[a])
        };
        let shocked: Vec<i32> = self
            .blast_mobs(low, high)
            .iter()
            .filter(|target| inside(target))
            .filter_map(|target| match target.body {
                super::tnt::Body::Mob(id) => Some(id),
                _ => None,
            })
            .collect();
        bolt.struck.extend(&shocked);
        // виды берутся до удара: житель успел бы стать ведьмой
        if let Some(by) = bolt.cause {
            let names: Vec<String> = shocked
                .iter()
                .filter_map(|&id| self.mob_kind_name(id).map(str::to_string))
                .collect();
            let struck: Vec<Subject> = names.iter().map(|name| Subject::of(name)).collect();
            self.achieve(by, Event::Channeled(&struck));
        }
        for id in shocked {
            self.shock_mob(id, service);
        }
        self.shock_things(low, high, service);
    }

    /// Предметы и сферы опыта сгорают (их здоровье 5), лодка ломается с одного удара.
    fn shock_things(&mut self, low: [f64; 3], high: [f64; 3], service: &ChunkService) {
        let near = |v: [f64; 3], by: f64| v.map(|v| v + by);
        let inside =
            |min: [f64; 3], max: [f64; 3]| (0..3).all(|a| min[a] < high[a] && max[a] > low[a]);
        for (id, min, max) in self.crystals_around(near(low, -2.0), near(high, 2.0)) {
            if inside(min, max) {
                self.burst_crystal(id, true, None, service);
            }
        }
        for id in self.drops.around(near(low, -1.0), near(high, 1.0)) {
            let hit = self.drops.get(&id).is_some_and(|item| {
                let (min, max) = item.bounds();
                inside(min, max)
            });
            if !hit {
                continue;
            }
            if let Some(mut item) = self.drops.remove(&id) {
                if item.blasted(DAMAGE, [0.0; 3]) {
                    self.drops.insert(id, item);
                } else {
                    self.forget_drop(id, &item);
                }
            }
        }
        self.shock_orbs(low, high);
        self.shock_boats(low, high);
        self.shock_carts(low, high);
    }

    fn shock_mob(&mut self, id: i32, service: &ChunkService) {
        let Some(mut mob) = self.mobs.remove(&id) else {
            return;
        };
        let kind = self.shared.kinds.get(mob.kind);
        let peaceful = self.shared.difficulty() == 0;
        // свинья и житель от молнии превращаются
        let turns = match kind.name.as_str() {
            "minecraft:pig" if !peaceful => Some("minecraft:zombified_piglin"),
            "minecraft:villager" if !peaceful => Some("minecraft:witch"),
            _ => None,
        };
        if let Some(into) = turns.and_then(|name| self.shared.kinds.find(name)) {
            self.send_to_all(&mob.watchers, &play::remove_entities(&[id]));
            self.transform_mob(&mob, into);
            return;
        }
        if kind.name == "minecraft:creeper" {
            mob.charge();
        }
        let blow = Blow {
            player: None,
            from: None,
            kind: Some(Cause::Lightning.kind()),
        };
        self.harm_mob(id, &mut mob, DAMAGE, blow, true, service);
        self.mobs.insert(id, mob);
    }
}
