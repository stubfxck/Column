//! Клетки спавнера (`BaseSpawner`): пока рядом игрок, идет задержка, после нее вокруг клетки
//! появляется стайка. Задержка и следующий вид лежат в данных блока и пишутся туда после
//! каждой стайки, перед выгрузкой чанка и при сохранении мира.

use std::collections::BTreeMap;
use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};

use super::Game;
use super::actions::chunk_of_block;
use super::containers::SEEN;
use super::survival::SPECTATOR;
use crate::placement::Pos;
use crate::rules::Rule;

/// Событие мира с дымом и огнем у клетки (`MOB_SPAWN`).
const SPAWNED: i32 = 2004;

pub(super) struct Live {
    /// Данные блока, из которых взято остальное: чужая правка заставляет перечитать их.
    nbt: Arc<Tag>,
    delay: i32,
    min_delay: i32,
    max_delay: i32,
    count: i32,
    max_nearby: usize,
    player_range: f64,
    spawn_range: i32,
    /// Что появится: `SpawnData`.
    next: Option<Tag>,
    /// Из чего выбирается следующее: `SpawnPotentials`.
    potentials: Vec<(i32, Tag)>,
    unsaved: bool,
}

fn number(tag: &Tag, key: &str, fallback: i32) -> i32 {
    match tag.get(key) {
        Some(Tag::Short(v)) => i32::from(*v),
        Some(Tag::Byte(v)) => i32::from(*v),
        Some(other) => other.as_int().unwrap_or(fallback),
        None => fallback,
    }
}

impl Live {
    fn load(nbt: Arc<Tag>) -> Self {
        let potentials = nbt.get("SpawnPotentials").and_then(Tag::as_list);
        let potentials = potentials
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let weight = number(entry, "weight", 1);
                Some((weight, entry.get("data")?.clone()))
            })
            .collect();
        Self {
            delay: number(&nbt, "Delay", 20),
            min_delay: number(&nbt, "MinSpawnDelay", 200),
            max_delay: number(&nbt, "MaxSpawnDelay", 800),
            count: number(&nbt, "SpawnCount", 4),
            max_nearby: number(&nbt, "MaxNearbyEntities", 6).max(0) as usize,
            player_range: f64::from(number(&nbt, "RequiredPlayerRange", 16)),
            spawn_range: number(&nbt, "SpawnRange", 4),
            next: nbt.get("SpawnData").cloned(),
            potentials,
            unsaved: false,
            nbt,
        }
    }

    /// Старые данные с нынешними задержкой и видом.
    fn store(&self) -> Tag {
        let Tag::Compound(fields) = &*self.nbt else {
            return Tag::Compound(Vec::new());
        };
        let mut fields = fields.clone();
        let mut put = |key: &str, value: Tag| match fields.iter_mut().find(|f| f.0 == key) {
            Some(field) => field.1 = value,
            None => fields.push((key.to_string(), value)),
        };
        put("Delay", Tag::Short(self.delay as i16));
        put("MinSpawnDelay", Tag::Short(self.min_delay as i16));
        put("MaxSpawnDelay", Tag::Short(self.max_delay as i16));
        put("SpawnCount", Tag::Short(self.count as i16));
        put("MaxNearbyEntities", Tag::Short(self.max_nearby as i16));
        put("RequiredPlayerRange", Tag::Short(self.player_range as i16));
        put("SpawnRange", Tag::Short(self.spawn_range as i16));
        if let Some(next) = &self.next {
            put("SpawnData", next.clone());
        }
        Tag::Compound(fields)
    }
}

/// Что из данных клетки видит клиент: все, кроме списка на выбор.
pub(crate) fn shown(nbt: Option<&Tag>) -> Tag {
    let Some(Tag::Compound(fields)) = nbt else {
        return Tag::Compound(Vec::new());
    };
    let kept = fields.iter().filter(|f| f.0 != "SpawnPotentials");
    Tag::Compound(kept.cloned().collect())
}

pub(super) type Cages = BTreeMap<Pos, Live>;

