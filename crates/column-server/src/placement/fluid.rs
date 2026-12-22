//! Жидкости: растекание по тику (`FlowingFluid`, `LavaFluid`), ответ блоков воды и лавы на
//! соседей (`LiquidBlock`) и губка (`SpongeBlock`). Порядок обхода сторон и записей тот же, что у
//! ванили.

use std::collections::{HashSet, VecDeque};

use column_worldgen::blocks::StateId;
use column_worldgen::collision::covered;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::fluid::{self, Fluid};
use column_worldgen::random::Random;

use super::tick::is_water_source;
use super::update::{
    column_below, crumble, notify, replace, replace_quietly, schedule, set_block, survives,
    update_from,
};
use super::{
    DOWN, EAST, NORTH, Pos, SOUTH, UP, WEST, at, emptied, get, kind, offset, opposite, set, tagged,
};

/// `Direction.Plane.HORIZONTAL`.
const PLANE: [Pos; 4] = [NORTH, EAST, SOUTH, WEST];
/// Порядок обхода найденных сторон растекания (`EnumMap`).
const SPREAD: [Pos; 4] = [NORTH, SOUTH, WEST, EAST];
/// `LevelEvent`: шипение лавы.
const FIZZ: i32 = 1501;
/// Стока не найдено.
const FAR: u32 = 1000;

fn tick_delay(dimension: &Dimension, lava: bool) -> i32 {
    match (lava, dimension.fast_lava) {
        (false, _) => 5,
        (true, false) => 30,
        (true, true) => 10,
    }
}

/// Тик неподвижной воды: им залитый блок отвечает на изменения рядом.
pub(super) fn schedule_water(view: &mut impl BlockView, pos: Pos) {
    let delay = tick_delay(view.dimension(), false);
    view.schedule_fluid_tick(pos.0, pos.1, pos.2, fluid::WATER, delay);
}

/// `LiquidBlock.updateShape`: тик растекания, когда источник тут или у соседа.
pub(super) fn source_updated(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    neighbour: StateId,
) {
    if let Some(fluid) = Fluid::of(data, state)
        && (fluid.source || data.has(neighbour, flag::SOURCE))
    {
        let delay = tick_delay(view.dimension(), fluid.lava);
        view.schedule_fluid_tick(pos.0, pos.1, pos.2, fluid.kind(), delay);
    }
}

/// Запланированный тик жидкости типа `kind` (`ServerLevel.tickFluid`), если она все еще там.
pub fn fluid_tick(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    kind: u32,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    let Some(fluid) = Fluid::of(data, state).filter(|f| f.kind() == kind) else {
        return;
    };
    let mut flow = Flow {
        data,
        view,
        random,
        lava: fluid.lava,
    };
    flow.tick(pos, state, fluid);
}

struct Flow<'a, V, R> {
    data: &'a BlockData,
    view: &'a mut V,
    random: &'a mut R,
    lava: bool,
}

