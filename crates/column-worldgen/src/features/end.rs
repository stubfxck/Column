//! Фичи Энда: площадка появления, шипы с кристаллами, врата, острова и хоровые растения.
//!
//! Сущности (кристаллы Энда) и блок-сущности (параметры врат) здесь не создаются: мир хранит только блоки.

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel};
use super::spawned;
use crate::blocks::StateId;
use crate::data::Result;
use crate::random::{LegacyRandom, Random};

type Pos = (i32, i32, i32);

/// Горизонтальные направления `Direction.Plane.HORIZONTAL`: север, восток, юг, запад.
const HORIZONTAL: [Pos; 4] = [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];

fn block_state(data: &BlockData, name: &str) -> Result<StateId> {
    data.state(name)
}

/// `EndPlatformFeature`: обсидиановая площадка 5x5 и воздух над ней.
#[derive(Debug)]
pub struct EndPlatform {
    obsidian: StateId,
    air: StateId,
}

impl EndPlatform {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            obsidian: block_state(data, "minecraft:obsidian")?,
            air: data.air,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, (ox, oy, oz): Pos) -> bool {
        for dz in -2..=2 {
            for dx in -2..=2 {
                for dy in -1..3 {
                    let want = if dy == -1 { self.obsidian } else { self.air };
                    let (x, y, z) = (ox + dx, oy + dy, oz + dz);
                    let have = level.get(x, y, z);
                    // `state.is(block)` сравнивает блоки; у обоих состояние единственное.
                    if level.data.reg.block_index_of(have) != level.data.reg.block_index_of(want) {
                        level.set(x, y, z, want);
                    }
                }
            }
        }
        true
    }
}

/// `EndIslandFeature`.
#[derive(Debug)]
pub struct EndIsland {
    end_stone: StateId,
}

