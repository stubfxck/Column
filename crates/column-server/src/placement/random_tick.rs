//! Случайный тик блока (`BlockState.randomTick`) по классам. Порядок обращений к случайным числам
//! тот же, что у ванили.
//!
//! Пока нет: огня от лавы, спауна из портала и черепах из яиц.

mod bone_meal;

pub use bone_meal::bone_meal;

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, Weathering, flag};
use column_worldgen::features::survival::{self, DIRECTIONS, face_name};
use column_worldgen::random::Random;

use super::fire;
use super::state::chorus_connections;
use super::update::{CLIENTS, KNOWN_SHAPE, replace, replace_quietly, schedule, survives, write};
use super::{
    DOWN, EAST, NORTH, Pos, SOUTH, UP, WEST, at, bool_text, clockwise, counter_clockwise, emptied,
    facing, get, kind, offset, opposite, set, tagged, vine_holds,
};

/// Горизонтальные стороны в порядке `Direction.Plane.HORIZONTAL`.
const PLANE: [Pos; 4] = [NORTH, EAST, SOUTH, WEST];
/// Шанс меди окислиться за тик (`ChangeOverTimeBlock`).
const WEATHER_CHANCE: f32 = 0.056_888_89;
/// Шанс роста сталактита (`SpeleothemBlock`).
const GROWTH_CHANCE: f32 = 0.011_377_778;
/// Шансы капли воды и лавы перенести жидкость (`PointedDripstoneBlock`).
const WATER_DRIP_CHANCE: f32 = 0.175_781_25;
const LAVA_DRIP_CHANCE: f32 = 0.058_593_75;

/// Что капает с натека.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drip {
    Water,
    /// Вода из грязи: грязь при этом сохнет в глину.
    Mud,
    Lava,
}

impl Drip {
    /// Принимает ли такую каплю котел (`canReceiveStalactiteDrip`).
    fn fits(self, cauldron: &str) -> bool {
        match cauldron {
            "minecraft:cauldron" => true,
            "minecraft:water_cauldron" => self != Self::Lava,
            _ => false,
        }
    }
}

/// `AbstractCauldronBlock.tick`: сталактит над котлом доливает в него воду или лаву.
pub(super) fn fill_cauldron(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    Tick { data, view, random }.fill_cauldron(state, pos);
}

/// Что после случайного тика остается сделать серверу.
pub enum Effect {
    /// Блок разрушен: игрокам идут звук и частицы.
    Broke(StateId),
    /// Саженец созрел: растить дерево ([`grow_tree`](super::grow_tree)).
    Grow,
}

/// Выполняет случайный тик блока в `pos`.
pub fn random_tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<Effect> {
    let state = at(view, pos);
    if !data.has(state, flag::RANDOM_TICKS) {
        return None;
    }
    let mut tick = Tick { data, view, random };
    if let Some(copper) = data.weathering(data.reg.block_index_of(state)) {
        tick.weather(state, pos, copper);
        return None;
    }
    match kind(data, state) {
        // лаву ваниль тикает дважды: тиком блока и тиком жидкости
        "liquid" if data.has(state, flag::LAVA) => {
            for _ in 0..2 {
                fire::lava_tick(data, tick.view, pos, tick.random);
            }
        }
        "bamboo_sapling" => tick.bamboo_shoot(pos),
        "bamboo_stalk" => tick.bamboo(state, pos),
        "beetroot" | "torchflower_crop" => {
            if tick.random.next_int_bounded(3) != 0 {
                tick.crop(state, pos);
            }
        }
        "crop" | "carrot" | "potato" => tick.crop(state, pos),
        "pitcher_crop" => tick.pitcher(state, pos),
        "stem" => tick.stem(state, pos),
        "cocoa" => {
            if tick.random.next_int_bounded(5) == 0 {
                tick.grow_age(state, pos, 2);
            }
        }
        "nether_wart" => {
            if tick.age(state) < 3 && tick.random.next_int_bounded(10) == 0 {
                tick.grow_age(state, pos, 3);
            }
        }
        "sweet_berry_bush" => {
            if tick.age(state) < 3
                && tick.random.next_int_bounded(5) == 0
                && tick.brightness(offset(pos, UP)) >= 9
            {
                tick.grow_age(state, pos, 3);
            }
        }
        "sugar_cane" => tick.sugar_cane(state, pos),
        "cactus" => tick.cactus(state, pos),
        "kelp" => tick.head(state, pos, UP, 0.14, true),
        "cave_vines" | "weeping_vines" => tick.head(state, pos, DOWN, 0.1, false),
        "twisting_vines" => tick.head(state, pos, UP, 0.1, false),
        "chorus_flower" => tick.chorus(state, pos),
        "grass" | "mycelium" => tick.spread(state, pos),
        "nylium" => {
            if !tick.lets_light(state, pos) {
                tick.put_default(pos, "minecraft:netherrack");
            }
        }
        "ice" => {
            if i32::from(tick.view.light(pos.0, pos.1, pos.2).1)
                > 11 - i32::from(data.light().dampening(state))
            {
                tick.put_default(pos, "minecraft:water");
            }
        }
        "snow_layer" => {
            if tick.view.light(pos.0, pos.1, pos.2).1 > 11 {
                tick.view.drop_resources(pos, state);
                tick.put(pos, data.air);
            }
        }
        "tinted_particle_leaves" | "untinted_particle_leaves" | "mangrove_leaves" => {
            tick.view.drop_resources(pos, state);
            tick.put(pos, emptied(data, state));
        }
        "vine" => tick.vine(state, pos),
        "mushroom" => tick.mushroom(state, pos),
        "budding_amethyst" => tick.amethyst(pos),
        "redstone_ore" => {
            let new = set(data, state, "lit", "false");
            tick.put(pos, new);
        }
        "farmland" => tick.farmland(state, pos),
        "flower_pot" => tick.potted_eyeblossom(state, pos),
        "eyeblossom" => {
            change_eyeblossom(data, tick.view, pos, state, tick.random);
        }
        "turtle_egg" => return tick.turtle_egg(state, pos).map(Effect::Broke),
        "dried_ghast" => {
            let block = data.reg.block_index_of(state);
            let wet = get(data, state, "waterlogged") == Some("true");
            let hydrated = get(data, state, "hydration").is_some_and(|v| v != "0");
            if (wet || hydrated) && !tick.view.has_block_tick(pos.0, pos.1, pos.2, block) {
                schedule(data, tick.view, state, pos, 5000);
            }
        }
        "sapling" => {
            if tick.local_brightness(offset(pos, UP)) >= 9 && tick.random.next_int_bounded(7) == 0 {
                return tick.advance_tree(state, pos);
            }
        }
        "mangrove_propagule" => {
            if get(data, state, "hanging") == Some("true") {
                tick.grow_age(state, pos, 4);
            } else if tick.random.next_int_bounded(7) == 0 {
                return tick.advance_tree(state, pos);
            }
        }
        "pointed_dripstone" => {
            let value = tick.random.next_float();
            tick.drip(state, pos, value);
            tick.speleothem(state, pos);
        }
        "sulfur_spike" => tick.speleothem(state, pos),
        _ => {}
    }
    None
}

