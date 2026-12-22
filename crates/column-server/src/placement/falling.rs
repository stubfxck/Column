//! Падающий блок как сущность (`FallingBlockEntity`): сила тяжести, столкновения, то, что делают
//! блоки с пролетающим сквозь них, и приземление. Движется только по вертикали, поэтому из
//! `Entity.move` нужна одна ось.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;

use super::update::{replace, survives, touches_water};
use super::{DOWN, Pos, at, fall_delay, get, kind, offset, remove, set, tagged};

/// Половина ширины и высота коробки (`EntityType.FALLING_BLOCK`, размеры там во `float`).
const HALF: f64 = (0.98f32 / 2.0) as f64;
const HEIGHT: f64 = 0.98f32 as f64;
const GRAVITY: f64 = 0.04;
/// Сопротивление воздуха ваниль считает в `float`.
const DRAG: f64 = 0.98f32 as f64;
/// Зазор сравнения коробок (`Shapes.collide`).
const EPSILON: f64 = 1.0e-7;
/// Насколько коробка уже при проверке блоков внутри нее.
const DEFLATE: f64 = 1.0e-5;
const ANVIL_LANDED: i32 = 1031;
const ANVIL_BROKEN: i32 = 1029;
const BLOCK_BROKEN: i32 = 2001;

pub struct Falling {
    /// Каким блоком станет после приземления.
    pub state: StateId,
    /// Середина основания.
    pub position: [f64; 3],
    /// Скорость по вертикали, блоков за тик.
    pub speed: f64,
    pub time: i32,
    fall_distance: f64,
    /// Множитель движения от паутины или рыхлого снега, в которых оказался на прошлом тике.
    stuck: Option<f64>,
    /// Подозрительный песок и разбившаяся в полете наковальня на место не встают.
    breaks: bool,
    /// Разбился или пропал так, что остается предметом.
    pub drops: bool,
    /// Горит после лавы или огня: тогда топит рыхлый снег, через который летит.
    burning: bool,
}

/// Что клетки одного шага пути делают с огнем сущности (`InsideBlockEffectApplier`).
#[derive(Default)]
struct Step {
    ignite: bool,
    extinguish: bool,
    snow: Vec<Pos>,
}

/// Свободна ли клетка для падения (`FallingBlock.isFree`).
pub(super) fn is_free(data: &BlockData, state: StateId) -> bool {
    data.is_air_state(state) || data.has(state, flag::REPLACEABLE)
}

/// `FallingBlock.tick`: блок без опоры снимается с места и становится сущностью.
pub(super) fn start(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) -> Option<StateId> {
    fall_delay(data, state)?;
    let below = at(view, offset(pos, DOWN));
    (is_free(data, below) && pos.1 >= view.dimension().vert.min_y)
        .then(|| detach(data, view, pos, state, random))
}

/// `FallingBlockEntity.fall`: на месте остается жидкость блока, сам он улетает сухим.
pub(super) fn detach(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) -> StateId {
    replace(data, view, pos, super::emptied(data, state), random);
    set(data, state, "waterlogged", "false")
}

impl Falling {
    pub fn new(data: &BlockData, pos: Pos, state: StateId) -> Self {
        Self {
            state,
            position: [
                f64::from(pos.0) + 0.5,
                f64::from(pos.1),
                f64::from(pos.2) + 0.5,
            ],
            speed: 0.0,
            time: 0,
            fall_distance: 0.0,
            stuck: None,
            breaks: kind(data, state) == "brushable",
            drops: false,
            burning: false,
        }
    }