impl EndIsland {
    pub fn new(data: &BlockData) -> Result<Self> {
        Ok(Self {
            end_stone: block_state(data, "minecraft:end_stone")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (ox, oy, oz): Pos) -> bool {
        let mut size = random.next_int_bounded(3) as f32 + 4.0f32;
        let mut y = 0;
        while size > 0.5f32 {
            let lo = (-size).floor() as i32;
            let hi = size.ceil() as i32;
            let limit = (size + 1.0f32) * (size + 1.0f32);
            for x in lo..=hi {
                for z in lo..=hi {
                    if ((x * x + z * z) as f32) <= limit {
                        level.set(ox + x, oy + y, oz + z, self.end_stone);
                    }
                }
            }
            size -= random.next_int_bounded(2) as f32 + 0.5f32;
            y -= 1;
        }
        true
    }
}

/// `EndGatewayFeature`: клетка врат, бедрок вокруг и воздух (блок-сущность врат не создается).
#[derive(Debug)]
pub struct EndGateway {
    gateway: StateId,
    bedrock: StateId,
    air: StateId,
}

impl EndGateway {
    pub fn new(data: &BlockData, config: &Value) -> Result<Self> {
        let _ = config;
        Ok(Self {
            gateway: block_state(data, "minecraft:end_gateway")?,
            bedrock: block_state(data, "minecraft:bedrock")?,
            air: data.air,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, (ox, oy, oz): Pos) -> bool {
        // `BlockPos.betweenClosed`: x быстрее всего, затем y, затем z.
        for z in oz - 1..=oz + 1 {
            for y in oy - 2..=oy + 2 {
                for x in ox - 1..=ox + 1 {
                    let same_x = x == ox;
                    let same_y = y == oy;
                    let same_z = z == oz;
                    let end = (y - oy).abs() == 2;
                    let state = if same_x && same_y && same_z {
                        self.gateway
                    } else if same_y {
                        self.air
                    } else if (end && same_x && same_z) || ((same_x || same_z) && !end) {
                        self.bedrock
                    } else {
                        self.air
                    };
                    level.set(x, y, z, state);
                }
            }
        }
        true
    }
}

/// Один шип Энда (`EndSpikeFeature.EndSpike`).
#[derive(Debug, Clone, Copy)]
pub struct Spike {
    pub center_x: i32,
    pub center_z: i32,
    pub radius: i32,
    pub height: i32,
    pub guarded: bool,
}

/// `EndSpikeFeature.SpikeCacheLoader`: десять шипов по кругу, размеры перемешаны по зерну.
fn spikes_from_key(key: i64) -> Vec<Spike> {
    let mut random = LegacyRandom::new(key);
    let mut sizes: Vec<i32> = (0..10).collect();
    for i in (2..=10usize).rev() {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        sizes.swap(i - 1, swap_to);
    }
    let pi = std::f64::consts::PI;
    (0..10)
        .map(|i| {
            let angle = 2.0 * (-pi + (pi / 10.0) * i as f64);
            let size = sizes[i];
            Spike {
                center_x: (42.0 * angle.cos()).floor() as i32,
                center_z: (42.0 * angle.sin()).floor() as i32,
                radius: 2 + size / 3,
                height: 76 + size * 3,
                guarded: size == 1 || size == 2,
            }
        })
        .collect()
}

/// `EndSpikeFeature.getSpikesForLevel`.
pub fn spikes_for_seed(seed: i64) -> Vec<Spike> {
    let mut random = LegacyRandom::new(seed);
    spikes_from_key(random.next_long() & 65535)
}

#[derive(Debug)]
pub struct EndSpike {
    obsidian: StateId,
    air: StateId,
    bedrock: StateId,
    iron_bars: StateId,
    fire: StateId,
    spikes: Vec<Spike>,
}

impl EndSpike {
    pub fn parse(data: &BlockData, config: &Value) -> Result<Self> {
        let mut spikes = Vec::new();
        if let Some(list) = config.get("spikes").and_then(Value::as_array) {
            for s in list {
                let int = |k: &str| s.get(k).and_then(Value::as_i64).unwrap_or(0) as i32;
                spikes.push(Spike {
                    center_x: int("centerX"),
                    center_z: int("centerZ"),
                    radius: int("radius"),
                    height: int("height"),
                    guarded: s.get("guarded").and_then(Value::as_bool).unwrap_or(false),
                });
            }
        }
        Ok(Self {
            obsidian: block_state(data, "minecraft:obsidian")?,
            air: data.air,
            bedrock: block_state(data, "minecraft:bedrock")?,
            iron_bars: block_state(data, "minecraft:iron_bars")?,
            fire: block_state(data, "minecraft:fire")?,
            spikes,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (ox, _, oz): Pos) -> bool {
        let spikes = if self.spikes.is_empty() {
            spikes_for_seed(level.seed)
        } else {
            self.spikes.clone()
        };
        for spike in spikes {
            if spike.center_x >> 4 == ox >> 4 && spike.center_z >> 4 == oz >> 4 {
                self.place_spike(level, random, spike);
            }
        }
        true
    }

    fn place_spike(&self, level: &mut FeatureLevel, random: &mut FRandom, spike: Spike) {
        let r = spike.radius;
        for z in spike.center_z - r..=spike.center_z + r {
            for y in level.min_y()..=spike.height + 10 {
                for x in spike.center_x - r..=spike.center_x + r {
                    let dx = x - spike.center_x;
                    let dz = z - spike.center_z;
                    if dx * dx + dz * dz <= r * r + 1 && y < spike.height {
                        level.set(x, y, z, self.obsidian);
                    } else if y > 65 {
                        level.set(x, y, z, self.air);
                    }
                }
            }
        }
        if spike.guarded {
            for dx in -2i32..=2 {
                for dz in -2i32..=2 {
                    for dy in 0..=3 {
                        let x_side = dx.abs() == 2;
                        let z_side = dz.abs() == 2;
                        let top = dy == 3;
                        if x_side || z_side || top {
                            let x_edge = dx == -2 || dx == 2 || top;
                            let z_edge = dz == -2 || dz == 2 || top;
                            let reg = &level.data.reg;
                            let mut state = self.iron_bars;
                            for (prop, on) in [
                                ("north", x_edge && dz != -2),
                                ("south", x_edge && dz != 2),
                                ("west", z_edge && dx != -2),
                                ("east", z_edge && dx != 2),
                            ] {
                                state = reg
                                    .with_property(state, prop, if on { "true" } else { "false" })
                                    .expect("свойство железных прутьев");
                            }
                            level.set(
                                spike.center_x + dx,
                                spike.height + dy,
                                spike.center_z + dz,
                                state,
                            );
                        }
                    }
                }
            }
        }
        // Кристалл стоит на бедроке, под ним огонь.
        let (cx, cy, cz) = (spike.center_x, spike.height + 1, spike.center_z);
        let pos = [f64::from(cx) + 0.5, f64::from(cy), f64::from(cz) + 0.5];
        let yaw = random.next_float() * 360.0;
        level.add_entity(spawned::record(
            "minecraft:end_crystal",
            pos,
            yaw,
            Vec::new(),
        ));
        level.set(cx, cy - 1, cz, self.bedrock);
        level.set(cx, cy, cz, self.fire);
    }
}

/// `ChorusPlantFeature` и `ChorusFlowerBlock.generatePlant`.
#[derive(Debug)]
pub struct ChorusPlant {
    plant: StateId,
    flower: StateId,
    plant_block: u32,
    flower_block: u32,
}

impl ChorusPlant {
    pub fn new(data: &BlockData) -> Result<Self> {
        let plant = block_state(data, "minecraft:chorus_plant")?;
        let flower =
            data.reg
                .with_property(block_state(data, "minecraft:chorus_flower")?, "age", "5");
        Ok(Self {
            plant,
            flower: flower.ok_or("chorus_flower: нет свойства age")?,
            plant_block: data.reg.block_index_of(plant),
            flower_block: data
                .reg
                .block_index("minecraft:chorus_flower")
                .ok_or("нет chorus_flower")?,
        })
    }

    pub fn place(&self, level: &mut FeatureLevel, random: &mut FRandom, (x, y, z): Pos) -> bool {
        let below = level.get(x, y - 1, z);
        let supports = level
            .data
            .tag("minecraft:supports_chorus_plant")
            .expect("тег supports_chorus_plant");
        if level.is_air(x, y, z) && supports[below as usize] {
            self.generate(level, random, (x, y, z), 8);
            true
        } else {
            false
        }
    }

    /// `ChorusPlantBlock.getStateWithConnections`.
    fn connected(&self, level: &FeatureLevel, (x, y, z): Pos) -> StateId {
        let supports = level
            .data
            .tag("minecraft:supports_chorus_plant")
            .expect("тег supports_chorus_plant");
        let is_plant_or_flower = |s: StateId| {
            let b = level.data.reg.block_index_of(s);
            b == self.plant_block || b == self.flower_block
        };
        let down = level.get(x, y - 1, z);
        let mut state = self.plant;
        let sides = [
            ("down", is_plant_or_flower(down) || supports[down as usize]),
            ("up", is_plant_or_flower(level.get(x, y + 1, z))),
            ("north", is_plant_or_flower(level.get(x, y, z - 1))),
            ("east", is_plant_or_flower(level.get(x + 1, y, z))),
            ("south", is_plant_or_flower(level.get(x, y, z + 1))),
            ("west", is_plant_or_flower(level.get(x - 1, y, z))),
        ];
        for (prop, on) in sides {
            state = level
                .data
                .reg
                .with_property(state, prop, if on { "true" } else { "false" })
                .expect("свойство хорового растения");
        }
        state
    }

    fn put_plant(&self, level: &mut FeatureLevel, p: Pos) {
        let state = self.connected(level, p);
        level.set(p.0, p.1, p.2, state);
    }

    fn all_neighbors_empty(level: &FeatureLevel, (x, y, z): Pos, ignore: Option<usize>) -> bool {
        HORIZONTAL
            .iter()
            .enumerate()
            .all(|(i, d)| Some(i) == ignore || level.is_air(x + d.0, y + d.1, z + d.2))
    }

    fn generate(&self, level: &mut FeatureLevel, random: &mut FRandom, target: Pos, spread: i32) {
        self.put_plant(level, target);
        self.grow(level, random, target, target, spread, 0);
    }

    fn grow(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        current: Pos,
        start: Pos,
        spread: i32,
        depth: i32,
    ) {
        let mut height = random.next_int_bounded(4) + 1;
        if depth == 0 {
            height += 1;
        }
        for i in 0..height {
            let target = (current.0, current.1 + i + 1, current.2);
            if !Self::all_neighbors_empty(level, target, None) {
                return;
            }
            self.put_plant(level, target);
            self.put_plant(level, (target.0, target.1 - 1, target.2));
        }
        let mut placed_stem = false;
        if depth < 4 {
            let mut stems = random.next_int_bounded(4);
            if depth == 0 {
                stems += 1;
            }
            for _ in 0..stems {
                let dir = random.next_int_bounded(4) as usize;
                let d = HORIZONTAL[dir];
                let target = (current.0 + d.0, current.1 + height, current.2 + d.2);
                let opposite = (dir + 2) % 4;
                if (target.0 - start.0).abs() < spread
                    && (target.2 - start.2).abs() < spread
                    && level.is_air(target.0, target.1, target.2)
                    && level.is_air(target.0, target.1 - 1, target.2)
                    && Self::all_neighbors_empty(level, target, Some(opposite))
                {
                    placed_stem = true;
                    self.put_plant(level, target);
                    let back = HORIZONTAL[opposite];
                    self.put_plant(level, (target.0 + back.0, target.1, target.2 + back.2));
                    self.grow(level, random, target, start, spread, depth + 1);
                }
            }
        }
        if !placed_stem {
            level.set(current.0, current.1 + height, current.2, self.flower);
        }
    }
}
