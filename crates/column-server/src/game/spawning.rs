//! Естественное появление мобов (`NaturalSpawner`): каждый тик в каждом чанке рядом с игроком
//! берется случайная точка и вокруг нее пробуется стайка. Чудовища, животные и водные; крепости
//! Нижнего мира, цена появления и заселение при генерации пока не учтены.

use std::collections::{BTreeMap, BTreeSet};

use column_worldgen::biome_source::{obfuscate_seed, zoom_quart};
use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, Heightmap, flag};
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkPos;

use super::grid::Placed;
use super::mobs::swim;
use super::stats;
use super::survival::SPECTATOR;
use super::{Game, chunk_of, ticking};
use crate::mobs::{Kind, Spawn};
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Дальше стольких чанков от игрока не появляются.
const RANGE: i32 = 8;
/// На сколько чанков делится предел сорта (квадрат 17x17).
const AREA: usize = 289;
/// Животные пробуют появиться раз в столько тиков.
const CREATURE_PERIOD: i64 = 400;
/// Стайка не больше этого (`getMaxSpawnClusterSize`).
const CLUSTER: i32 = 4;
const SEA_LEVEL: i32 = 63;
const PHANTOM: &str = "minecraft:phantom";
/// Трое суток без сна.
const INSOMNIA: i32 = 72_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Monster,
    Creature,
    Water,
    Ambient,
    Deep,
}

const CATEGORIES: usize = 5;

impl Category {
    fn of(kind: &Kind) -> Self {
        match kind.name.as_str() {
            "minecraft:squid" | "minecraft:dolphin" => Self::Water,
            "minecraft:glow_squid" => Self::Deep,
            _ if swim::fish(kind) => Self::Ambient,
            _ if kind.monster => Self::Monster,
            _ => Self::Creature,
        }
    }
}

/// Что посчитано на этот тик.
struct Census {
    /// Сколько каких рядом с каждым игроком (`LocalMobCapCalculator`).
    near: BTreeMap<u64, [usize; CATEGORIES]>,
}

/// Держит ли блок появившегося над ним (`isValidSpawn`).
fn holds_spawn(data: &BlockData, state: StateId, kind: &Kind) -> bool {
    let name = data.reg.name(state);
    match name {
        "minecraft:soul_sand"
        | "minecraft:mud"
        | "minecraft:carved_pumpkin"
        | "minecraft:jack_o_lantern"
        | "minecraft:redstone_lamp" => return true,
        "minecraft:bedrock" | "minecraft:barrier" | "minecraft:scaffolding" => return false,
        "minecraft:magma_block" if !kind.fire_immune => return false,
        "minecraft:ice" | "minecraft:frosted_ice" if kind.name != "minecraft:polar_bear" => {
            return false;
        }
        _ => {}
    }
    let never = ["glass", "_leaves", "_trapdoor", "copper_grate"];
    !never.iter().any(|end| name.ends_with(end))
        && data.has(state, flag::STURDY_UP)
        && data.light_emission(state) < 14
}

fn flat_square(a: [f64; 3], chunk: ChunkPos) -> f64 {
    let x = f64::from(chunk.0 * 16 + 8) - a[0];
    let z = f64::from(chunk.1 * 16 + 8) - a[2];
    x * x + z * z
}