    /// Коробка сущности: углы с наименьшими и наибольшими координатами.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let [x, y, z] = self.position;
        ([x - HALF, y, z - HALF], [x + HALF, y + HEIGHT, z + HALF])
    }

    /// Клетка, в которой стоит основание.
    pub fn cell(&self) -> Pos {
        let [x, y, z] = self.position.map(|v| v.floor() as i32);
        (x, y, z)
    }

    fn column(&self, y: i32) -> Pos {
        let cell = self.cell();
        (cell.0, y, cell.2)
    }

    /// Один тик. `true`, если сущности больше нет: встала блоком, разбилась или пропала.
    pub fn tick(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        random: &mut impl Random,
    ) -> bool {
        self.time += 1;
        self.speed -= GRAVITY;
        let from = self.position[1];
        let on_ground = self.advance(data, view, random);
        self.touch_blocks(data, view, from, on_ground, random);

        let mut pos = self.cell();
        let concrete = kind(data, self.state) == "concrete_powder";
        let mut wet = concrete && water(data, at(view, pos));
        if concrete && self.speed * self.speed > 1.0 {
            // быстрый порошок мог проскочить воду за один тик
            if let Some(cell) = self.first_hit(data, view, from, self.position[1])
                && water(data, at(view, cell))
            {
                (pos, wet) = (cell, true);
            }
        }
        if on_ground || wet {
            self.land(data, view, pos, wet, random);
            return true;
        }
        self.speed *= DRAG;
        let vert = view.dimension().vert;
        let outside = pos.1 <= vert.min_y || pos.1 >= vert.min_y + vert.height;
        let lost = self.time > 100 && outside || self.time > 600;
        self.drops = lost && !self.breaks;
        lost
    }

    /// Движение с учетом коробок блоков (`Entity.move`). `true`, если уперся снизу.
    fn advance(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        random: &mut impl Random,
    ) -> bool {
        let mut wanted = self.speed;
        if let Some(factor) = self.stuck.take() {
            wanted *= factor;
            self.speed = 0.0;
        }
        let (moved, support) = self.collide(data, view, wanted);
        let from = self.position[1];
        if moved * moved > EPSILON || wanted * wanted - moved * moved < EPSILON {
            if self.fall_distance != 0.0 && moved * moved >= 1.0 {
                let to = from + moved.signum() * moved.abs().min(8.0);
                if self.softened(data, view, from, to) {
                    self.fall_distance = 0.0;
                }
            }
            self.position[1] += moved;
        }
        let collided = wanted != moved;
        let on_ground = collided && wanted < 0.0;

        // `getOnPosLegacy`: забор, стена и калитка выше клетки и остаются опорой сами
        let under = self.column((self.position[1] - 0.2).floor() as i32);
        let effect = support
            .filter(|&p| on_ground && tall(data, at(view, p)))
            .unwrap_or(under);
        if moved < 0.0 {
            self.fall_distance -= f64::from(moved as f32);
        }
        if on_ground {
            if self.fall_distance > 0.0 {
                self.hit(data, view, effect, random);
            }
            self.fall_distance = 0.0;
        }
        if collided {
            self.speed = self.bounce(data, view, effect, on_ground, moved);
        }
        on_ground
    }

    /// Отскок (`restituteMovementAfterCollisions`): у слизи и кроватей скорость меняет знак.
    fn bounce(
        &self,
        data: &BlockData,
        view: &impl BlockView,
        under: Pos,
        below: bool,
        moved: f64,
    ) -> f64 {
        let state = at(view, under);
        let restitution = if !below
            || -self.speed < GRAVITY
            || tagged(data, "minecraft:suppresses_bounce", state)
        {
            0.0
        } else {
            match kind(data, state) {
                "slime" => 1.0,
                "bed" => f64::from(0.75f32),
                _ => 0.0,
            }
        };
        if restitution == 0.0 {
            return 0.0;
        }
        let share = moved / self.speed;
        (share * GRAVITY - self.speed) * (1.0 + share * (DRAG - 1.0)) * restitution
    }

    /// Насколько удается сдвинуться по вертикали и в какой клетке помеха.
    fn collide(&self, data: &BlockData, view: &impl BlockView, wanted: f64) -> (f64, Option<Pos>) {
        let [x, y, z] = self.position;
        let (low, high) = (y + wanted.min(0.0), y + HEIGHT + wanted.max(0.0));
        // верх коробки ваниль хранит готовым, и порядок вычитаний виден в последнем знаке
        let head = y + HEIGHT;
        let mut moved = wanted;
        let mut support = None;
        for cell_y in (low.floor() as i32 - 1)..=(high.floor() as i32) {
            let cell = self.column(cell_y);
            let base = [f64::from(cell.0), f64::from(cell.1), f64::from(cell.2)];
            for b in self.boxes(data, view, cell).iter() {
                let across = base[0] + b[0] < x + HALF - EPSILON
                    && base[0] + b[3] > x - HALF + EPSILON
                    && base[2] + b[2] < z + HALF - EPSILON
                    && base[2] + b[5] > z - HALF + EPSILON;
                if !across {
                    continue;
                }
                let (bottom, top) = (base[1] + b[1], base[1] + b[4]);
                if moved < 0.0 && top <= y + EPSILON && top - y > moved {
                    (moved, support) = (top - y, Some(cell));
                } else if moved > 0.0 && bottom >= head - EPSILON {
                    moved = moved.min(bottom - head);
                }
                if moved.abs() < EPSILON {
                    moved = 0.0;
                }
            }
        }
        (moved, support)
    }

    /// Коробки столкновения блока для падающего: у подмостков и рыхлого снега они свои.
    fn boxes(&self, data: &BlockData, view: &impl BlockView, cell: Pos) -> Vec<[f64; 6]> {
        const FULL: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let state = at(view, cell);
        let above = |height: f64| self.position[1] > f64::from(cell.1) + height - DEFLATE;
        match kind(data, state) {
            "scaffolding" => {
                if above(1.0) {
                    vec![FULL]
                } else if get(data, state, "distance") != Some("0")
                    && get(data, state, "bottom") == Some("true")
                    && above(0.0)
                {
                    vec![[0.0, 0.0, 0.0, 1.0, 0.125, 1.0]]
                } else {
                    Vec::new()
                }
            }
            "powder_snow" if self.fall_distance > 2.5 => {
                vec![[0.0, 0.0, 0.0, 1.0, f64::from(0.9f32), 1.0]]
            }
            "powder_snow" => vec![FULL],
            _ => data.collision.boxes(state, cell).to_vec(),
        }
    }

    /// Приземление на блок (`fallOn`): наковальня от удара может треснуть.
    fn hit(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        under: Pos,
        random: &mut impl Random,
    ) {
        let state = at(view, under);
        let distance = match kind(data, state) {
            "bed" => self.fall_distance * 0.5,
            "powder_snow" => return,
            "pointed_dripstone"
                if get(data, state, "vertical_direction") == Some("up")
                    && get(data, state, "thickness") == Some("tip") =>
            {
                self.fall_distance + 2.5
            }
            _ => self.fall_distance,
        };
        let blocks = (distance - 1.0).ceil() as i32;
        if kind(data, self.state) != "anvil" || blocks <= 0 {
            return;
        }
        if random.next_float() < 0.05 + blocks as f32 * 0.05 {
            let next = match data.reg.name(self.state) {
                "minecraft:anvil" => "minecraft:chipped_anvil",
                "minecraft:chipped_anvil" => "minecraft:damaged_anvil",
                _ => {
                    self.breaks = true;
                    return;
                }
            };
            if let Some(worn) = data.reg.default_state(next) {
                let facing = get(data, self.state, "facing").unwrap_or("north");
                self.state = set(data, worn, "facing", facing);
            }
        }
    }

    /// `stepOn` под стоящим и `entityInside` всех клеток, через которые прошла коробка. Огонь,
    /// вода и снег действуют после обхода, по порядку шагов.
    fn touch_blocks(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        from: f64,
        on_ground: bool,
        random: &mut impl Random,
    ) {
        if on_ground {
            let under = self.column((self.position[1] - 0.2).floor() as i32);
            step_on(data, view, under, random);
        }
        let to = self.position[1];
        let low = (from.min(to) + DEFLATE).floor() as i32;
        let high = (from.max(to) + HEIGHT - DEFLATE).floor() as i32;
        let target = (to + DEFLATE).floor() as i32..=(to + HEIGHT - DEFLATE).floor() as i32;
        let cells: Vec<i32> = if to < from {
            (low..=high).rev().collect()
        } else {
            (low..=high).collect()
        };
        // клетки, занятые еще до движения, идут одним шагом, остальные по одной
        let initial = (from + DEFLATE).floor() as i32..=(from + HEIGHT - DEFLATE).floor() as i32;
        let (mut first, mut later) = (Step::default(), Vec::new());
        let swept = (from.min(to), from.max(to) + HEIGHT);
        for y in cells {
            let cell = self.column(y);
            let state = at(view, cell);
            let mut step = Step {
                ignite: tagged(data, "minecraft:fire", state),
                ..Step::default()
            };
            match kind(data, state) {
                "web" => self.make_stuck(f64::from(0.05f32)),
                "powder_snow" => {
                    self.make_stuck(1.5);
                    step.snow.push(cell);
                    step.extinguish = true;
                }
                // пузырьковый столб действует только на то, что в нем оказалось
                "bubble_column" if target.contains(&y) || (to - from).abs() > 1.0 => {
                    let down = get(data, state, "drag") == Some("true");
                    let above = at(view, offset(cell, (0, 1, 0)));
                    let open = data.collision.boxes(above, cell).is_empty()
                        && Fluid::of(data, above).is_none();
                    self.speed = match (open, down) {
                        (true, true) => (self.speed - 0.03).max(-0.9),
                        (true, false) => (self.speed + 0.1).min(1.8),
                        (false, true) => (self.speed - 0.03).max(-0.3),
                        (false, false) => (self.speed + 0.06).min(0.7),
                    };
                    if !open {
                        self.fall_distance = 0.0;
                    }
                }
                _ => {}
            }
            if let Some((fluid, height)) = surface(data, view, cell) {
                let base = f64::from(y);
                if swept.0 + EPSILON < base + height && swept.1 - EPSILON > base {
                    step.ignite |= fluid.lava;
                    step.extinguish |= !fluid.lava;
                }
            }
            if initial.contains(&y) {
                first.ignite |= step.ignite;
                first.extinguish |= step.extinguish;
                first.snow.append(&mut step.snow);
            } else {
                later.push(step);
            }
        }
        for step in std::iter::once(first).chain(later) {
            self.burning |= step.ignite;
            for cell in step.snow {
                if self.burning
                    && let Some(old) = remove(data, view, cell, false, random)
                {
                    view.level_event(cell, BLOCK_BROKEN, i32::from(old));
                }
            }
            self.burning &= !step.extinguish;
        }
    }

    /// `makeStuckInBlock`.
    fn make_stuck(&mut self, factor: f64) {
        self.stuck = Some(factor);
        self.fall_distance = 0.0;
    }

    /// Гасят ли клетки на пути урон от падения (`FALLDAMAGE_RESETTING` и вода).
    fn softened(&self, data: &BlockData, view: &impl BlockView, from: f64, to: f64) -> bool {
        let (low, high) = (from.min(to), from.max(to));
        ((low.floor() as i32)..=(high.floor() as i32)).any(|y| {
            let state = at(view, self.column(y));
            tagged(data, "minecraft:fall_damage_resetting", state)
                || surface(data, view, self.column(y))
                    .is_some_and(|(f, top)| !f.lava && low < f64::from(y) + top)
        })
    }

    /// Первая клетка на отрезке вниз, где луч встречает коллизию или источник жидкости.
    fn first_hit(
        &self,
        data: &BlockData,
        view: &impl BlockView,
        from: f64,
        to: f64,
    ) -> Option<Pos> {
        if to >= from {
            return None;
        }
        ((to.floor() as i32)..=(from.floor() as i32))
            .rev()
            .find_map(|y| {
                let cell = self.column(y);
                let state = at(view, cell);
                let base = f64::from(y);
                let solid = data.collision.boxes(state, cell).iter().any(|b| {
                    b[0] <= 0.5 && b[3] >= 0.5 && b[2] <= 0.5 && b[5] >= 0.5 && base + b[4] > to
                });
                let source =
                    surface(data, view, cell).is_some_and(|(f, top)| f.source && base + top > to);
                (solid || source).then_some(cell)
            })
    }

    /// Приземление: блок встает в клетку или разбивается. Предметы не выпадают: сущностей
    /// предметов еще нет.
    fn land(
        &mut self,
        data: &BlockData,
        view: &mut impl BlockView,
        pos: Pos,
        wet: bool,
        random: &mut impl Random,
    ) {
        if self.breaks {
            return self.broken(data, view, pos);
        }
        let current = at(view, pos);
        // `canBeReplaced` с пустым предметом: у снега заменяем только один слой
        let replaceable = if kind(data, current) == "snow_layer" {
            get(data, current, "layers") == Some("1")
        } else {
            data.has(current, flag::REPLACEABLE) || data.is_air_state(current)
        };
        let concrete = kind(data, self.state) == "concrete_powder";
        let goes_on = is_free(data, at(view, offset(pos, DOWN))) && !(concrete && wet);
        if !replaceable || goes_on || !survives(data, view, self.state, pos) {
            return self.broken(data, view, pos);
        }
        let mut state = self.state;
        if Fluid::of(data, current).is_some_and(|f| f.source && !f.lava) {
            state = set(data, state, "waterlogged", "true");
        }
        if current == state {
            return self.broken(data, view, pos);
        }
        replace(data, view, pos, state, random);
        if concrete && (water(data, current) || touches_water(data, view, pos)) {
            let name = data.reg.name(state).trim_end_matches("_powder");
            if let Some(solid) = data.reg.default_state(name) {
                replace(data, view, pos, solid, random);
            }
        }
        if kind(data, state) == "anvil" {
            view.level_event(pos, ANVIL_LANDED, 0);
        }
    }

    /// `onBrokenAfterFall`.
    fn broken(&mut self, data: &BlockData, view: &mut impl BlockView, pos: Pos) {
        self.drops = !self.breaks;
        match kind(data, self.state) {
            "anvil" => view.level_event(pos, ANVIL_BROKEN, 0),
            "brushable" => {
                let center = (self.position[1] + HEIGHT / 2.0).floor() as i32;
                view.level_event(self.column(center), BLOCK_BROKEN, i32::from(self.state));
            }
            _ => {}
        }
    }
}

/// Есть ли в клетке вода, в том числе внутри залитого блока.
fn water(data: &BlockData, state: StateId) -> bool {
    Fluid::of(data, state).is_some_and(|f| !f.lava)
}

/// Жидкость клетки и высота ее поверхности.
fn surface(data: &BlockData, view: &impl BlockView, pos: Pos) -> Option<(Fluid, f64)> {
    let fluid = Fluid::of(data, at(view, pos))?;
    let above = Fluid::of(data, at(view, offset(pos, (0, 1, 0))));
    let height = if above.is_some_and(|a| a.lava == fluid.lava) {
        1.0
    } else {
        f64::from(f32::from(fluid.amount) / 9.0)
    };
    Some((fluid, height))
}

/// Блоки с коллизией выше своей клетки.
fn tall(data: &BlockData, state: StateId) -> bool {
    tagged(data, "minecraft:fences", state)
        || tagged(data, "minecraft:walls", state)
        || kind(data, state) == "fence_gate"
}

/// `stepOn` того, на чем стоит: редстоуновая руда загорается.
fn step_on(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let state = at(view, pos);
    if kind(data, state) == "redstone_ore" {
        replace(data, view, pos, set(data, state, "lit", "true"), random);
    }
}