impl<V: BlockView, R: Random> Flow<'_, V, R> {
    fn state(&self, pos: Pos) -> StateId {
        at(self.view, pos)
    }

    /// Жидкость этого же вида в состоянии.
    fn same(&self, state: StateId) -> Option<Fluid> {
        Fluid::of(self.data, state).filter(|f| f.lava == self.lava)
    }

    fn is_source(&self, state: StateId) -> bool {
        self.same(state).is_some_and(|f| f.source)
    }

    fn drop_off(&self) -> u8 {
        if self.lava && !self.view.dimension().fast_lava {
            2
        } else {
            1
        }
    }

    /// Дальше стольких шагов сток не ищется (`getSlopeFindDistance`).
    fn slope_find(&self) -> u32 {
        if self.lava && !self.view.dimension().fast_lava {
            2
        } else {
            4
        }
    }

    /// `FlowingFluid.tick`.
    fn tick(&mut self, pos: Pos, mut state: StateId, fluid: Fluid) {
        let mut fluid = Some(fluid);
        if let Some(old) = fluid.filter(|f| !f.source) {
            let new = self.new_liquid(pos, self.state(pos));
            // задержка считается до записи: от нее зависят случайные числа лавы
            let delay = self.spread_delay(pos, old, new);
            match new {
                None => {
                    fluid = None;
                    state = self.data.air;
                    replace(self.data, self.view, pos, state, self.random);
                }
                Some(new) if new != old => {
                    fluid = Some(new);
                    state = new.block(self.data);
                    replace(self.data, self.view, pos, state, self.random);
                    self.view
                        .schedule_fluid_tick(pos.0, pos.1, pos.2, new.kind(), delay);
                }
                Some(_) => {}
            }
        }
        if let Some(fluid) = fluid {
            self.spread(pos, state, fluid);
        }
    }

    /// `getSpreadDelay`: прибывающая лава чаще всего ждет вчетверо дольше.
    fn spread_delay(&mut self, pos: Pos, old: Fluid, new: Option<Fluid>) -> i32 {
        let delay = tick_delay(self.view.dimension(), self.lava);
        let rising = self.lava
            && new.is_some_and(|new| !old.falling && !new.falling && new.amount > old.amount)
            && self.same(self.state(offset(pos, UP))).is_none();
        if rising && self.random.next_int_bounded(4) != 0 {
            delay * 4
        } else {
            delay
        }
    }

    /// `getNewLiquid`: чем по соседям станет клетка `pos` с блоком `state`; `None` вместо пустой
    /// жидкости.
    fn new_liquid(&self, pos: Pos, state: StateId) -> Option<Fluid> {
        let (mut highest, mut sources) = (0u8, 0);
        for d in PLANE {
            let there = self.state(offset(pos, d));
            if let Some(fluid) = self.same(there)
                && self.passes(pos, d, state, there)
            {
                sources += u32::from(fluid.source);
                highest = highest.max(fluid.amount);
            }
        }
        // вода между двумя источниками на твердом или на источнике сама становится источником
        if sources >= 2 && !self.lava {
            let below = self.state(offset(pos, DOWN));
            if self.data.has(below, flag::SOLID) || self.is_source(below) {
                return Some(Fluid::source(self.lava));
            }
        }
        let above = self.state(offset(pos, UP));
        if self.same(above).is_some() && self.passes(pos, UP, state, above) {
            return Some(Fluid::flowing(self.lava, 8, true));
        }
        let amount = highest.saturating_sub(self.drop_off());
        (amount > 0).then(|| Fluid::flowing(self.lava, amount, false))
    }

    /// `canPassThroughWall`: пропускают ли формы блоков жидкость из `from` в клетке `pos` в `to`
    /// в сторону `d`.
    fn passes(&self, pos: Pos, d: Pos, from: StateId, to: StateId) -> bool {
        let from = self.data.collision.boxes(from, pos);
        let to = self.data.collision.boxes(to, offset(pos, d));
        if full(&from) || full(&to) {
            return false;
        }
        from.is_empty() && to.is_empty() || !faces_cover(&from, &to, d)
    }

    /// `canMaybePassThrough`.
    fn may_pass(&self, pos: Pos, from: StateId, d: Pos, to: StateId) -> bool {
        !self.is_source(to) && holds_any(self.data, to) && self.passes(pos, d, from, to)
    }

    /// Принимает ли блок текучую жидкость этого вида (`canHoldSpecificFluid`).
    fn holds_flowing(&self, state: StateId) -> bool {
        holds(self.data, state, Some(Fluid::flowing(self.lava, 1, false)))
    }

    /// `isWaterHole`: есть ли куда стечь из клетки `pos` с блоком `state`.
    fn hole(&self, pos: Pos, state: StateId) -> bool {
        let below = self.state(offset(pos, DOWN));
        self.passes(pos, DOWN, state, below)
            && (self.same(below).is_some()
                || holds_any(self.data, below) && self.holds_flowing(below))
    }

    /// `spread`: сначала вниз; если вниз некуда или вокруг три источника, то в стороны.
    fn spread(&mut self, pos: Pos, state: StateId, fluid: Fluid) {
        let below = offset(pos, DOWN);
        let there = self.state(below);
        if self.may_pass(pos, state, DOWN, there) {
            let new = self.new_liquid(below, there);
            if self.replaceable(below, there, new, true) && holds(self.data, there, new) {
                self.spread_to(below, there, DOWN, new);
                if self.sources_around(pos) >= 3 {
                    self.spread_sides(pos, state, fluid);
                }
                return;
            }
        }
        if fluid.source || !self.hole(pos, state) {
            self.spread_sides(pos, state, fluid);
        }
    }

    fn spread_sides(&mut self, pos: Pos, state: StateId, fluid: Fluid) {
        let amount = if fluid.falling {
            7
        } else {
            fluid.amount.saturating_sub(self.drop_off())
        };
        if amount == 0 {
            return;
        }
        for (d, new) in self.targets(pos, state) {
            let next = offset(pos, d);
            let there = self.state(next);
            self.spread_to(next, there, d, new);
        }
    }

    /// `getSpread`: стороны с самым коротким путем к стоку и жидкость, что туда придет.
    fn targets(&self, pos: Pos, state: StateId) -> Vec<(Pos, Option<Fluid>)> {
        let mut found: [Option<Option<Fluid>>; 4] = [None; 4];
        let mut lowest = FAR;
        for d in PLANE {
            let next = offset(pos, d);
            let there = self.state(next);
            if !self.may_pass(pos, state, d, there) {
                continue;
            }
            let new = self.new_liquid(next, there);
            if !holds(self.data, there, new) {
                continue;
            }
            let distance = if self.hole(next, there) {
                0
            } else {
                self.slope(next, there, 1, opposite(d))
            };
            if distance < lowest {
                found = [None; 4];
            }
            if distance <= lowest {
                if self.replaceable(next, there, new, false)
                    && let Some(i) = SPREAD.iter().position(|&s| s == d)
                {
                    found[i] = Some(new);
                }
                lowest = distance;
            }
        }
        SPREAD
            .into_iter()
            .zip(found)
            .filter_map(|(d, new)| Some((d, new?)))
            .collect()
    }

    /// `getSlopeDistance`: за сколько шагов от `pos` найдется сток, не возвращаясь в `from`.
    fn slope(&self, pos: Pos, state: StateId, pass: u32, from: Pos) -> u32 {
        let mut lowest = FAR;
        for d in PLANE {
            if d == from {
                continue;
            }
            let next = offset(pos, d);
            let there = self.state(next);
            if !self.may_pass(pos, state, d, there) || !self.holds_flowing(there) {
                continue;
            }
            if self.hole(next, there) {
                return pass;
            }
            if pass < self.slope_find() {
                lowest = lowest.min(self.slope(next, there, pass + 1, opposite(d)));
            }
        }
        lowest
    }

    /// `canBeReplacedWith` жидкости в блоке `state`: вытеснит ли ее `new` сверху или сбоку.
    fn replaceable(&self, pos: Pos, state: StateId, new: Option<Fluid>, down: bool) -> bool {
        let Some(old) = Fluid::of(self.data, state) else {
            return true;
        };
        let water = new.is_some_and(|f| !f.lava);
        if !old.lava {
            return down && !water;
        }
        // лаву вытесняет вода, когда лавы в клетке не меньше четырех девятых
        let deep = old.amount >= 4
            || Fluid::of(self.data, self.state(offset(pos, UP))).is_some_and(|f| f.lava);
        deep && water
    }

    fn sources_around(&self, pos: Pos) -> usize {
        PLANE
            .into_iter()
            .filter(|&d| self.is_source(self.state(offset(pos, d))))
            .count()
    }

    /// `spreadTo`: жидкость приходит в клетку `pos` с блоком `state` со стороны `d`.
    fn spread_to(&mut self, pos: Pos, state: StateId, d: Pos, new: Option<Fluid>) {
        // `LavaFluid.spreadTo`: лава сверху на воду дает камень
        if self.lava && d == DOWN && Fluid::of(self.data, self.state(pos)).is_some_and(|f| !f.lava)
        {
            if kind(self.data, state) == "liquid" {
                let stone = self.data.reg.default_state("minecraft:stone");
                let stone = stone.unwrap_or(state);
                replace(self.data, self.view, pos, stone, self.random);
            }
            self.view.level_event(pos, FIZZ, 0);
            return;
        }
        if fluid::is_container(self.data, state) {
            self.place_liquid(pos, state, new);
            return;
        }
        // `beforeDestroyingBlock`: вода оставляет добычу, лава шипит
        if !self.data.is_air_state(state) {
            if self.lava {
                self.view.level_event(pos, FIZZ, 0);
            } else {
                self.view.drop_resources(pos, state);
            }
        }
        let block = new.map_or(self.data.air, |f| f.block(self.data));
        replace(self.data, self.view, pos, block, self.random);
    }

    /// `placeLiquid`: вода-источник заполняет блок с `waterlogged`, огонь в нем гаснет.
    fn place_liquid(&mut self, pos: Pos, state: StateId, new: Option<Fluid>) {
        if !holds(self.data, state, new) || get(self.data, state, "waterlogged") != Some("false") {
            return;
        }
        let mut wet = set(self.data, state, "waterlogged", "true");
        if matches!(kind(self.data, state), "candle" | "campfire") {
            wet = set(self.data, wet, "lit", "false");
        }
        replace(self.data, self.view, pos, wet, self.random);
        schedule_water(self.view, pos);
    }
}

