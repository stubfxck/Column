//! Морские проводники (`ConduitBlockEntity`): рамка из призмарина в воде дает силу и бьет чудищ.

use column_protocol::clientbound::play;
use column_worldgen::fluid::Fluid;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::chunk_of_block;
use super::containers::BLOCKS_SOURCE;
use super::grid::Placed;
use super::mobs::Blow;
use super::survival::SPECTATOR;
use crate::effects::Instance;
use crate::placement::Pos;

/// Как часто проверяется рамка.
const PERIOD: i64 = 40;
/// Блоков рамки, чтобы проводник заработал и чтобы стал охотиться.
const ACTIVE: usize = 16;
const HUNTING: usize = 42;

#[derive(Default, Clone, Copy)]
pub(super) struct Conduit {
    active: bool,
    /// Существо, которое проводник сейчас бьет.
    target: Option<i32>,
    next_sound: i64,
}

fn center(pos: Pos) -> [f64; 3] {
    [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5)
}

/// `BlockPos.closerThan`: расстояние между клетками.
fn closer(a: Pos, b: Pos, range: i32) -> bool {
    let square = |v: i32| i64::from(v) * i64::from(v);
    square(a.0 - b.0) + square(a.1 - b.1) + square(a.2 - b.2) < square(range)
}

fn cell(at: [f64; 3]) -> Pos {
    let [x, y, z] = at.map(|v| v.floor() as i32);
    (x, y, z)
}

