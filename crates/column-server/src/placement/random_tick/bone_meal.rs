//! Костная мука (`BoneMealItem.growCrop`, `BonemealableBlock`). Порядок обращений к случайным
//! числам тот же, что у ванили.
//!
//! Пока нет всего, что ставит features (трава, нилий, мох, грибы, азалия), светящегося лишайника
//! и роста водных растений по щелчку в воду.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::simple::mossy_topper;
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;

use super::super::grow::trunk_height;
use super::super::update::survives;
use super::super::{DOWN, Pos, UP, at, get, kind, offset, tagged};
use super::{Effect, PLANE, Tick};

/// Чем кончилась мука на блоке, что ее принимает.
pub struct Fed(pub Option<Effect>);

const FED: Option<Fed> = Some(Fed(None));

/// Шанс, что мука подействует на саженец (`SaplingBlock.isBonemealSuccess`).
const SAPLING_CHANCE: f64 = 0.45;

/// Удобряет блок в `pos`; `None`, если мука к нему неприменима.
pub fn bone_meal(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<Fed> {
    let state = at(view, pos);
    Tick { data, view, random }.feed(state, pos)
}

fn inside(y: i32) -> bool {
    (-64..320).contains(&y)
}

impl<V: BlockView, R: Random> Tick<'_, V, R> {
    fn feed(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let data = self.data;
        match kind(data, state) {
            "crop" | "carrot" | "potato" | "beetroot" | "torchflower_crop" => {
                self.feed_crop(state, pos)
            }
            "stem" => self.feed_stem(state, pos),
            "cocoa" => self.feed_age(state, pos, 2),
            "sweet_berry_bush" => self.feed_age(state, pos, 3),
            "sapling" if inside(pos.1 + trunk_height(data.reg.name(state))) => {
                self.feed_sapling(state, pos)
            }
            "mangrove_propagule" if get(data, state, "hanging") == Some("true") => {
                self.feed_age(state, pos, 4)
            }
            "mangrove_propagule" => self.feed_sapling(state, pos),
            "mangrove_leaves" => {
                let below = offset(pos, DOWN);
                if !self.air(below) {
                    return None;
                }
                let hanging = self.default_of("minecraft:mangrove_propagule");
                let hanging = self.set(hanging, "hanging", "true");
                self.put_quietly(below, hanging);
                FED
            }
            "pitcher_crop" => self.feed_pitcher(state, pos),
            "bamboo_sapling" => {
                let above = offset(pos, UP);
                if !self.air(above) || !inside(above.1) {
                    return None;
                }
                let stalk = self.set(self.default_of("minecraft:bamboo"), "leaves", "small");
                self.put(above, stalk);
                FED
            }
            "bamboo_stalk" => self.feed_bamboo(pos),
            "cave_vines" | "cave_vines_plant" => {
                if get(data, state, "berries") == Some("true") {
                    return None;
                }
                let full = self.set(state, "berries", "true");
                self.put_quietly(pos, full);
                FED
            }
            "kelp" | "weeping_vines" | "twisting_vines" => self.feed_head(state, pos),
            "kelp_plant" | "weeping_vines_plant" | "twisting_vines_plant" => {
                self.feed_body(state, pos)
            }
            "bush" | "firefly_bush" => {
                let same = self.default_of(data.reg.name(state));
                self.spread_to_side(pos, same)
            }
            "tall_dry_grass" => {
                let short = self.default_of("minecraft:short_dry_grass");
                self.spread_to_side(pos, short)
            }
            "short_dry_grass" => {
                self.put_default(pos, "minecraft:tall_dry_grass");
                FED
            }
            "tall_grass" => self.feed_tall(state, pos),
            // при четырех цветках и у высоких цветов ваниль роняет предмет: сущностей пока нет
            "flower_bed" => {
                let amount: u8 = get(data, state, "flower_amount")?.parse().ok()?;
                if amount < 4 {
                    let more = self.set(state, "flower_amount", &(amount + 1).to_string());
                    self.put_quietly(pos, more);
                }
                FED
            }
            "tall_flower" => FED,
            "rooted_dirt" => {
                let below = offset(pos, DOWN);
                if !self.air(below) || !inside(below.1) {
                    return None;
                }
                self.put_default(below, "minecraft:hanging_roots");
                FED
            }
            "hanging_moss" => self.feed_hanging_moss(state, pos),
            "mossy_carpet" => {
                if get(data, state, "bottom") != Some("true") {
                    return None;
                }
                // ваниль строит верхнюю часть дважды: для проверки и для самой установки
                if data.is_air_state(mossy_topper(self.view, pos, || true)) {
                    return None;
                }
                let topper = mossy_topper(self.view, pos, || true);
                self.put(offset(pos, UP), topper);
                FED
            }
            "seagrass" => {
                let above = offset(pos, UP);
                if self.name(self.at(above)) != "minecraft:water" {
                    return None;
                }
                let lower = self.default_of("minecraft:tall_seagrass");
                let upper = self.set(lower, "half", "upper");
                self.put_quietly(pos, lower);
                self.put_quietly(above, upper);
                FED
            }
            "sea_pickle" => self.feed_pickle(state, pos),
            "netherrack" => self.feed_netherrack(pos),
            "big_dripleaf" => {
                let above = offset(pos, UP);
                if !self.dripleaf_room(above) {
                    return None;
                }
                let facing = get(data, state, "facing")?;
                self.dripleaf(pos, "minecraft:big_dripleaf_stem", facing);
                self.dripleaf(above, "minecraft:big_dripleaf", facing);
                FED
            }
            "big_dripleaf_stem" => {
                let head = self.top_of(pos, state, UP, "minecraft:big_dripleaf")?;
                let above = offset(head, UP);
                if !self.dripleaf_room(above) {
                    return None;
                }
                let facing = get(data, state, "facing")?;
                self.dripleaf(head, "minecraft:big_dripleaf_stem", facing);
                self.dripleaf(above, "minecraft:big_dripleaf", facing);
                FED
            }
            "small_dripleaf" => {
                self.grow_dripleaf(state, pos);
                FED
            }
            _ => None,
        }
    }

    fn feed_age(&mut self, state: StateId, pos: Pos, max: i32) -> Option<Fed> {
        if self.age(state) >= max {
            return None;
        }
        self.grow_age(state, pos, max);
        FED
    }

    /// `Mth.nextInt(random, 2, 5)`.
    fn two_to_five(&mut self) -> i32 {
        self.random.next_int_bounded(4) + 2
    }

    fn feed_crop(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let name = self.data.reg.name(state);
        let max = match name {
            "minecraft:beetroots" => 3,
            "minecraft:torchflower_crop" => 2,
            _ => 7,
        };
        let age = self.age(state);
        if age >= max {
            return None;
        }
        let increase = match name {
            "minecraft:torchflower_crop" => 1,
            "minecraft:beetroots" => self.two_to_five() / 3,
            _ => self.two_to_five(),
        };
        let age = (age + increase).min(max);
        let new = if name == "minecraft:torchflower_crop" && age == 2 {
            self.default_of("minecraft:torchflower")
        } else {
            self.with_age(state, age)
        };
        self.put_quietly(pos, new);
        FED
    }

    fn feed_stem(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        if self.age(state) == 7 {
            return None;
        }
        let age = (self.age(state) + self.two_to_five()).min(7);
        let new = self.with_age(state, age);
        self.put_quietly(pos, new);
        // дозревший стебель сразу получает случайный тик
        if age == 7 {
            self.stem(new, pos);
        }
        FED
    }

    fn feed_sapling(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        if f64::from(self.random.next_float()) >= SAPLING_CHANCE {
            return FED;
        }
        Some(Fed(self.advance_tree(state, pos)))
    }

    fn feed_pitcher(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let lower = |s: StateId, data: &BlockData| {
            data.reg.name(s) == "minecraft:pitcher_crop" && get(data, s, "half") == Some("lower")
        };
        let (pos, state) = if lower(state, self.data) {
            (pos, state)
        } else {
            let below = offset(pos, DOWN);
            let under = self.at(below);
            if !lower(under, self.data) {
                return None;
            }
            (below, under)
        };
        let age = self.age(state);
        let above = offset(pos, UP);
        let room = self.air(above) || self.name(self.at(above)) == "minecraft:pitcher_crop";
        let next = age + 1;
        if age >= 4 || self.brightness(pos) < 8 || !inside(above.1) || next >= 3 && !room {
            return None;
        }
        let grown = self.with_age(state, next);
        self.put_quietly(pos, grown);
        if next >= 3 {
            let upper = self.set(grown, "half", "upper");
            self.put(above, upper);
        }
        FED
    }

    /// Сколько блоков того же растения подряд в сторону `step`, не больше 16.
    fn count_along(&self, pos: Pos, step: i32) -> i32 {
        let mut count = 0;
        while count < 16
            && self.name(self.at((pos.0, pos.1 + step * (count + 1), pos.2))) == "minecraft:bamboo"
        {
            count += 1;
        }
        count
    }

    /// Может ли стебель из `height` блоков с верхушкой в `pos` вырасти еще на один.
    fn bamboo_room(&self, pos: Pos, height: i32) -> bool {
        let next = offset(pos, UP);
        height < 16
            && get(self.data, self.at(pos), "stage") != Some("1")
            && inside(next.1)
            && self.air(next)
    }

    fn feed_bamboo(&mut self, pos: Pos) -> Option<Fed> {
        let first = self.count_along(pos, 1);
        let below = self.count_along(pos, -1);
        if !self.bamboo_room((pos.0, pos.1 + first, pos.2), first + below + 1) {
            return None;
        }
        for above in first..first + 1 + self.random.next_int_bounded(2) {
            let top = (pos.0, pos.1 + above, pos.2);
            let height = above + below + 1;
            if !self.bamboo_room(top, height) {
                break;
            }
            self.grow_bamboo(self.at(top), top, height);
        }
        FED
    }

    /// Свободна ли клетка для верхушки (`canGrowInto`): у ламинарии вода, у лоз воздух.
    fn open_for(&self, pos: Pos, kelp: bool) -> bool {
        inside(pos.1)
            && if kelp {
                self.name(self.at(pos)) == "minecraft:water"
            } else {
                self.air(pos)
            }
    }

    fn feed_head(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let kind = kind(self.data, state);
        let kelp = kind == "kelp";
        let step = if kind == "weeping_vines" { DOWN } else { UP };
        let mut next = offset(pos, step);
        if !self.open_for(next, kelp) {
            return None;
        }
        let mut age = (self.age(state) + 1).min(25);
        let count = if kelp {
            1
        } else {
            // `NetherVines.getBlocksToGrowWhenBonemealed`
            let (mut chance, mut count) = (1.0f64, 0);
            while self.random.next_double() < chance {
                chance *= 0.826;
                count += 1;
            }
            count
        };
        for _ in 0..count {
            if !self.open_for(next, kelp) {
                break;
            }
            let grown = self.with_age(state, age);
            self.put(next, grown);
            next = offset(next, step);
            age = (age + 1).min(25);
        }
        FED
    }

    /// `BlockUtil.getTopConnectedBlock`: что стоит за цепочкой таких же блоков, если это `head`.
    fn top_of(&self, pos: Pos, body: StateId, step: Pos, head: &str) -> Option<Pos> {
        let mut next = offset(pos, step);
        while self.same(next, body) {
            next = offset(next, step);
        }
        (self.name(self.at(next)) == head).then_some(next)
    }

    fn feed_body(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let (step, head) = match kind(self.data, state) {
            "kelp_plant" => (UP, "minecraft:kelp"),
            "weeping_vines_plant" => (DOWN, "minecraft:weeping_vines"),
            _ => (UP, "minecraft:twisting_vines"),
        };
        let top = self.top_of(pos, state, step, head)?;
        self.feed_head(self.at(top), top)
    }

    /// `findSpreadableNeighbourPos`: блок отсаживается к случайной свободной стороне.
    fn spread_to_side(&mut self, pos: Pos, state: StateId) -> Option<Fed> {
        let fits = |tick: &Self, p: Pos| tick.air(p) && survives(tick.data, tick.view, state, p);
        if !PLANE.iter().any(|&d| fits(self, offset(pos, d))) {
            return None;
        }
        let mut sides = PLANE;
        for i in (2..=sides.len()).rev() {
            let j = self.random.next_int_bounded(i as i32) as usize;
            sides.swap(i - 1, j);
        }
        let target = sides
            .into_iter()
            .map(|d| offset(pos, d))
            .find(|&p| fits(self, p));
        if let Some(target) = target {
            self.put(target, state);
        }
        FED
    }

    /// Трава и папоротник становятся высокими.
    fn feed_tall(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let tall = if self.name(state) == "minecraft:fern" {
            "minecraft:large_fern"
        } else {
            "minecraft:tall_grass"
        };
        let lower = self.default_of(tall);
        let above = offset(pos, UP);
        if !survives(self.data, self.view, lower, pos) || !self.air(above) || !inside(above.1) {
            return None;
        }
        let upper = self.set(lower, "half", "upper");
        self.put_quietly(pos, lower);
        self.put_quietly(above, upper);
        FED
    }

    fn feed_hanging_moss(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let mut tip = pos;
        while self.same(offset(tip, DOWN), state) {
            tip = offset(tip, DOWN);
        }
        let next = offset(tip, DOWN);
        if !self.air(next) || !inside(next.1) {
            return None;
        }
        let grown = self.set(state, "tip", "true");
        self.put(next, grown);
        FED
    }

    fn feed_pickle(&mut self, state: StateId, pos: Pos) -> Option<Fed> {
        let coral = |tick: &Self, p: Pos| tagged(tick.data, "minecraft:coral_blocks", tick.at(p));
        if get(self.data, state, "waterlogged") != Some("true") || !coral(self, offset(pos, DOWN)) {
            return None;
        }
        // ромб 5x5 слоями по x, в каждой клетке две высоты
        let (mut span, mut shift) = (1, 0);
        for column in 0..5 {
            for z in 0..span {
                for y in pos.1 - 1..pos.1 + 1 {
                    let p = (pos.0 - 2 + column, y, pos.2 - shift + z);
                    if p == pos
                        || self.random.next_int_bounded(6) != 0
                        || self.name(self.at(p)) != "minecraft:water"
                        || !coral(self, offset(p, DOWN))
                    {
                        continue;
                    }
                    let count = self.random.next_int_bounded(4) + 1;
                    let pickle = self.default_of("minecraft:sea_pickle");
                    let pickle = self.set(pickle, "pickles", &count.to_string());
                    self.put(p, pickle);
                }
            }
            if column < 2 {
                span += 2;
                shift += 1;
            } else {
                span -= 2;
                shift -= 1;
            }
        }
        let full = self.set(state, "pickles", "4");
        self.put_quietly(pos, full);
        FED
    }

    fn feed_netherrack(&mut self, pos: Pos) -> Option<Fed> {
        let above = self.at(offset(pos, UP));
        if !self.data.has(above, flag::PROPAGATES_SKYLIGHT) {
            return None;
        }
        let (mut crimson, mut warped) = (false, false);
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let name = self.name(self.at((pos.0 + dx, pos.1 + dy, pos.2 + dz)));
                    crimson |= name == "minecraft:crimson_nylium";
                    warped |= name == "minecraft:warped_nylium";
                }
            }
        }
        let nylium = match (crimson, warped) {
            (true, true) if self.random.next_bool() => "minecraft:warped_nylium",
            (true, _) => "minecraft:crimson_nylium",
            (false, true) => "minecraft:warped_nylium",
            (false, false) => return None,
        };
        self.put_default(pos, nylium);
        FED
    }

    fn dripleaf_room(&self, pos: Pos) -> bool {
        inside(pos.1)
            && (self.air(pos)
                || matches!(
                    self.name(self.at(pos)),
                    "minecraft:water" | "minecraft:small_dripleaf"
                ))
    }

    /// Ставит часть большого листа, сохраняя источник воды в клетке.
    fn dripleaf(&mut self, pos: Pos, name: &str, facing: &str) {
        let wet = Fluid::of(self.data, self.at(pos)).is_some_and(|f| f.source && !f.lava);
        let state = self.default_of(name);
        let state = self.set(state, "waterlogged", if wet { "true" } else { "false" });
        let state = self.set(state, "facing", facing);
        self.put(pos, state);
    }

    /// Маленький лист вырастает в большой случайной высоты.
    fn grow_dripleaf(&mut self, state: StateId, pos: Pos) {
        if get(self.data, state, "half") != Some("lower") {
            let below = offset(pos, DOWN);
            let under = self.at(below);
            if kind(self.data, under) == "small_dripleaf" {
                self.grow_dripleaf(under, below);
            }
            return;
        }
        let Some(facing) = get(self.data, state, "facing") else {
            return;
        };
        let above = offset(pos, UP);
        let left =
            Fluid::of(self.data, self.at(above)).map_or(self.data.air, |f| f.block(self.data));
        self.put_unshaped(above, left);
        let wanted = self.two_to_five();
        let mut height = 0;
        while height < wanted && self.dripleaf_room((pos.0, pos.1 + height, pos.2)) {
            height += 1;
        }
        let leaf = pos.1 + height - 1;
        for y in pos.1..leaf {
            self.dripleaf((pos.0, y, pos.2), "minecraft:big_dripleaf_stem", facing);
        }
        self.dripleaf(
            (pos.0, leaf.max(pos.1), pos.2),
            "minecraft:big_dripleaf",
            facing,
        );
    }
}