impl Game<'_> {
    fn is_spawner(&self, pos: Pos) -> bool {
        let data = &self.shared.world.blocks;
        data.reg.name(self.block(pos)) == "minecraft:spawner"
    }

    /// Клетки загруженного чанка берутся под присмотр.
    pub(super) fn wake_spawners(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if self.is_spawner(pos) {
                self.spawners.insert(pos, Live::load(nbt.clone()));
            }
        }
    }

    /// Яйцо по клетке задает ей вид.
    pub(super) fn set_spawner(&mut self, pos: Pos, name: &str, service: &ChunkService) {
        let id = Tag::Compound(vec![("id".into(), Tag::String(name.into()))]);
        let next = Tag::Compound(vec![("entity".into(), id)]);
        let nbt = self.block_entity_at(pos).flatten();
        let nbt = nbt.unwrap_or_else(|| Arc::new(Tag::Compound(Vec::new())));
        let mut live = Live::load(nbt);
        live.next = Some(next);
        self.spawners.insert(pos, live);
        self.save_spawner(pos, service);
        self.show_spawner(pos);
    }

    fn save_spawner(&mut self, pos: Pos, service: &ChunkService) {
        let Some(live) = self.spawners.get_mut(&pos) else {
            return;
        };
        let nbt = Arc::new(live.store());
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, nbt.clone());
        });
        if let Some(((), edited)) = result {
            live.nbt = nbt;
            live.unsaved = false;
            self.publish(edited);
        }
    }

    /// Вид внутри клетки и ее задержка уходят смотрящим чанк.
    fn show_spawner(&mut self, pos: Pos) {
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
        let data = play::block_entity_data(pos, kind, &shown(Some(&nbt)));
        self.send_to_viewers(chunk_of_block(pos), &data, None);
    }

    /// Дописывает ушедшие вперед задержки: всех клеток или только из этих чанков.
    pub(super) fn flush_spawners(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let stale: Vec<Pos> = self
            .spawners
            .iter()
            .filter(|(pos, live)| {
                live.unsaved && chunks.is_none_or(|c| c.contains(&chunk_of_block(**pos)))
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            if self.is_spawner(pos) {
                self.save_spawner(pos, service);
            }
        }
        if let Some(chunks) = chunks {
            self.spawners
                .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
        }
    }

    /// Есть ли живой игрок ближе `range` от середины клетки.
    fn player_near(&self, pos: Pos, range: f64) -> bool {
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        self.players.values().any(|p| {
            let away: f64 = (0..3).map(|i| (p.position[i] - center[i]).powi(2)).sum();
            p.game_mode != SPECTATOR && p.vitals.alive() && away < range * range
        })
    }

    pub(super) fn tick_spawners(&mut self, service: &ChunkService) {
        if self.spawners.is_empty() || !self.shared.rules.on(Rule::SpawnerBlocksWork) {
            return;
        }
        let positions: Vec<Pos> = self.spawners.keys().copied().collect();
        for pos in positions {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            // блок убрали или его данные переписали мимо нас
            let nbt = self.block_entity_at(pos).flatten();
            let Some(nbt) = nbt.filter(|_| self.is_spawner(pos)) else {
                self.spawners.remove(&pos);
                continue;
            };
            if self
                .spawners
                .get(&pos)
                .is_some_and(|l| !Arc::ptr_eq(&l.nbt, &nbt))
            {
                self.spawners.insert(pos, Live::load(nbt));
            }
            let Some(range) = self.spawners.get(&pos).map(|l| l.player_range) else {
                continue;
            };
            if !self.player_near(pos, range) {
                continue;
            }
            let Some(mut live) = self.spawners.remove(&pos) else {
                continue;
            };
            if live.delay == -1 {
                self.restart(pos, &mut live);
            }
            if live.delay > 0 {
                live.delay -= 1;
                live.unsaved = true;
                self.spawners.insert(pos, live);
                continue;
            }
            let restart = self.spawn_from(pos, &live);
            if restart {
                let changed = self.restart(pos, &mut live);
                self.spawners.insert(pos, live);
                self.save_spawner(pos, service);
                if changed {
                    self.show_spawner(pos);
                }
            } else {
                self.spawners.insert(pos, live);
            }
        }
    }

    /// Новая задержка и следующий вид; `true`, если вид выбран заново.
    fn restart(&mut self, pos: Pos, live: &mut Live) -> bool {
        live.delay = if live.max_delay <= live.min_delay {
            live.min_delay
        } else {
            live.min_delay
                + self
                    .random
                    .next_int_bounded(live.max_delay - live.min_delay)
        };
        live.unsaved = true;
        let total: i32 = live.potentials.iter().map(|p| p.0.max(0)).sum();
        let mut changed = false;
        if total > 0 {
            let mut roll = self.random.next_int_bounded(total);
            let picked = live.potentials.iter().find(|p| {
                roll -= p.0.max(0);
                roll < 0
            });
            if let Some(picked) = picked {
                changed = live.next.as_ref() != Some(&picked.1);
                live.next = Some(picked.1.clone());
            }
        }
        // клиент крутит существо внутри клетки и должен начать отсчет заново
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let name = data.reg.name(state);
        let block = self.shared.registries.id("block", name).unwrap_or(0);
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        self.send_near(center, SEEN, &play::block_event(pos, 1, 0, block));
        changed
    }

    /// Выпускает стайку. `false`, если места не нашлось и в следующий тик стоит попробовать снова.
    fn spawn_from(&mut self, pos: Pos, live: &Live) -> bool {
        let Some(entity) = live.next.as_ref().and_then(|d| d.get("entity")) else {
            return true;
        };
        let Some(name) = entity.get("id").and_then(Tag::as_str) else {
            return true;
        };
        let name = name.to_string();
        let shared = self.shared;
        let kind = shared.kinds.find(&name);
        let simple = matches!(entity, Tag::Compound(fields) if fields.len() == 1);
        let custom = live.next.as_ref().and_then(|d| d.get("custom_spawn_rules"));
        let given = entity.get("Pos").and_then(Tag::as_list).and_then(|list| {
            let at: Vec<f64> = list
                .iter()
                .filter_map(|v| match v {
                    Tag::Double(v) => Some(*v),
                    _ => None,
                })
                .collect();
            <[f64; 3]>::try_from(at).ok()
        });
        let mut born = false;
        for _ in 0..live.count {
            let at = match given {
                Some(at) => at,
                None => {
                    let mut spread = || {
                        (self.random.next_double() - self.random.next_double())
                            * f64::from(live.spawn_range)
                    };
                    let (dx, dz) = (spread(), spread());
                    let dy = self.random.next_int_bounded(3) - 1;
                    [
                        f64::from(pos.0) + dx + 0.5,
                        f64::from(pos.1 + dy),
                        f64::from(pos.2) + dz + 0.5,
                    ]
                }
            };
            let cell = (
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            );
            if let Some(kind) = kind {
                let look = shared.kinds.get(kind);
                if !self.room_for(look.width, look.height, at) {
                    continue;
                }
                if look.monster && shared.difficulty() == 0 {
                    continue;
                }
                let allowed = match custom {
                    Some(rules) => self.within_light(rules, cell),
                    None => self.rules_allow(look, cell),
                };
                if !allowed {
                    continue;
                }
                let reach = f64::from(live.spawn_range);
                let low = [pos.0, pos.1, pos.2].map(|v| f64::from(v) - reach);
                let high = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 1.0 + reach);
                if self.mobs_of(kind, low, high) >= live.max_nearby {
                    return true;
                }
            }
            let made = match kind {
                Some(kind) if simple => {
                    self.spawn_mob(kind, at, false);
                    true
                }
                _ => self.summon(&name, at, Some(entity.clone())),
            };
            if !made {
                return true;
            }
            let event = play::level_event(SPAWNED, pos, 0);
            let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
            self.send_near(center, SEEN, &event);
            born = true;
        }
        born
    }

    /// Пределы света из `custom_spawn_rules`.
    pub(super) fn within_light(&self, rules: &Tag, cell: Pos) -> bool {
        let (sky, block) = self.light_at(cell);
        let fits = |key: &str, value: u8| {
            let Some(limit) = rules.get(key) else {
                return true;
            };
            let value = i32::from(value);
            match limit {
                Tag::Compound(_) => {
                    value >= number(limit, "min_inclusive", 0)
                        && value <= number(limit, "max_inclusive", 15)
                }
                Tag::List(range) => {
                    let bound = |i: usize| range.get(i).and_then(Tag::as_int);
                    value >= bound(0).unwrap_or(0) && value <= bound(1).unwrap_or(15)
                }
                other => other.as_int().is_none_or(|exact| value == exact),
            }
        };
        fits("sky_light_limit", sky) && fits("block_light_limit", block)
    }
}