impl Game<'_> {
    pub(super) fn tick_conduits(&mut self, service: &ChunkService) {
        let now = self.game_time;
        let placed: Vec<Pos> = self.conduits.keys().copied().collect();
        for pos in placed {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            let Some(mut conduit) = self.conduits.get(&pos).copied() else {
                continue;
            };
            if now % PERIOD == 0 {
                if self.kind_at(pos) != "conduit" {
                    self.conduits.remove(&pos);
                    continue;
                }
                let frame = self.conduit_frame(pos);
                let active = frame >= ACTIVE;
                if active != conduit.active {
                    let sound = if active {
                        "minecraft:block.conduit.activate"
                    } else {
                        "minecraft:block.conduit.deactivate"
                    };
                    self.sound_from(center(pos), sound, BLOCKS_SOURCE, 1.0, 1.0, None);
                }
                conduit.active = active;
                if active {
                    self.conduit_power(pos, frame);
                    self.conduit_attack(pos, &mut conduit, frame >= HUNTING, service);
                }
            }
            if conduit.active {
                let sound = |game: &mut Self, name| {
                    game.sound_from(center(pos), name, BLOCKS_SOURCE, 1.0, 1.0, None);
                };
                if now % 80 == 0 {
                    sound(self, "minecraft:block.conduit.ambient");
                }
                if now > conduit.next_sound {
                    conduit.next_sound = now + 60 + i64::from(self.random.next_int_bounded(40));
                    sound(self, "minecraft:block.conduit.ambient.short");
                }
            }
            self.conduits.insert(pos, conduit);
        }
    }

    /// Сколько блоков рамки стоит вокруг; ноль, если проводник не окружен водой.
    fn conduit_frame(&self, (x, y, z): Pos) -> usize {
        let data = &self.shared.world.blocks;
        let water = |at: Pos| Fluid::of(data, self.block(at)).is_some_and(|f| !f.lava);
        let soaked = (-1..=1)
            .all(|dx| (-1..=1).all(|dy| (-1..=1).all(|dz| water((x + dx, y + dy, z + dz)))));
        if !soaked {
            return 0;
        }
        let mut frame = 0;
        for dx in -2i32..=2 {
            for dy in -2i32..=2 {
                for dz in -2i32..=2 {
                    let (ax, ay, az) = (dx.abs(), dy.abs(), dz.abs());
                    let ring = dx == 0 && (ay == 2 || az == 2)
                        || dy == 0 && (ax == 2 || az == 2)
                        || dz == 0 && (ax == 2 || ay == 2);
                    if (ax > 1 || ay > 1 || az > 1)
                        && ring
                        && matches!(
                            data.reg.name(self.block((x + dx, y + dy, z + dz))),
                            "minecraft:prismarine"
                                | "minecraft:prismarine_bricks"
                                | "minecraft:sea_lantern"
                                | "minecraft:dark_prismarine"
                        )
                    {
                        frame += 1;
                    }
                }
            }
        }
        frame
    }

    /// Сила проводника тем, кто рядом и мокрый.
    fn conduit_power(&mut self, pos: Pos, frame: usize) {
        let Ok(power) = self
            .shared
            .registries
            .id("mob_effect", "minecraft:conduit_power")
        else {
            return;
        };
        let range = (frame / 7 * 16) as i32;
        let near: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.vitals.alive() && p.game_mode != SPECTATOR && closer(pos, cell(p.position), range)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in near {
            let Some(player) = self.players.get(&id) else {
                continue;
            };
            let head = cell([
                player.position[0],
                player.position[1] + player.size().1,
                player.position[2],
            ]);
            let wet = self.surroundings(id).water
                || self.raining_at(cell(player.position))
                || self.raining_at(head);
            if wet {
                let effect = Instance {
                    ambient: true,
                    ..Instance::new(power, 260, 0)
                };
                self.add_effect(id, effect);
            }
        }
    }

    /// Полная рамка бьет одно мокрое чудище поблизости, пока то не уйдет.
    fn conduit_attack(
        &mut self,
        pos: Pos,
        conduit: &mut Conduit,
        hunting: bool,
        service: &ChunkService,
    ) {
        let before = conduit.target;
        conduit.target = match before {
            _ if !hunting => None,
            Some(id) => self
                .mobs
                .get(&id)
                .is_some_and(|mob| mob.alive() && closer(pos, cell(mob.position()), 8))
                .then_some(id),
            None => {
                let low = [pos.0, pos.1, pos.2].map(|v| f64::from(v - 8));
                let high = [pos.0, pos.1, pos.2].map(|v| f64::from(v + 9));
                let prey: Vec<i32> = self
                    .mobs
                    .around(low, high)
                    .into_iter()
                    .filter(|id| {
                        self.mobs.get(id).is_some_and(|mob| {
                            let kind = self.shared.kinds.get(mob.kind);
                            let (min, max) = mob.bounds(kind);
                            kind.monster
                                && mob.alive()
                                && (0..3).all(|i| min[i] < high[i] && max[i] > low[i])
                                && self.wet(mob.position())
                        })
                    })
                    .collect();
                (!prey.is_empty()).then(|| {
                    let at = self.random.next_int_bounded(prey.len() as i32);
                    prey[at as usize]
                })
            }
        };
        if let Some(id) = conduit.target
            && let Some(mut mob) = self.mobs.remove(&id)
        {
            let at = mob.position();
            self.sound_from(
                at,
                "minecraft:block.conduit.attack.target",
                BLOCKS_SOURCE,
                1.0,
                1.0,
                None,
            );
            let blow = Blow {
                player: None,
                from: None,
                kind: Some("minecraft:magic"),
            };
            self.harm_mob(id, &mut mob, 4.0, blow, false, service);
            self.mobs.insert(id, mob);
        }
        if conduit.target != before {
            self.show_target(pos, conduit.target, service);
        }
    }

    /// Клиенту нужна цель, чтобы повернуть глаз и пустить частицы.
    fn show_target(&mut self, pos: Pos, target: Option<i32>, service: &ChunkService) {
        let mut fields = Vec::new();
        if let Some(uuid) = target.and_then(|id| self.mobs.get(&id)).map(|m| m.uuid()) {
            let ints = [96, 64, 32, 0].map(|shift| (uuid >> shift) as i32);
            fields.push(("Target".to_string(), Tag::IntArray(ints.to_vec())));
        }
        let nbt = Tag::Compound(fields);
        let state = self.block(pos);
        let blocks = &self.shared.world.blocks;
        if let Some(kind) = self.shared.encoder.block_entity_kind(blocks, state) {
            let data = play::block_entity_data(pos, kind, &nbt);
            self.send_to_viewers(chunk_of_block(pos), &data, None);
        }
        let stored = std::sync::Arc::new(nbt);
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, stored)
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Проводники прогруженного чанка.
    pub(super) fn wake_conduits(&mut self, chunk: column_worldgen::service::ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        let found: Vec<Pos> = cached.full.chunk.block_entity_nbt.keys().copied().collect();
        for pos in found {
            if self.kind_at(pos) == "conduit" {
                self.conduits.entry(pos).or_default();
            }
        }
    }

    pub(super) fn forget_conduits(
        &mut self,
        chunks: &column_worldgen::fxhash::FxHashSet<column_worldgen::service::ChunkPos>,
    ) {
        self.conduits
            .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
    }
}