/// `canHoldAnyFluid`.
fn holds_any(data: &BlockData, state: StateId) -> bool {
    fluid::is_container(data, state)
        || !data.has(state, flag::BLOCKS_MOTION)
            && !matches!(kind(data, state), "door" | "weathering_copper_door")
            && !tagged(data, "minecraft:signs", state)
            && !matches!(
                data.reg.name(state),
                "minecraft:ladder"
                    | "minecraft:sugar_cane"
                    | "minecraft:bubble_column"
                    | "minecraft:nether_portal"
                    | "minecraft:end_portal"
                    | "minecraft:end_gateway"
                    | "minecraft:structure_void"
            )
}

/// `canHoldSpecificFluid`: блок с `waterlogged` принимает только воду-источник.
fn holds(data: &BlockData, state: StateId, new: Option<Fluid>) -> bool {
    !fluid::is_container(data, state)
        || new == Some(Fluid::source(false))
            && !matches!(
                data.reg.name(state),
                "minecraft:kelp"
                    | "minecraft:kelp_plant"
                    | "minecraft:seagrass"
                    | "minecraft:tall_seagrass"
                    | "minecraft:barrier"
            )
            && get(data, state, "type") != Some("double")
}

/// Форма это весь куб (`Shapes.block`).
fn full(boxes: &[[f64; 6]]) -> bool {
    boxes == [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
}

/// `Shapes.mergedFaceOccludes`: закрывают ли грани двух форм на общей стороне ее целиком.
fn faces_cover(from: &[[f64; 6]], to: &[[f64; 6]], d: Pos) -> bool {
    let axis = if d.0 != 0 {
        0
    } else if d.1 != 0 {
        1
    } else {
        2
    };
    let (low, high) = if d.0 + d.1 + d.2 > 0 {
        (from, to)
    } else {
        (to, from)
    };
    // грань считается, только если вся форма кончается ровно на общей стороне
    let top = low.iter().map(|b| b[axis + 3]).fold(f64::MIN, f64::max);
    let bottom = high.iter().map(|b| b[axis]).fold(f64::MAX, f64::min);
    let (u, v) = [(1, 2), (0, 2), (0, 1)][axis];
    let touching = low
        .iter()
        .filter(|b| close(top, 1.0) && close(b[axis + 3], 1.0))
        .chain(
            high.iter()
                .filter(|b| close(bottom, 0.0) && close(b[axis], 0.0)),
        );
    let rects: Vec<[f64; 4]> = touching.map(|b| [b[u], b[v], b[u + 3], b[v + 3]]).collect();
    covered(&rects, [0.0, 0.0, 1.0, 1.0])
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-7
}

/// `onPlace` и `neighborChanged` блока воды или лавы: реакция лавы с водой, тик растекания и
/// пузырьковый столб над песком душ или магмой.
pub(super) fn liquid_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    let Some(fluid) = Fluid::of(data, state) else {
        return;
    };
    if !fluid.lava || settle(data, view, pos, random) {
        let delay = tick_delay(view.dimension(), fluid.lava);
        view.schedule_fluid_tick(pos.0, pos.1, pos.2, fluid.kind(), delay);
    }
    if is_water_source(data, state) && column_below(data, at(view, offset(pos, DOWN))).is_some() {
        schedule(data, view, state, pos, 20);
    }
}