/// `EyeblossomBlock.tryChangingState`: глазоцвет по часам открывается или закрывается и будит
/// соседей того же состояния.
pub(super) fn change_eyeblossom(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let open = data.reg.name(state) == "minecraft:open_eyeblossom";
    if data.daytime(view.day_time()).eyeblossom_open == open {
        return;
    }
    let other = if open {
        "minecraft:closed_eyeblossom"
    } else {
        "minecraft:open_eyeblossom"
    };
    let Some(new) = data.reg.default_state(other) else {
        return;
    };
    replace(data, view, pos, new, random);
    // частицы превращения берут случайные числа мира
    for _ in 0..4 {
        random.next_double();
    }
    for dz in -3..=3 {
        for dy in -2..=2 {
            for dx in -3..=3 {
                let near = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
                if at(view, near) != state {
                    continue;
                }
                let distance = f64::from(dx * dx + dy * dy + dz * dz).sqrt();
                let low = (distance * 5.0) as i32;
                let high = (distance * 10.0) as i32;
                let delay = low + random.next_int_bounded(high - low + 1);
                schedule(data, view, state, near, delay);
            }
        }
    }
}

struct Tick<'a, V, R> {
    data: &'a BlockData,
    view: &'a mut V,
    random: &'a mut R,
}

impl<V: BlockView, R: Random> Tick<'_, V, R> {
    fn at(&self, pos: Pos) -> StateId {
        at(self.view, pos)
    }

    /// `setBlock` с обновлением соседей.
    fn put(&mut self, pos: Pos, state: StateId) {
        replace(self.data, self.view, pos, state, self.random);
    }

    /// То же без `neighborChanged`: так растут посевы и лозы.
    fn put_quietly(&mut self, pos: Pos, state: StateId) {
        replace_quietly(self.data, self.view, pos, state, self.random);
    }

    /// Запись без перестройки соседей (`setBlock` с флагами 2 и 16).
    fn put_unshaped(&mut self, pos: Pos, state: StateId) {
        write(
            self.data,
            self.view,
            pos,
            state,
            KNOWN_SHAPE | CLIENTS,
            self.random,
        );
    }

    fn default_of(&self, name: &str) -> StateId {
        self.data.reg.default_state(name).unwrap_or(self.data.air)
    }

    fn put_default(&mut self, pos: Pos, name: &str) {
        let state = self.default_of(name);
        self.put(pos, state);
    }

    fn set(&self, state: StateId, property: &str, value: &str) -> StateId {
        set(self.data, state, property, value)
    }

    fn name(&self, state: StateId) -> &str {
        self.data.reg.name(state)
    }

    fn air(&self, pos: Pos) -> bool {
        self.data.is_air_state(self.at(pos))
    }

    fn same(&self, pos: Pos, state: StateId) -> bool {
        self.data.reg.block_index_of(self.at(pos)) == self.data.reg.block_index_of(state)
    }

    fn brightness(&self, pos: Pos) -> u8 {
        self.view.brightness(pos.0, pos.1, pos.2)
    }

    /// `getMaxLocalRawBrightness`: небесный свет затемняется по времени суток.
    fn local_brightness(&self, pos: Pos) -> u8 {
        let (sky, block) = self.view.light(pos.0, pos.1, pos.2);
        let (rain, thunder) = self.view.weather();
        let daytime = self.data.daytime(self.view.day_time());
        let darken = daytime.sky_darken(rain, thunder);
        sky.saturating_sub(darken).max(block)
    }

    fn age(&self, state: StateId) -> i32 {
        get(self.data, state, "age")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    fn with_age(&self, state: StateId, age: i32) -> StateId {
        self.set(state, "age", &age.to_string())
    }

    fn grow_age(&mut self, state: StateId, pos: Pos, max: i32) {
        let age = self.age(state);
        if age < max {
            let new = self.with_age(state, age + 1);
            self.put_quietly(pos, new);
        }
    }

    fn horizontal(&mut self) -> Pos {
        PLANE[self.random.next_int_bounded(4) as usize]
    }

    fn any_direction(&mut self) -> Pos {
        DIRECTIONS[self.random.next_int_bounded(6) as usize]
    }

    /// `CropBlock.getGrowthSpeed`: грядки вокруг ускоряют, такие же посевы рядом замедляют.
    fn growth_speed(&self, state: StateId, pos: Pos) -> f32 {
        let below = offset(pos, DOWN);
        let mut speed = 1.0f32;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let soil = self.at((below.0 + dx, below.1, below.2 + dz));
                let mut bonus = 0.0f32;
                if tagged(self.data, "minecraft:grows_crops", soil) {
                    let moist = get(self.data, soil, "moisture").is_some_and(|v| v != "0");
                    bonus = if moist { 3.0 } else { 1.0 };
                }
                if dx != 0 || dz != 0 {
                    bonus /= 4.0;
                }
                speed += bonus;
            }
        }
        let same = |d: Pos| self.same(offset(pos, d), state);
        let crowded = if (same(WEST) || same(EAST)) && (same(NORTH) || same(SOUTH)) {
            true
        } else {
            [(-1, 0, -1), (1, 0, -1), (1, 0, 1), (-1, 0, 1)]
                .into_iter()
                .any(same)
        };
        if crowded { speed / 2.0 } else { speed }
    }

    /// Вырастет ли посев или стебель при такой скорости.
    fn ripens(&mut self, state: StateId, pos: Pos) -> bool {
        let speed = self.growth_speed(state, pos);
        self.random.next_int_bounded((25.0 / speed) as i32 + 1) == 0
    }

    fn crop(&mut self, state: StateId, pos: Pos) {
        if self.brightness(pos) < 9 {
            return;
        }
        let max = match self.name(state) {
            "minecraft:beetroots" => 3,
            "minecraft:torchflower_crop" => 2,
            _ => 7,
        };
        let age = self.age(state);
        if age >= max || !self.ripens(state, pos) {
            return;
        }
        let new = if self.name(state) == "minecraft:torchflower_crop" && age + 1 == 2 {
            self.default_of("minecraft:torchflower")
        } else {
            self.with_age(state, age + 1)
        };
        self.put_quietly(pos, new);
    }

    fn pitcher(&mut self, state: StateId, pos: Pos) {
        if !self.ripens(state, pos) {
            return;
        }
        let age = (self.age(state) + 1).min(4);
        let above = offset(pos, UP);
        let double = age >= 3;
        let room = self.air(above) || self.name(self.at(above)) == "minecraft:pitcher_crop";
        if self.age(state) >= 4 || self.brightness(pos) < 8 || above.1 > 319 || double && !room {
            return;
        }
        let lower = self.with_age(state, age);
        self.put_quietly(pos, lower);
        if double {
            let upper = self.set(lower, "half", "upper");
            self.put(above, upper);
        }
    }

    fn stem(&mut self, state: StateId, pos: Pos) {
        if self.brightness(pos) < 9 || !self.ripens(state, pos) {
            return;
        }
        if self.age(state) < 7 {
            self.grow_age(state, pos, 7);
            return;
        }
        let (fruit, attached, support) = if self.name(state) == "minecraft:melon_stem" {
            (
                "minecraft:melon",
                "minecraft:attached_melon_stem",
                "minecraft:supports_melon_stem_fruit",
            )
        } else {
            (
                "minecraft:pumpkin",
                "minecraft:attached_pumpkin_stem",
                "minecraft:supports_pumpkin_stem_fruit",
            )
        };
        let direction = self.horizontal();
        let next = offset(pos, direction);
        if self.air(next) && tagged(self.data, support, self.at(offset(next, DOWN))) {
            self.put_default(next, fruit);
            let stem = self.set(self.default_of(attached), "facing", face_name(direction));
            self.put(pos, stem);
        }
    }

    fn bamboo_shoot(&mut self, pos: Pos) {
        let above = offset(pos, UP);
        if self.random.next_int_bounded(3) == 0 && self.air(above) && self.brightness(above) >= 9 {
            let stalk = self.set(self.default_of("minecraft:bamboo"), "leaves", "small");
            self.put(above, stalk);
        }
    }

    fn bamboo(&mut self, state: StateId, pos: Pos) {
        let above = offset(pos, UP);
        if get(self.data, state, "stage") != Some("0")
            || self.random.next_int_bounded(3) != 0
            || !self.air(above)
            || self.brightness(above) < 9
        {
            return;
        }
        let mut height = 1;
        while height <= 16 && self.same((pos.0, pos.1 - height, pos.2), state) {
            height += 1;
        }
        if height < 16 {
            self.grow_bamboo(state, pos, height);
        }
    }

    /// `BambooStalkBlock.growBamboo`: новая верхушка над `pos`, где в стебле уже `height` блоков.
    fn grow_bamboo(&mut self, state: StateId, pos: Pos, height: i32) {
        let above = offset(pos, UP);
        let below = offset(pos, DOWN);
        let under = self.at(below);
        let two_below = offset(below, DOWN);
        let deeper = self.at(two_below);
        let leafy = self.same(below, state) && get(self.data, under, "leaves") != Some("none");
        let leaves = if leafy { "large" } else { "small" };
        let tall = self.same(two_below, state);
        if leafy && tall {
            let small = self.set(under, "leaves", "small");
            self.put(below, small);
            let bare = self.set(deeper, "leaves", "none");
            self.put(two_below, bare);
        }
        let age = if self.age(state) != 1 && !tall { 0 } else { 1 };
        let stops = height >= 11 && self.random.next_float() < 0.25 || height == 15;
        let top = self.default_of("minecraft:bamboo");
        let top = self.set(top, "age", &age.to_string());
        let top = self.set(top, "leaves", leaves);
        let top = self.set(top, "stage", if stops { "1" } else { "0" });
        self.put(above, top);
    }

    fn sugar_cane(&mut self, state: StateId, pos: Pos) {
        if !self.air(offset(pos, UP)) {
            return;
        }
        let mut height = 1;
        while self.same((pos.0, pos.1 - height, pos.2), state) {
            height += 1;
        }
        if height >= 3 {
            return;
        }
        let age = self.age(state);
        if age == 15 {
            let top = self.default_of("minecraft:sugar_cane");
            self.put(offset(pos, UP), top);
            let base = self.with_age(state, 0);
            self.put_quietly(pos, base);
        } else {
            let new = self.with_age(state, age + 1);
            self.put_quietly(pos, new);
        }
    }

    fn cactus(&mut self, state: StateId, pos: Pos) {
        let above = offset(pos, UP);
        if !self.air(above) {
            return;
        }
        let age = self.age(state);
        let mut height = 1;
        while self.same((pos.0, pos.1 - height, pos.2), state) {
            height += 1;
            if height == 3 && age == 15 {
                return;
            }
        }
        let cactus = self.default_of("minecraft:cactus");
        if age == 8 && survives(self.data, self.view, cactus, above) {
            let chance = if height >= 3 { 0.25 } else { 0.1 };
            if self.random.next_double() <= chance {
                self.put_default(above, "minecraft:cactus_flower");
            }
        } else if age == 15 && height < 3 {
            self.put(above, cactus);
            let base = self.with_age(state, 0);
            self.put_quietly(pos, base);
        }
        if age < 15 {
            let new = self.with_age(state, age + 1);
            self.put_quietly(pos, new);
        }
    }

    /// Верхушка растущего растения (`GrowingPlantHeadBlock`): в воду у ламинарии, иначе в воздух.
    fn head(&mut self, state: StateId, pos: Pos, direction: Pos, chance: f64, water: bool) {
        let age = self.age(state);
        if age >= 25 || self.random.next_double() >= chance {
            return;
        }
        let next = offset(pos, direction);
        let free = if water {
            self.name(self.at(next)) == "minecraft:water"
        } else {
            self.air(next)
        };
        if !free {
            return;
        }
        let mut grown = self.with_age(state, age + 1);
        if kind(self.data, state) == "cave_vines" {
            let berries = bool_text(self.random.next_float() < 0.11);
            grown = self.set(grown, "berries", berries);
        }
        self.put(next, grown);
    }

    fn chorus_room(&self, pos: Pos, ignore: Option<Pos>) -> bool {
        PLANE
            .into_iter()
            .all(|d| Some(d) == ignore || self.air(offset(pos, d)))
    }

    fn place_flower(&mut self, state: StateId, pos: Pos, age: i32) {
        let flower = self.default_of(self.data.reg.name(state));
        let flower = self.with_age(flower, age);
        self.put_quietly(pos, flower);
    }

    fn chorus_stem(&mut self, pos: Pos) {
        let plant = self.default_of("minecraft:chorus_plant");
        let plant = chorus_connections(self.data, self.view, pos, plant);
        self.put_quietly(pos, plant);
    }

    fn chorus(&mut self, state: StateId, pos: Pos) {
        let above = offset(pos, UP);
        let age = self.age(state);
        if !self.air(above) || above.1 > 319 || age >= 5 {
            return;
        }
        let supports =
            |tick: &Self, s: StateId| tagged(tick.data, "minecraft:supports_chorus_flower", s);
        let below = self.at(offset(pos, DOWN));
        let mut upward = false;
        let mut pillar_on_support = false;
        if supports(self, below) {
            upward = true;
        } else if self.name(below) == "minecraft:chorus_plant" {
            let mut height = 1;
            for _ in 0..4 {
                let under = self.at((pos.0, pos.1 - height - 1, pos.2));
                if self.name(under) != "minecraft:chorus_plant" {
                    pillar_on_support = supports(self, under);
                    break;
                }
                height += 1;
            }
            let bound = if pillar_on_support { 5 } else { 4 };
            upward = height < 2 || height <= self.random.next_int_bounded(bound);
        } else if self.data.is_air_state(below) {
            upward = true;
        }
        if upward && self.chorus_room(above, None) && self.air(offset(above, UP)) {
            self.chorus_stem(pos);
            self.place_flower(state, above, age);
        } else if age < 4 {
            let mut branches = self.random.next_int_bounded(4);
            if pillar_on_support {
                branches += 1;
            }
            let mut branched = false;
            for _ in 0..branches {
                let d = self.horizontal();
                let target = offset(pos, d);
                if self.air(target)
                    && self.air(offset(target, DOWN))
                    && self.chorus_room(target, Some(opposite(d)))
                {
                    self.place_flower(state, target, age + 1);
                    branched = true;
                }
            }
            if branched {
                self.chorus_stem(pos);
            } else {
                self.place_flower(state, pos, 5);
            }
        } else {
            self.place_flower(state, pos, 5);
        }
    }

    /// Пропускает ли блок сверху свет к траве или нилию (`getLightDampeningInto` меньше 15).
    fn lets_light(&self, state: StateId, pos: Pos) -> bool {
        let above = self.at(offset(pos, UP));
        self.data.light().dampening_up(state, above) < 15
    }

    fn stays_grassy(&self, state: StateId, pos: Pos) -> bool {
        let above = self.at(offset(pos, UP));
        if self.name(above) == "minecraft:snow" && get(self.data, above, "layers") == Some("1") {
            return true;
        }
        !self.data.has(above, flag::FLUID_FULL) && self.lets_light(state, pos)
    }

    /// Трава и мицелий (`SpreadingSnowyBlock`).
    fn spread(&mut self, state: StateId, pos: Pos) {
        if !self.stays_grassy(state, pos) {
            self.put_default(pos, "minecraft:dirt");
            return;
        }
        if self.local_brightness(offset(pos, UP)) < 9 {
            return;
        }
        let own = self.default_of(self.data.reg.name(state));
        for _ in 0..4 {
            let dx = self.random.next_int_bounded(3) - 1;
            let dy = self.random.next_int_bounded(5) - 3;
            let dz = self.random.next_int_bounded(3) - 1;
            let target = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
            if self.name(self.at(target)) == "minecraft:dirt"
                && self.stays_grassy(own, target)
                && !self.data.has(self.at(offset(target, UP)), flag::WATER)
            {
                let snowy = tagged(self.data, "minecraft:snow", self.at(offset(target, UP)));
                let new = self.set(own, "snowy", bool_text(snowy));
                self.put(target, new);
            }
        }
    }

    fn face(&self, state: StateId, d: Pos) -> bool {
        get(self.data, state, face_name(d)) == Some("true")
    }

    fn acceptable(&self, pos: Pos, d: Pos) -> bool {
        survival::vine_acceptable(self.view, pos, d)
    }

    fn vine_with(&self, d: Pos) -> StateId {
        self.set(self.default_of("minecraft:vine"), face_name(d), "true")
    }

    fn horizontal_faces(&self, state: StateId) -> bool {
        PLANE.into_iter().any(|d| self.face(state, d))
    }

    /// Не больше четырех лоз в коробке 9x3x9, чтобы было куда расти.
    fn can_spread(&self, state: StateId, pos: Pos) -> bool {
        let mut left = 5;
        for x in pos.0 - 4..=pos.0 + 4 {
            for y in pos.1 - 1..=pos.1 + 1 {
                for z in pos.2 - 4..=pos.2 + 4 {
                    if self.same((x, y, z), state) {
                        left -= 1;
                        if left <= 0 {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    fn vine(&mut self, state: StateId, pos: Pos) {
        if !self.view.rules().vines_spread || self.random.next_int_bounded(4) != 0 {
            return;
        }
        let d = self.any_direction();
        let above = offset(pos, UP);
        if d.1 == 0 && !self.face(state, d) {
            if self.can_spread(state, pos) {
                self.vine_sideways(state, pos, d);
            }
            return;
        }
        if d == UP && pos.1 < 319 {
            if vine_holds(self.data, self.view, pos, UP) {
                let new = self.set(state, "up", "true");
                self.put_quietly(pos, new);
                return;
            }
            if self.air(above) {
                if !self.can_spread(state, pos) {
                    return;
                }
                let mut upper = state;
                for side in PLANE {
                    if self.random.next_bool() || !self.acceptable(offset(above, side), side) {
                        upper = self.set(upper, face_name(side), "false");
                    }
                }
                if self.horizontal_faces(upper) {
                    self.put_quietly(above, upper);
                }
                return;
            }
        }
        if pos.1 > -64 {
            let below = offset(pos, DOWN);
            let under = self.at(below);
            if self.data.is_air_state(under) || self.same(below, state) {
                let before = if self.data.is_air_state(under) {
                    self.default_of("minecraft:vine")
                } else {
                    under
                };
                let mut after = before;
                for side in PLANE {
                    if self.random.next_bool() && self.face(state, side) {
                        after = self.set(after, face_name(side), "true");
                    }
                }
                if before != after && self.horizontal_faces(after) {
                    self.put_quietly(below, after);
                }
            }
        }
    }

    /// Лоза тянется вбок: в соседнюю пустую клетку или новой гранью в своей.
    fn vine_sideways(&mut self, state: StateId, pos: Pos, d: Pos) {
        let target = offset(pos, d);
        if !self.air(target) {
            if self.acceptable(target, d) {
                let new = self.set(state, face_name(d), "true");
                self.put_quietly(pos, new);
            }
            return;
        }
        let (cw, ccw) = (clockwise(d), counter_clockwise(d));
        let (cw_face, ccw_face) = (self.face(state, cw), self.face(state, ccw));
        let (cw_pos, ccw_pos) = (offset(target, cw), offset(target, ccw));
        let back = opposite(d);
        if cw_face && self.acceptable(cw_pos, cw) {
            let new = self.vine_with(cw);
            self.put_quietly(target, new);
        } else if ccw_face && self.acceptable(ccw_pos, ccw) {
            let new = self.vine_with(ccw);
            self.put_quietly(target, new);
        } else if cw_face && self.air(cw_pos) && self.acceptable(offset(pos, cw), back) {
            let new = self.vine_with(back);
            self.put_quietly(cw_pos, new);
        } else if ccw_face && self.air(ccw_pos) && self.acceptable(offset(pos, ccw), back) {
            let new = self.vine_with(back);
            self.put_quietly(ccw_pos, new);
        } else if f64::from(self.random.next_float()) < 0.05
            && self.acceptable(offset(target, UP), UP)
        {
            let new = self.vine_with(UP);
            self.put_quietly(target, new);
        }
    }

    fn mushroom_spot(&mut self, from: Pos) -> Pos {
        let dx = self.random.next_int_bounded(3) - 1;
        let up = self.random.next_int_bounded(2);
        let dy = up - self.random.next_int_bounded(2);
        let dz = self.random.next_int_bounded(3) - 1;
        (from.0 + dx, from.1 + dy, from.2 + dz)
    }

    fn mushroom_fits(&self, state: StateId, pos: Pos) -> bool {
        self.air(pos) && survives(self.data, self.view, state, pos)
    }

    fn mushroom(&mut self, state: StateId, pos: Pos) {
        if self.random.next_int_bounded(25) != 0 {
            return;
        }
        let mut left = 5;
        for x in pos.0 - 4..=pos.0 + 4 {
            for y in pos.1 - 1..=pos.1 + 1 {
                for z in pos.2 - 4..=pos.2 + 4 {
                    if self.same((x, y, z), state) {
                        left -= 1;
                        if left <= 0 {
                            return;
                        }
                    }
                }
            }
        }
        let mut from = pos;
        let mut spot = self.mushroom_spot(from);
        for _ in 0..4 {
            if self.mushroom_fits(state, spot) {
                from = spot;
            }
            spot = self.mushroom_spot(from);
        }
        if self.mushroom_fits(state, spot) {
            self.put_quietly(spot, state);
        }
    }

    fn amethyst(&mut self, pos: Pos) {
        if self.random.next_int_bounded(5) != 0 {
            return;
        }
        let d = self.any_direction();
        let target = offset(pos, d);
        let there = self.at(target);
        let water = self.data.has(there, flag::WATER) && self.data.has(there, flag::SOURCE);
        let full = self.name(there) == "minecraft:water" && self.data.has(there, flag::FLUID_FULL);
        let next = if self.data.is_air_state(there) || full {
            "minecraft:small_amethyst_bud"
        } else if facing(self.data, there) != d {
            return;
        } else {
            match self.name(there) {
                "minecraft:small_amethyst_bud" => "minecraft:medium_amethyst_bud",
                "minecraft:medium_amethyst_bud" => "minecraft:large_amethyst_bud",
                "minecraft:large_amethyst_bud" => "minecraft:amethyst_cluster",
                _ => return,
            }
        };
        let bud = self.set(self.default_of(next), "facing", face_name(d));
        let bud = self.set(bud, "waterlogged", bool_text(water));
        self.put(target, bud);
    }

    fn farmland(&mut self, state: StateId, pos: Pos) {
        let moisture: i32 = get(self.data, state, "moisture")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let water = (pos.0 - 4..=pos.0 + 4).any(|x| {
            (pos.1..=pos.1 + 1).any(|y| {
                (pos.2 - 4..=pos.2 + 4).any(|z| self.data.has(self.at((x, y, z)), flag::WATER))
            })
        });
        if water || self.view.rain_at(pos.0, pos.1 + 1, pos.2) {
            if moisture < 7 {
                let new = self.set(state, "moisture", "7");
                self.put_quietly(pos, new);
            }
        } else if moisture > 0 {
            let new = self.set(state, "moisture", &(moisture - 1).to_string());
            self.put_quietly(pos, new);
        } else if !tagged(
            self.data,
            "minecraft:maintains_farmland",
            self.at(offset(pos, UP)),
        ) {
            self.put_default(pos, "minecraft:dirt");
        }
    }

    fn potted_eyeblossom(&mut self, state: StateId, pos: Pos) {
        let open = self.name(state) == "minecraft:potted_open_eyeblossom";
        if self.data.daytime(self.view.day_time()).eyeblossom_open == open {
            return;
        }
        self.put_default(
            pos,
            if open {
                "minecraft:potted_closed_eyeblossom"
            } else {
                "minecraft:potted_open_eyeblossom"
            },
        );
        for _ in 0..4 {
            self.random.next_double();
        }
    }

    fn turtle_egg(&mut self, state: StateId, pos: Pos) -> Option<StateId> {
        let chance = self
            .data
            .daytime(self.view.day_time())
            .turtle_egg_hatch_chance;
        if !(chance > 0.0 && self.random.next_float() < chance)
            || !tagged(self.data, "minecraft:sand", self.at(offset(pos, DOWN)))
        {
            return None;
        }
        self.random.next_float(); // высота звука треска
        let hatch: u8 = get(self.data, state, "hatch")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if hatch < 2 {
            let new = self.set(state, "hatch", &(hatch + 1).to_string());
            self.put_quietly(pos, new);
            return None;
        }
        // сами черепахи появятся, когда будут сущности
        self.put(pos, self.data.air);
        Some(state)
    }

    /// `advanceTree`: сначала саженец дозревает, потом из него растет дерево.
    fn advance_tree(&mut self, state: StateId, pos: Pos) -> Option<Effect> {
        if get(self.data, state, "stage") != Some("0") {
            return Some(Effect::Grow);
        }
        let new = self.set(state, "stage", "1");
        self.put_quietly(pos, new);
        None
    }

    fn weather(&mut self, state: StateId, pos: Pos, copper: Weathering) {
        if kind(self.data, state) == "weathering_copper_door"
            && get(self.data, state, "half") != Some("lower")
            || kind(self.data, state) == "weathering_copper_chest"
                && get(self.data, state, "type") == Some("right")
        {
            return;
        }
        if self.random.next_float() >= WEATHER_CHANCE {
            return;
        }
        let Some(next) = copper.next else {
            return;
        };
        let (mut same, mut older) = (0, 0);
        for dx in -4i32..=4 {
            for dy in -4i32..=4 {
                for dz in -4i32..=4 {
                    if (dx, dy, dz) == (0, 0, 0) || dx.abs() + dy.abs() + dz.abs() > 4 {
                        continue;
                    }
                    let near = self.at((pos.0 + dx, pos.1 + dy, pos.2 + dz));
                    let Some(other) = self.data.weathering(self.data.reg.block_index_of(near))
                    else {
                        continue;
                    };
                    if other.age < copper.age {
                        return;
                    }
                    if other.age > copper.age {
                        older += 1;
                    } else {
                        same += 1;
                    }
                }
            }
        }
        let share = (older + 1) as f32 / (older + same + 1) as f32;
        if self.random.next_float() < share * share * copper.chance {
            let new = self.data.reg.with_properties_of(next, state);
            self.put(pos, new);
        }
    }

    fn is_tip(&self, state: StateId, merged: bool) -> bool {
        tagged(self.data, "minecraft:speleothems", state)
            && match get(self.data, state, "thickness") {
                Some("tip") => true,
                Some("tip_merge") => merged,
                _ => false,
            }
    }

    fn points(&self, state: StateId, direction: &str) -> bool {
        tagged(self.data, "minecraft:speleothems", state)
            && get(self.data, state, "vertical_direction") == Some(direction)
    }

    /// Начало сталактита: висит вниз и над ним не такой же блок.
    fn stalactite_start(&self, state: StateId, pos: Pos) -> bool {
        self.points(state, "down") && !self.same(offset(pos, UP), state)
    }

    /// `findBlockVertical`: первая клетка по пути, подходящая под цель.
    fn scan(
        &self,
        from: Pos,
        step: Pos,
        limit: i32,
        path: impl Fn(&Self, StateId) -> bool,
        target: impl Fn(&Self, StateId) -> bool,
    ) -> Option<Pos> {
        let mut pos = from;
        for _ in 1..limit {
            pos = offset(pos, step);
            let state = self.at(pos);
            if target(self, state) {
                return Some(pos);
            }
            if !(-64..320).contains(&pos.1) || !path(self, state) {
                return None;
            }
        }
        None
    }

    fn find_tip(&self, state: StateId, pos: Pos, limit: i32) -> Option<Pos> {
        if self.is_tip(state, false) {
            return Some(pos);
        }
        let step = if get(self.data, state, "vertical_direction") == Some("up") {
            UP
        } else {
            DOWN
        };
        self.scan(
            pos,
            step,
            limit,
            |tick, s| tick.same_column(s, state),
            |tick, s| tick.is_tip(s, false),
        )
    }

    /// Та же сосулька: тот же блок в ту же сторону.
    fn same_column(&self, a: StateId, b: StateId) -> bool {
        self.data.reg.block_index_of(a) == self.data.reg.block_index_of(b)
            && get(self.data, a, "vertical_direction") == get(self.data, b, "vertical_direction")
    }

    fn can_drip_through(&self, state: StateId) -> bool {
        self.data.is_air_state(state)
            || !(self.data.has(state, flag::SOLID_RENDER)
                || self.data.has(state, flag::FLUID)
                || self.data.has(state, flag::BLOCKS_DRIP))
    }

    fn free_tip_toward(&self, state: StateId, direction: &str, own: StateId) -> bool {
        self.is_tip(state, false)
            && self.points(state, direction)
            && self.data.reg.block_index_of(state) == self.data.reg.block_index_of(own)
    }

    /// `canTipGrow` сосульки `own`: дальше острия воздух или встречное острие того же блока.
    fn can_tip_grow(&self, own: StateId, tip: StateId, pos: Pos) -> bool {
        let down = get(self.data, tip, "vertical_direction") != Some("up");
        let next = self.at(offset(pos, if down { DOWN } else { UP }));
        if self.data.has(next, flag::FLUID) {
            return false;
        }
        self.data.is_air_state(next)
            || self.free_tip_toward(next, if down { "up" } else { "down" }, own)
    }

    fn create_speleothem(&mut self, own: StateId, pos: Pos, direction: &str, thickness: &str) {
        let there = self.at(pos);
        let water = self.data.has(there, flag::WATER) && self.data.has(there, flag::SOURCE);
        let state = self.default_of(self.data.reg.name(own));
        let state = self.set(state, "vertical_direction", direction);
        let state = self.set(state, "thickness", thickness);
        let state = self.set(state, "waterlogged", bool_text(water));
        self.put(pos, state);
    }

    /// Наращивает сосульку от `from` в сторону `direction`.
    fn grow_speleothem(&mut self, own: StateId, from: Pos, down: bool) {
        let target = offset(from, if down { DOWN } else { UP });
        let there = self.at(target);
        let (towards, back) = if down { ("down", "up") } else { ("up", "down") };
        if self.free_tip_toward(there, back, own) {
            // навстречу растущее острие: оба срастаются
            let (stalactite, stalagmite) = if back == "up" {
                (offset(target, UP), target)
            } else {
                (target, offset(target, DOWN))
            };
            self.create_speleothem(own, stalactite, "down", "tip_merge");
            self.create_speleothem(own, stalagmite, "up", "tip_merge");
        } else if self.data.is_air_state(there) || self.name(there) == "minecraft:water" {
            self.create_speleothem(own, target, towards, "tip");
        }
    }

    fn holds_stalagmite(&self, own: StateId, pos: Pos) -> bool {
        let under = self.at(offset(pos, DOWN));
        self.data.has(under, flag::STURDY_UP)
            || self.points(under, "up")
                && self.data.reg.block_index_of(under) == self.data.reg.block_index_of(own)
    }

    fn grow_stalagmite_below(&mut self, own: StateId, tip: Pos) {
        let mut pos = tip;
        for _ in 0..10 {
            pos = offset(pos, DOWN);
            let state = self.at(pos);
            if self.data.has(state, flag::FLUID) {
                return;
            }
            if self.free_tip_toward(state, "up", own) && self.can_tip_grow(own, state, pos) {
                self.grow_speleothem(own, pos, false);
                return;
            }
            let under = offset(pos, DOWN);
            if self.holds_stalagmite(own, pos) && !self.data.has(self.at(under), flag::WATER) {
                self.grow_speleothem(own, under, false);
                return;
            }
            if kind(self.data, own) == "pointed_dripstone" && !self.can_drip_through(state) {
                return;
            }
        }
    }

    fn speleothem(&mut self, state: StateId, pos: Pos) {
        if self.random.next_float() >= GROWTH_CHANCE || !self.stalactite_start(state, pos) {
            return;
        }
        let (base, length) = if kind(self.data, state) == "sulfur_spike" {
            ("minecraft:sulfur", 2)
        } else {
            ("minecraft:dripstone_block", 7)
        };
        if self.name(self.at(offset(pos, UP))) != base {
            return;
        }
        // натечный камень растет только под водой, стоящей над опорой
        let supply = self.at(offset(offset(pos, UP), UP));
        if base == "minecraft:dripstone_block"
            && !(self.data.has(supply, flag::WATER) && self.data.has(supply, flag::SOURCE))
        {
            return;
        }
        let Some(tip) = self.find_tip(state, pos, length) else {
            return;
        };
        let at_tip = self.at(tip);
        let hanging = self.points(at_tip, "down")
            && get(self.data, at_tip, "thickness") == Some("tip")
            && get(self.data, at_tip, "waterlogged") != Some("true");
        if !hanging || !self.can_tip_grow(state, at_tip, tip) {
            return;
        }
        if self.random.next_bool() {
            self.grow_speleothem(state, tip, true);
        } else {
            self.grow_stalagmite_below(state, tip);
        }
    }

    /// Клетка с источником капель над сталактитом: над первым чужим блоком вверх по нему.
    fn drip_source(&self, state: StateId, pos: Pos) -> Option<(Pos, Drip)> {
        if !self.points(state, "down") {
            return None;
        }
        let root = self.scan(
            pos,
            UP,
            11,
            |tick, s| tick.same_column(s, state),
            |tick, s| tick.data.reg.block_index_of(s) != tick.data.reg.block_index_of(state),
        )?;
        let above = offset(root, UP);
        let source = self.at(above);
        if self.name(source) == "minecraft:mud" {
            return Some((above, Drip::Mud));
        }
        if !self.data.has(source, flag::SOURCE) {
            return None;
        }
        if self.data.has(source, flag::WATER) {
            Some((above, Drip::Water))
        } else {
            self.data
                .has(source, flag::LAVA)
                .then_some((above, Drip::Lava))
        }
    }

    /// Капля переносит воду или лаву из блока над натеком в котел, а воду из грязи еще и сушит ее.
    fn drip(&mut self, state: StateId, pos: Pos, value: f32) {
        if value > WATER_DRIP_CHANCE || !self.stalactite_start(state, pos) {
            return;
        }
        let Some((source, drop)) = self.drip_source(state, pos) else {
            return;
        };
        let chance = if drop == Drip::Lava {
            LAVA_DRIP_CHANCE
        } else {
            WATER_DRIP_CHANCE
        };
        if value >= chance {
            return;
        }
        let Some(tip) = self.find_tip(state, pos, 11) else {
            return;
        };
        if drop == Drip::Mud {
            self.put_default(source, "minecraft:clay");
            return;
        }
        if let Some(cauldron) = self.scan(
            tip,
            DOWN,
            11,
            |tick, s| tick.can_drip_through(s),
            |tick, s| drop.fits(tick.name(s)),
        ) {
            let there = self.at(cauldron);
            schedule(
                self.data,
                self.view,
                there,
                cauldron,
                50 + tip.1 - cauldron.1,
            );
        }
    }

    fn fill_cauldron(&mut self, state: StateId, pos: Pos) {
        let Some(tip) = self.scan(
            pos,
            UP,
            11,
            |tick, s| tick.can_drip_through(s),
            |tick, s| {
                tick.points(s, "down")
                    && get(tick.data, s, "thickness") == Some("tip")
                    && get(tick.data, s, "waterlogged") != Some("true")
            },
        ) else {
            return;
        };
        let Some((_, drop)) = self.drip_source(self.at(tip), tip) else {
            return;
        };
        if !drop.fits(self.name(state)) {
            return;
        }
        match self.name(state) {
            "minecraft:cauldron" if drop == Drip::Lava => {
                self.put_default(pos, "minecraft:lava_cauldron");
            }
            "minecraft:cauldron" => self.put_default(pos, "minecraft:water_cauldron"),
            _ => {
                let level: u8 = get(self.data, state, "level")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(3);
                if level < 3 {
                    let new = self.set(state, "level", &(level + 1).to_string());
                    self.put(pos, new);
                }
            }
        }
    }
}