impl Game<'_> {
    pub(super) fn spawn_naturally(&mut self) {
        let rules = &self.shared.rules;
        if !rules.on(Rule::SpawnMobs) {
            return;
        }
        let enemies = rules.on(Rule::SpawnMonsters)
            && self.shared.difficulty() > 0
            && self.game_time % self.tuning.monster_spawn_period == 0;
        let friends = self.game_time % CREATURE_PERIOD == 0;
        // водные не навсегда и пробуют каждый тик
        let swimmers = self.game_time % self.tuning.monster_spawn_period == 0;
        let players: Vec<(u64, [f64; 3])> = self
            .players
            .iter()
            .filter(|(_, p)| !p.won && p.game_mode != SPECTATOR)
            .map(|(&id, p)| (id, p.position))
            .collect();
        if !(enemies || friends || swimmers) || players.is_empty() {
            return;
        }
        let mut area: BTreeSet<ChunkPos> = BTreeSet::new();
        for &(_, position) in &players {
            let (cx, cz) = chunk_of(position);
            for dz in -RANGE..=RANGE {
                area.extend((-RANGE..=RANGE).map(|dx| (cx + dx, cz + dz)));
            }
        }
        let cap = |max: usize| max * area.len() / AREA;
        let mut total = [0usize; CATEGORIES];
        let mut census = Census {
            near: players
                .iter()
                .map(|&(id, _)| (id, [0; CATEGORIES]))
                .collect(),
        };
        for (_, mob) in self.mobs.iter() {
            if mob.persistent() {
                continue;
            }
            let index = Category::of(self.shared.kinds.get(mob.kind)) as usize;
            total[index] += 1;
            let at = chunk_of(mob.position());
            for &(id, position) in &players {
                if flat_square(position, at) < 128.0 * 128.0
                    && let Some(counts) = census.near.get_mut(&id)
                {
                    counts[index] += 1;
                }
            }
        }
        let limits = [
            self.tuning.monster_limit,
            self.tuning.creature_limit,
            5,
            20,
            5,
        ];
        let open = [enemies, friends, swimmers, swimmers, swimmers];
        let all = [
            Category::Monster,
            Category::Creature,
            Category::Water,
            Category::Ambient,
            Category::Deep,
        ];
        let wanted: Vec<Category> = all
            .into_iter()
            .filter(|&c| open[c as usize] && total[c as usize] < cap(limits[c as usize]))
            .collect();
        if wanted.is_empty() {
            return;
        }
        let range = RANGE.min(self.shared.config.simulation_distance);
        let mut chunks: Vec<ChunkPos> = area
            .into_iter()
            .filter(|&chunk| {
                players.iter().any(|&(_, position)| {
                    let (cx, cz) = chunk_of(position);
                    (chunk.0 - cx).abs() <= range
                        && (chunk.1 - cz).abs() <= range
                        && flat_square(position, chunk) < 128.0 * 128.0
                }) && ticking(&self.slots, chunk)
                    && self.chunk_inside_border(chunk)
            })
            .collect();
        for i in (1..chunks.len()).rev() {
            let j = self.random.next_int_bounded(i as i32 + 1);
            chunks.swap(i, j as usize);
        }
        for chunk in chunks {
            for &category in &wanted {
                let index = category as usize;
                let max = limits[index];
                // место есть, если хоть у одного игрока рядом с чанком не набран его предел
                let open = players.iter().any(|&(id, position)| {
                    flat_square(position, chunk) < 128.0 * 128.0
                        && census.near.get(&id).is_some_and(|c| c[index] < max)
                });
                if !open {
                    continue;
                }
                let born = self.spawn_in_chunk(chunk, category, &players);
                for at in born {
                    for &(id, position) in &players {
                        if flat_square(position, chunk_of(at)) < 128.0 * 128.0
                            && let Some(counts) = census.near.get_mut(&id)
                        {
                            counts[index] += 1;
                        }
                    }
                }
            }
        }
    }

    /// `PhantomSpawner`: раз в одну-две минуты ночью над теми, кто трое суток не спал.
    pub(super) fn spawn_phantoms(&mut self) {
        let shared = self.shared;
        let rules = &shared.rules;
        if !rules.on(Rule::SpawnMobs)
            || !rules.on(Rule::SpawnPhantoms)
            || shared.difficulty() == 0
            || self.dimension.index() != Dimension::OVERWORLD.index()
        {
            return;
        }
        self.phantom_wait -= 1;
        if self.phantom_wait > 0 {
            return;
        }
        self.phantom_wait += (60 + self.random.next_int_bounded(60)) * 20;
        if self.sky_darken() < 5 {
            return;
        }
        let (Some(kind), Ok(custom)) = (
            shared.kinds.find(PHANTOM),
            shared
                .registries
                .id("custom_stat", "minecraft:time_since_rest"),
        ) else {
            return;
        };
        let sleepless: Vec<[f64; 3]> = self
            .players
            .values()
            .filter(|p| !p.won && p.game_mode != SPECTATOR)
            .filter(|p| p.stats.get((stats::Kind::Custom, custom)) > INSOMNIA)
            .map(|p| p.position)
            .collect();
        // эффективная сложность свежего мира
        let effective = shared.difficulty() as f32 * 0.75;
        for position in sleepless {
            let cell = [0, 1, 2].map(|a| position[a].floor() as i32);
            let at = (cell[0], cell[1], cell[2]);
            if at.1 < SEA_LEVEL
                || self.light_at(at).0 < 15
                || effective <= self.random.next_float() * 3.0
            {
                continue;
            }
            let high = [
                position[0] + f64::from(self.random.next_int_bounded(21) - 10),
                position[1] + f64::from(20 + self.random.next_int_bounded(15)),
                position[2] + f64::from(self.random.next_int_bounded(21) - 10),
            ];
            let count = 1 + self.random.next_int_bounded(i32::from(shared.difficulty()) + 1);
            for _ in 0..count {
                if self.room_for(0.9, 0.5, high) {
                    self.spawn_mob(kind, high, false);
                }
            }
        }
    }

    /// `spawnCategoryForChunk`: три стайки от одной случайной точки.
    fn spawn_in_chunk(
        &mut self,
        chunk: ChunkPos,
        category: Category,
        players: &[(u64, [f64; 3])],
    ) -> Vec<[f64; 3]> {
        let mut born = Vec::new();
        let x = chunk.0 * 16 + self.random.next_int_bounded(16);
        let z = chunk.1 * 16 + self.random.next_int_bounded(16);
        let min_y = self.dimension.vert.min_y;
        let Some(top) = self.surface(x, z) else {
            return born;
        };
        let y = min_y + self.random.next_int_bounded(top - min_y + 1);
        let data = &self.shared.world.blocks;
        if y < min_y + 1 || data.has(self.block((x, y, z)), flag::CONDUCTOR) {
            return born;
        }
        for _ in 0..3 {
            let (mut x, mut z) = (x, z);
            let mut chosen: Option<(Option<usize>, i32, i32)> = None;
            let mut most = (self.random.next_float() * 4.0).ceil() as i32;
            let mut tried = 0;
            while tried < most {
                tried += 1;
                x += self.random.next_int_bounded(6) - self.random.next_int_bounded(6);
                z += self.random.next_int_bounded(6) - self.random.next_int_bounded(6);
                let at = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
                let nearest = players
                    .iter()
                    .map(|&(_, p)| (0..3).map(|i| (p[i] - at[i]).powi(2)).sum::<f64>())
                    .min_by(f64::total_cmp);
                let Some(nearest) = nearest.filter(|&d| d > 24.0 * 24.0) else {
                    continue;
                };
                let overworld = self.dimension.index() == Dimension::OVERWORLD.index();
                let home = (0..3).map(|i| (self.spawn[i] - at[i]).powi(2)).sum::<f64>();
                if overworld && home < 24.0 * 24.0 {
                    continue;
                }
                let here = chunk_of(at);
                if here != chunk && !ticking(&self.slots, here) {
                    continue;
                }
                if !self.border.contains(at[0], at[2]) {
                    continue;
                }
                if chosen.is_none() {
                    let Some(found) = self.pick_spawn((x, y, z), category) else {
                        break;
                    };
                    most = found.1 + self.random.next_int_bounded(1 + found.2 - found.1);
                    chosen = Some(found);
                }
                let Some(kind) = chosen.and_then(|c| c.0) else {
                    continue;
                };
                let fits = match category {
                    Category::Monster | Category::Creature => {
                        self.can_spawn(kind, (x, y, z), nearest)
                            || self.drowned_spot(kind, (x, y, z), nearest)
                    }
                    _ => self.water_spot(kind, (x, y, z)),
                };
                if !fits {
                    continue;
                }
                self.spawn_mob(kind, at, false);
                born.push(at);
                // гасты поодиночке
                let alone = self.shared.kinds.get(kind).ghast();
                if alone || born.len() as i32 >= CLUSTER {
                    return born;
                }
            }
        }
        born
    }

    /// Первый свободный блок над поверхностью (`WORLD_SURFACE`).
    pub(in crate::game) fn surface(&self, x: i32, z: i32) -> Option<i32> {
        let cached = self.slots.get(&(x >> 4, z >> 4))?.chunk.as_ref()?;
        let data = &self.shared.world.blocks;
        let min_y = self.dimension.vert.min_y;
        Some(
            cached
                .full
                .chunk
                .top(Heightmap::WorldSurface, x, z, data, min_y),
        )
    }

    /// Небесный и блочный свет клетки.
    pub(super) fn light_at(&self, (x, y, z): Pos) -> (u8, u8) {
        let min_y = self.dimension.vert.min_y;
        self.slots
            .get(&(x >> 4, z >> 4))
            .and_then(|s| s.chunk.as_ref())
            .and_then(|c| c.full.light.at(y - min_y, x, z))
            .unwrap_or((15, 0))
    }

    /// Насколько ночь и непогода убавляют свет неба.
    pub(super) fn sky_darken(&self) -> i32 {
        let (rain, thunder) = self.weather.levels();
        let daytime = self.shared.world.blocks.daytime(self.day_time());
        i32::from(daytime.sky_darken(rain, thunder))
    }

    /// Биом клетки с тем же размытием границ, что у `BiomeManager`.
    pub(super) fn biome_at(&self, (x, y, z): Pos) -> &'static str {
        let (qx, qy, qz) = zoom_quart(obfuscate_seed(self.shared.world.seed), x, y, z);
        let (x, z) = (qx << 2, qz << 2);
        let Some(cached) = self
            .slots
            .get(&(x >> 4, z >> 4))
            .and_then(|s| s.chunk.as_ref())
        else {
            return "";
        };
        let biomes = &cached.full.chunk.biomes;
        let top = (biomes.len() / 16).saturating_sub(1) as i32;
        let quart = (qy - (self.dimension.vert.min_y >> 2)).clamp(0, top);
        let at = (quart << 4) | ((qz & 3) << 2) | (qx & 3);
        biomes.get(at as usize).copied().unwrap_or("")
    }

    /// Случайная запись списка биома по весам: вид и размер стайки.
    fn pick_spawn(&mut self, at: Pos, category: Category) -> Option<(Option<usize>, i32, i32)> {
        let shared = self.shared;
        let spawners = shared.kinds.spawners(self.biome_at(at))?;
        let list: &[Spawn] = match category {
            Category::Monster => &spawners.monster,
            Category::Creature => &spawners.creature,
            Category::Water => &spawners.water,
            Category::Ambient => &spawners.ambient,
            Category::Deep => &spawners.deep,
        };
        let total: i32 = list.iter().map(|s| s.weight).sum();
        if total <= 0 {
            return None;
        }
        let mut roll = self.random.next_int_bounded(total);
        list.iter()
            .find(|s| {
                roll -= s.weight;
                roll < 0
            })
            .map(|s| (s.kind, s.min, s.max))
    }

    /// Клетка полна водой, и сверху тоже вода.
    fn flooded(&self, (x, y, z): Pos) -> bool {
        let data = &self.shared.world.blocks;
        [y, y + 1].into_iter().all(|y| {
            let state = self.block((x, y, z));
            Fluid::of(data, state).is_some_and(|f| !f.lava) && data.collision.boxes(state, (x, y, z)).is_empty()
        })
    }

    /// Водный: у поверхности моря (тропические в пышной пещере где угодно), светящийся кальмар
    /// в темноте на глубине.
    fn water_spot(&mut self, kind: usize, at: Pos) -> bool {
        let shared = self.shared;
        let kind = shared.kinds.get(kind);
        if !self.flooded(at) {
            return false;
        }
        match kind.name.as_str() {
            "minecraft:glow_squid" => at.1 <= SEA_LEVEL - 33 && self.light_at(at) == (0, 0),
            "minecraft:tropical_fish" if self.biome_at(at) == "lush_caves" => true,
            _ => (SEA_LEVEL - 13..=SEA_LEVEL).contains(&at.1),
        }
    }

    /// Утопленник появляется и прямо в воде: в реке чаще, в океане на глубине.
    fn drowned_spot(&mut self, kind: usize, at: Pos, nearest: f64) -> bool {
        if self.shared.kinds.get(kind).name != "minecraft:drowned"
            || nearest > 128.0 * 128.0
            || !self.flooded(at)
        {
            return false;
        }
        let river = self.biome_at(at).ends_with("river");
        let odds = if river { 15 } else { 40 };
        (river || at.1 < SEA_LEVEL - 5)
            && self.random.next_int_bounded(odds) == 0
            && self.dark_enough(at)
    }

    /// Годится ли место виду: опора, свободные клетки, свет и коробка без помех.
    pub(super) fn can_spawn(&mut self, kind: usize, at: Pos, nearest: f64) -> bool {
        let shared = self.shared;
        let kind = shared.kinds.get(kind);
        let data = &shared.world.blocks;
        if kind.monster && nearest > 128.0 * 128.0 {
            return false;
        }
        let (x, y, z) = at;
        let below = self.block((x, y - 1, z));
        if !holds_spawn(data, below, kind) {
            return false;
        }
        let room = |up: i32| self.empty_for_spawn((x, y + up, z), kind.fire_immune);
        if !(room(0) && room(1)) {
            return false;
        }
        if !self.rules_allow(kind, at) {
            return false;
        }
        let middle = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
        let half = kind.width / 2.0;
        let min = [middle[0] - half, middle[1], middle[2] - half];
        let max = [middle[0] + half, middle[1] + kind.height, middle[2] + half];
        self.room_for(kind.width, kind.height, middle) && !self.occupied_by_someone(min, max)
    }

    /// Коробка существа в точке `at` не задевает ни блоков, ни жидкостей.
    pub(super) fn room_for(&self, width: f64, height: f64, at: [f64; 3]) -> bool {
        let data = &self.shared.world.blocks;
        let half = width / 2.0;
        let min = [at[0] - half, at[1], at[2] - half];
        let max = [at[0] + half, at[1] + height, at[2] + half];
        let span = |a: usize| min[a].floor() as i32..=(max[a] - 1.0e-7).floor() as i32;
        for bx in span(0) {
            for by in span(1) {
                for bz in span(2) {
                    let state = self.block((bx, by, bz));
                    let origin = [f64::from(bx), f64::from(by), f64::from(bz)];
                    let hit = data.collision.boxes(state, (bx, by, bz)).iter().any(|b| {
                        (0..3).all(|a| origin[a] + b[a] < max[a] && origin[a] + b[a + 3] > min[a])
                    });
                    if hit || data.has(state, flag::FLUID) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Правила самого вида (`checkSpawnRules`): свет, небо и блок под ногами.
    pub(super) fn rules_allow(&mut self, kind: &Kind, at: Pos) -> bool {
        let (x, y, z) = at;
        let data = &self.shared.world.blocks;
        let below = self.block((x, y - 1, z));
        let under = data.reg.name(below);
        let short = kind.name.trim_start_matches("minecraft:");
        match short {
            // свет не важен
            "blaze" | "breeze" | "zoglin" | "magma_cube" => true,
            "slime" => self.slime_spot(at),
            "ghast" => self.random.next_int_bounded(20) == 0,
            "zombified_piglin" | "piglin" | "hoglin" => under != "minecraft:nether_wart_block",
            // только под открытым небом
            "husk" | "stray" | "parched" | "camel_husk" => {
                self.light_at(at).0 >= 15 && self.dark_enough(at)
            }
            _ if kind.monster => self.dark_enough(at),
            _ => {
                let (sky, block) = self.light_at(at);
                if sky.max(block) <= 8 {
                    return false;
                }
                let tag = match short {
                    "wolf" => "minecraft:wolves_spawnable_on".to_string(),
                    "fox" => "minecraft:foxes_spawnable_on".to_string(),
                    "armadillo" => "minecraft:armadillo_spawnable_on".to_string(),
                    "mooshroom" | "goat" | "rabbit" | "parrot" | "frog" | "camel" => {
                        format!("minecraft:{short}s_spawnable_on")
                    }
                    "turtle" if y < SEA_LEVEL + 4 => "minecraft:sand".to_string(),
                    "turtle" => return false,
                    "polar_bear" if self.biome_at(at).ends_with("frozen_ocean") => {
                        "minecraft:polar_bears_spawnable_on_alternate".to_string()
                    }
                    _ => "minecraft:animals_spawnable_on".to_string(),
                };
                placement::tagged(data, &tag, below)
            }
        }
    }

    /// `isValidEmptySpawnBlock`.
    fn empty_for_spawn(&self, at: Pos, fire_immune: bool) -> bool {
        let data = &self.shared.world.blocks;
        let state = self.block(at);
        if data.has(state, flag::FULL_COLLISION) || data.has(state, flag::FLUID) {
            return false;
        }
        let name = data.reg.name(state);
        let signal = name.ends_with("_button")
            || name.ends_with("_pressure_plate")
            || matches!(
                name,
                "minecraft:lever"
                    | "minecraft:redstone_torch"
                    | "minecraft:redstone_wall_torch"
                    | "minecraft:redstone_block"
                    | "minecraft:detector_rail"
                    | "minecraft:repeater"
                    | "minecraft:comparator"
                    | "minecraft:redstone_wire"
                    | "minecraft:observer"
                    | "minecraft:daylight_detector"
                    | "minecraft:target"
                    | "minecraft:trapped_chest"
                    | "minecraft:tripwire_hook"
            );
        let burns = matches!(
            name,
            "minecraft:fire" | "minecraft:soul_fire" | "minecraft:magma_block"
        ) && !fire_immune;
        let hurts = matches!(
            name,
            "minecraft:cactus"
                | "minecraft:sweet_berry_bush"
                | "minecraft:wither_rose"
                | "minecraft:powder_snow"
        );
        !signal
            && !burns
            && !hurts
            && !placement::tagged(data, "minecraft:prevent_mob_spawning_inside", state)
    }

    /// `Monster.isDarkEnoughToSpawn`: пороги берутся из типа измерения.
    fn dark_enough(&mut self, at: Pos) -> bool {
        let (sky, block) = self.light_at(at);
        if i32::from(sky) > self.random.next_int_bounded(32) {
            return false;
        }
        let dimension = self.dimension.index();
        let nether = dimension == Dimension::NETHER.index();
        if !nether && block > 0 {
            return false;
        }
        let (_, thunder) = self.weather.levels();
        let darken = if thunder > 0.9 { 10 } else { self.sky_darken() };
        let brightness = (i32::from(sky) - darken).max(i32::from(block));
        let limit = if nether {
            7
        } else if dimension == Dimension::END.index() {
            15
        } else {
            self.random.next_int_bounded(8)
        };
        brightness <= limit
    }
}