/// `shouldSpreadLiquid` лавы: у воды она каменеет, над песком душ у синего льда становится
/// базальтом. Ложь, если блок заменен.
fn settle(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) -> bool {
    let soul = data.reg.name(at(view, offset(pos, DOWN))) == "minecraft:soul_soil";
    for d in [UP, NORTH, SOUTH, WEST, EAST] {
        let near = at(view, offset(pos, d));
        let block = if data.has(near, flag::WATER) {
            if Fluid::of(data, at(view, pos)).is_some_and(|f| f.source) {
                "minecraft:obsidian"
            } else {
                "minecraft:cobblestone"
            }
        } else if soul && data.reg.name(near) == "minecraft:blue_ice" {
            "minecraft:basalt"
        } else {
            continue;
        };
        if let Some(new) = data.reg.default_state(block) {
            replace(data, view, pos, new, random);
        }
        view.level_event(pos, FIZZ, 0);
        return false;
    }
    true
}

/// `SpongeBlock.tryAbsorbWater`: обход воды в ширину не дальше шести шагов, всего не больше 65
/// клеток. Изнутри ответа на соседа (`nested`) обновления соседей ждут конца обхода, как в очереди
/// обновлений ванили.
pub(super) fn absorb(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    nested: bool,
    random: &mut impl Random,
) {
    let mut writes = Writes(nested.then(Vec::new));
    let mut queue = VecDeque::from([(pos, 0)]);
    let mut seen = HashSet::new();
    let mut count = 0;
    while let Some((next, depth)) = queue.pop_front() {
        if !seen.insert(next) || next != pos && !drain(data, view, &mut writes, next, random) {
            continue;
        }
        count += 1;
        if count >= 65 {
            break;
        }
        if depth < 6 {
            queue.extend(DIRECTIONS.map(|d| (offset(next, d), depth + 1)));
        }
    }
    if count > 1
        && let Some(wet) = data.reg.default_state("minecraft:wet_sponge")
    {
        writes.put(data, view, pos, wet, false, random);
    }
    for (pos, state, loud) in writes.0.into_iter().flatten() {
        if loud {
            notify(data, view, pos, random);
        }
        update_from(data, view, pos, state, random);
    }
}

/// Записи губки: сразу со всеми обновлениями или с обновлениями после обхода.
struct Writes(Option<Vec<(Pos, StateId, bool)>>);

impl Writes {
    /// `setBlock` с флагом 3 (без `loud` с флагом 2).
    fn put(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        pos: Pos,
        state: StateId,
        loud: bool,
        random: &mut impl Random,
    ) {
        match &mut self.0 {
            None if loud => replace(data, view, pos, state, random),
            None => replace_quietly(data, view, pos, state, random),
            Some(later) => {
                if at(view, pos) != state && set_block(data, view, pos, state, loud, random) {
                    later.push((pos, state, loud));
                }
            }
        }
    }
}

/// Забирает воду из клетки для губки; ложь, если забирать нечего.
fn drain(
    data: &BlockData,
    view: &mut impl BlockView,
    writes: &mut Writes,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    if !data.has(state, flag::WATER) {
        return false;
    }
    match data.reg.name(state) {
        "minecraft:barrier" => false,
        _ if get(data, state, "waterlogged") == Some("true") => {
            let dry = set(data, state, "waterlogged", "false");
            writes.put(data, view, pos, dry, true, random);
            if !survives(data, view, state, pos) {
                let left = at(view, pos);
                crumble(data, view, pos, left);
                view.drop_resources(pos, left);
                writes.put(data, view, pos, emptied(data, left), true, random);
            }
            true
        }
        "minecraft:water"
        | "minecraft:bubble_column"
        | "minecraft:kelp"
        | "minecraft:kelp_plant"
        | "minecraft:seagrass"
        | "minecraft:tall_seagrass" => {
            if data.reg.name(state) != "minecraft:water" {
                view.drop_resources(pos, state);
            }
            writes.put(data, view, pos, data.air, true, random);
            true
        }
        _ => false,
    }
}
