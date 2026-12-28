//! Блоки, которые ставит и ломает игрок: состояние при установке (`getStateForPlacement`), опора
//! (`canSurvive`) и обновление соседей (`updateShape`).
//!
//! Правила идут по классу блока из `reports/blocks.json`. Направления задаются смещениями в
//! порядке номеров `Direction`: вниз, вверх, север, юг, запад, восток. Запланированные тики блоков
//! выполняет [`tick`], тики жидкостей [`fluid_tick`]. Редстоуна и падающих сущностей еще нет:
//! механизмы не получают сигнала, песок не падает.

mod bucket;
mod command;
mod dispense;
mod end;
mod explosion;
mod falling;
mod fire;
mod fluid;
mod forcer;
mod grow;
mod lightning;
mod piston;
mod portal;
mod rail;
mod random_tick;
pub(crate) mod ray;
mod redstone;
mod signal;
mod standup;
mod state;
mod tick;
mod tool;
mod update;
mod weather;
mod wire;

use column_worldgen::blocks::StateId;
use column_worldgen::data::DataDir;
use column_worldgen::features::level::{BlockData, BlockEvent, BlockView, Sound, flag};
use column_worldgen::features::simple::{mossy_has_faces, mossy_topper};
use column_worldgen::features::survival::{self, DIRECTIONS, face_index, face_name};
use column_worldgen::fluid::Fluid;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::jmath::{floor, mth_cos, mth_sin};
use column_worldgen::random::Random;

use crate::Result;
pub use bucket::{Bucket, Eyes, Poured, use_bucket};
pub use dispense::{
    charge_anchor, drain_hive, facing_step, heap_snow, light_ahead, muddy, pour_ahead,
    scoop_ahead, set_box, wax_ahead,
};
pub use command::{clone_barrier, clone_clear, clone_place, command_place, command_placed};
pub use end::{
    PLATFORM, clear_box, end_island, end_platform, end_spike, gateway, insert_eye, is_end_gateway,
    is_end_portal, podium,
};
pub use explosion::{
    FUSE, blow_up, disturb_tnt, exploded, gusted, shattered, light_tnt, primed, seen_percent, set_fire,
};
pub use falling::Falling;

/// Блок из тех, что осыпаются без опоры.
pub(crate) fn falls(data: &BlockData, state: StateId) -> bool {
    fall_delay(data, state).is_some()
}
pub use fire::{ignite, is_fire, kindle};
pub use fluid::fluid_tick;
pub use forcer::{
    Rectangle, arrival, build as build_portal, find_spot, other_side, portal_x_axis, rectangle,
    relative, search_radius,
};
pub use grow::{grow_tree, shape_rules};
pub use lightning::{hit_target, strike_block, strike_fire};
pub use portal::is_portal;
pub use rail::detect;
pub use redstone::{play_note, powered_by, shelf_row};
pub use random_tick::{Effect, bone_meal, random_tick};
pub use standup::{anchor_stand_up, bed_stand_up, look_yaw};
use state::state_for;
pub use tick::{Ticked, post_process, tick};
pub use tool::{Tool, Tooled, use_tool};
use update::{
    CLIENTS, IMMEDIATE, KNOWN_SHAPE, NEIGHBORS, announce, notify, notify_attached, set_flags, write,
};
pub(crate) use update::{chest_partner, replace, replace_quietly, schedule, survives};

/// Событие блока дождалось очереди. Ложь, если на месте уже другой блок или он ничего не сделал;
/// истину клиенты должны получить пакетом.
pub(crate) fn run_event(
    data: &BlockData,
    view: &mut impl BlockView,
    event: BlockEvent,
    random: &mut impl Random,
) -> bool {
    let state = at(view, event.pos);
    if data.reg.block_index_of(state) != event.block {
        return false;
    }
    match kind(data, state) {
        "piston_base" => piston::trigger(data, view, event.pos, event.action, event.value, random),
        "note" => redstone::sound_note(data, view, event.pos, random),
        // колокол качается только у клиента
        "bell" => event.action == 1,
        _ => false,
    }
}

/// Шаг едущего блока в `pos`.
pub(crate) fn step_moving(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    piston::step(data, view, pos, random);
}

/// Содержимое контейнера в `pos` изменилось.
/// Сигнал блока изменился без смены состояния: соседи узнают об этом
/// (`Level.updateNeighborsAt`).
pub(crate) fn signal_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    let state = view.get(pos.0, pos.1, pos.2);
    update::notify(data, view, pos, state, random);
}

pub(crate) fn contents_changed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    redstone::contents_changed(data, view, pos, random);
}
pub use weather::precipitation;

pub type Pos = (i32, i32, i32);

pub const DOWN: Pos = DIRECTIONS[0];
pub const UP: Pos = DIRECTIONS[1];
pub const NORTH: Pos = DIRECTIONS[2];
pub const SOUTH: Pos = DIRECTIONS[3];
pub const WEST: Pos = DIRECTIONS[4];
pub const EAST: Pos = DIRECTIONS[5];

/// `Direction.from2DDataValue`: юг, запад, север, восток.
const HORIZONTAL: [Pos; 4] = [SOUTH, WEST, NORTH, EAST];

pub fn offset(p: Pos, d: Pos) -> Pos {
    (p.0 + d.0, p.1 + d.1, p.2 + d.2)
}

pub fn opposite(d: Pos) -> Pos {
    (-d.0, -d.1, -d.2)
}

fn clockwise(d: Pos) -> Pos {
    (-d.2, d.1, d.0)
}

fn counter_clockwise(d: Pos) -> Pos {
    (d.2, d.1, -d.0)
}

/// Обстоятельства установки блока (`BlockPlaceContext`).
struct Context {
    /// Куда встает блок.
    pub pos: Pos,
    /// Грань, по которой щелкнули.
    pub face: Pos,
    /// Точка щелчка относительно `pos`.
    pub hit: [f32; 3],
    /// Блок встает на место щелкнутого (трава, снег, вода).
    pub replacing: bool,
    /// Что стоит в `pos`: по нему лоза решает, уступать ли клетку.
    pub occupant: StateId,
    pub yaw: f32,
    pub pitch: f32,
    pub sneaking: bool,
}

/// `getHorizontalDirection`: сторона света, куда повернут взгляд.
pub fn horizontal(yaw: f32) -> Pos {
    HORIZONTAL[(floor(f64::from(yaw) / 90.0 + 0.5) & 3) as usize]
}

impl Context {
    /// `getHorizontalDirection`.
    fn horizontal(&self) -> Pos {
        horizontal(self.yaw)
    }

    /// `Direction.orderedByNearest`: шесть направлений по близости к взгляду.
    fn ordered_by_nearest(&self) -> [Pos; 6] {
        let pitch = f64::from(self.pitch * (std::f32::consts::PI / 180.0));
        let yaw = f64::from(-self.yaw * (std::f32::consts::PI / 180.0));
        let (pitch_sin, pitch_cos) = (mth_sin(pitch), mth_cos(pitch));
        let (yaw_sin, yaw_cos) = (mth_sin(yaw), mth_cos(yaw));
        let x = if yaw_sin > 0.0 { EAST } else { WEST };
        let y = if pitch_sin < 0.0 { UP } else { DOWN };
        let z = if yaw_cos > 0.0 { SOUTH } else { NORTH };
        let (x_yaw, y_mag, z_yaw) = (yaw_sin.abs(), pitch_sin.abs(), yaw_cos.abs());
        let (x_mag, z_mag) = (x_yaw * pitch_cos, z_yaw * pitch_cos);
        let [a, b, c] = if x_yaw > z_yaw {
            if y_mag > x_mag {
                [y, x, z]
            } else if z_mag > y_mag {
                [x, z, y]
            } else {
                [x, y, z]
            }
        } else if y_mag > z_mag {
            [y, z, x]
        } else if x_mag > y_mag {
            [z, x, y]
        } else {
            [z, y, x]
        };
        [a, b, c, opposite(c), opposite(b), opposite(a)]
    }

    /// `getNearestLookingDirections`: грань щелчка впереди, если блок не заменяет щелкнутый.
    fn looking(&self) -> [Pos; 6] {
        let mut order = self.ordered_by_nearest();
        if !self.replacing
            && let Some(i) = order.iter().position(|&d| d == opposite(self.face))
        {
            order[..=i].rotate_right(1);
        }
        order
    }

    /// `RotationSegment.convertToSegment`.
    fn segment(degrees: f32) -> u8 {
        (floor(f64::from(degrees * 16.0 / 360.0 + 0.5)) & 15) as u8
    }

    /// Нижняя половина (ступеньки, плиты): щелчок по верхней грани или по нижней половине боковой.
    fn bottom_half(&self) -> bool {
        self.face != DOWN && (self.face == UP || self.hit[1] <= 0.5)
    }
}

/// Задержка тика падения (`getDelayAfterPlace`); `None`, если блок не падает.
fn fall_delay(data: &BlockData, state: StateId) -> Option<i32> {
    match kind(data, state) {
        "sand" | "colored_falling" | "concrete_powder" | "anvil" | "brushable" => Some(2),
        "dragon_egg" => Some(5),
        _ => None,
    }
}

pub(crate) fn kind(data: &BlockData, state: StateId) -> &str {
    let kind = data.reg.block_of(state).kind.as_str();
    kind.strip_prefix("minecraft:").unwrap_or(kind)
}

fn set(data: &BlockData, state: StateId, property: &str, value: &str) -> StateId {
    data.reg
        .with_property(state, property, value)
        .unwrap_or(state)
}

fn get<'a>(data: &'a BlockData, state: StateId, property: &str) -> Option<&'a str> {
    data.reg.property(state, property)
}

fn bool_text(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

fn same_block(data: &BlockData, a: StateId, b: StateId) -> bool {
    data.reg.block_index_of(a) == data.reg.block_index_of(b)
}

pub(crate) fn tagged(data: &BlockData, tag: &str, state: StateId) -> bool {
    data.tag(tag).is_ok_and(|t| t[state as usize])
}

/// Внутри клетки стоячий источник воды.
fn water_source(data: &BlockData, state: StateId) -> bool {
    data.has(state, flag::WATER) && data.has(state, flag::SOURCE)
}

/// Что остается на месте убранного блока: его жидкость или воздух.
fn emptied(data: &BlockData, state: StateId) -> StateId {
    // сама жидкость никуда не девается, ни источник, ни поток
    if kind(data, state) == "liquid" {
        state
    } else if water_source(data, state) {
        data.reg
            .default_state("minecraft:water")
            .unwrap_or(data.air)
    } else {
        data.air
    }
}

fn at(view: &impl BlockView, pos: Pos) -> StateId {
    view.get(pos.0, pos.1, pos.2)
}

/// Опорная грань `face` у блока в `pos`.
fn sturdy(view: &impl BlockView, pos: Pos, face: Pos) -> bool {
    view.support(pos.0, pos.1, pos.2) & flag::sturdy_face(face) != 0
}

/// Держит ли клетка тем, что описано битом `bit`.
fn holds(view: &impl BlockView, pos: Pos, bit: u64) -> bool {
    view.support(pos.0, pos.1, pos.2) & bit != 0
}

fn flagged(data: &BlockData, view: &impl BlockView, pos: Pos, bit: u64) -> bool {
    data.has(at(view, pos), bit)
}

/// Направление свойства `facing` (`north`, `up`, ...).
pub(crate) fn facing(data: &BlockData, state: StateId) -> Pos {
    let name = get(data, state, "facing").unwrap_or("north");
    DIRECTIONS
        .into_iter()
        .find(|&d| face_name(d) == name)
        .unwrap_or(NORTH)
}

/// Куда смотрит крепление блока на полу, стене или потолке (`getConnectedDirection`).
fn attached_side(data: &BlockData, state: StateId) -> Pos {
    match get(data, state, "face") {
        Some("ceiling") => DOWN,
        Some("floor") => UP,
        _ => facing(data, state),
    }
}

/// Многогранный блок держится на соседе по направлению `d` (`MultifaceBlock.canAttachTo`).
fn multiface_holds(data: &BlockData, view: &impl BlockView, pos: Pos, d: Pos) -> bool {
    flagged(
        data,
        view,
        offset(pos, d),
        flag::FACE_FULL[face_index(opposite(d))],
    )
}

/// `VineBlock.canSupportAtFace`.
fn vine_holds(data: &BlockData, view: &impl BlockView, pos: Pos, d: Pos) -> bool {
    if survival::vine_acceptable(view, offset(pos, d), d) {
        return true;
    }
    let above = at(view, offset(pos, UP));
    d.1 == 0 && kind(data, above) == "vine" && get(data, above, face_name(d)) == Some("true")
}

/// `TripWireBlock.shouldConnectTo`.
fn wire_connects(data: &BlockData, neighbour: StateId, d: Pos) -> bool {
    match kind(data, neighbour) {
        "trip_wire_hook" => facing(data, neighbour) == opposite(d),
        k => k == "tripwire",
    }
}

/// Свойства `from`, перенесенные на `to` (`Block.withPropertiesOf`).
fn carry(data: &BlockData, from: StateId, to: StateId) -> StateId {
    data.reg
        .block_of(from)
        .properties
        .iter()
        .fold(to, |state, p| match data.reg.property(from, &p.name) {
            Some(value) => set(data, state, &p.name, value),
            None => state,
        })
}

/// Что берет колесико мыши по каждому состоянию блока (из `derived/pick_items.txt`).
pub fn pick_items(
    data: &DataDir,
    item_id: impl Fn(&str) -> Result<i32>,
) -> Result<FxHashMap<StateId, i32>> {
    let mut items = FxHashMap::default();
    for line in data.derived("pick_items")?.lines() {
        let fail = || format!("pick_items.txt: {line}");
        let fields: Vec<&str> = line.split(' ').collect();
        let [first, last, name] = fields[..] else {
            return Err(fail());
        };
        let first: StateId = first.parse().map_err(|_| fail())?;
        let last: StateId = last.parse().map_err(|_| fail())?;
        let item = item_id(name)?;
        items.extend((first..=last).map(|state| (state, item)));
    }
    Ok(items)
}

/// Что ставит предмет (из `derived/block_items.txt`).
#[derive(Clone, Copy)]
pub struct BlockItem {
    pub block: StateId,
    /// Настенный вариант и сторона крепления (факелы, таблички, знамена, головы).
    pub wall: Option<(StateId, Pos)>,
}

const GAME_MASTER: [&str; 7] = [
    "command_block",
    "chain_command_block",
    "repeating_command_block",
    "structure_block",
    "jigsaw",
    "test_block",
    "test_instance_block",
];

/// Таблица предметов, ставящих блоки; `item_id` дает номер предмета по имени.
pub fn block_items(
    data: &DataDir,
    blocks: &BlockData,
    item_id: impl Fn(&str) -> Result<i32>,
) -> Result<FxHashMap<i32, BlockItem>> {
    let mut items = FxHashMap::default();
    for line in data.derived("block_items")?.lines() {
        let fail = || format!("block_items.txt: {line}");
        let block = |name: &str| blocks.reg.default_state(name).ok_or_else(fail);
        let fields: Vec<&str> = line.split(' ').collect();
        let (item, value) = match fields[..] {
            [item, name] => (
                item,
                BlockItem {
                    block: block(name)?,
                    wall: None,
                },
            ),
            [item, name, wall, side] => {
                let side = DIRECTIONS
                    .into_iter()
                    .find(|&d| face_name(d) == side)
                    .ok_or_else(fail)?;
                let value = BlockItem {
                    block: block(name)?,
                    wall: Some((block(wall)?, side)),
                };
                (item, value)
            }
            _ => return Err(fail()),
        };
        // Командные и структурные блоки ставит только оператор, а операторов на сервере нет.
        if !GAME_MASTER.contains(&item.trim_start_matches("minecraft:")) {
            items.insert(item_id(item)?, value);
        }
    }
    Ok(items)
}

/// `BlockState.canBeReplaced` при установке `block`; `clicked`: это щелкнутый блок.
fn replaceable(
    data: &BlockData,
    state: StateId,
    block: StateId,
    ctx: &Context,
    clicked: bool,
) -> bool {
    let same = same_block(data, state, block);
    match kind(data, state) {
        "slab" | "weathering_copper_slab" => {
            let half = get(data, state, "type");
            if half == Some("double") || !same {
                return false;
            }
            if !clicked {
                return true;
            }
            let above = ctx.hit[1] > 0.5;
            let side = ctx.face.1 == 0;
            if half == Some("bottom") {
                ctx.face == UP || above && side
            } else {
                ctx.face == DOWN || !above && side
            }
        }
        "snow_layer" => {
            let layers: u8 = get(data, state, "layers")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            if same && layers < 8 {
                !clicked || ctx.face == UP
            } else {
                layers == 1
            }
        }
        "candle" | "sea_pickle" | "turtle_egg" | "flower_bed" | "leaf_litter" if same => {
            let (property, limit) = match kind(data, state) {
                "candle" => ("candles", "4"),
                "sea_pickle" => ("pickles", "4"),
                "turtle_egg" => ("eggs", "4"),
                "flower_bed" => ("flower_amount", "4"),
                _ => ("segment_amount", "4"),
            };
            !ctx.sneaking && get(data, state, property) != Some(limit)
        }
        // `VineBlock.canBeReplaced` спрашивает лозу в клетке установки, даже когда проверяет
        // соседнюю: лоза со всеми гранями там не уступает места.
        "vine" if kind(data, ctx.occupant) == "vine" => ["up", "north", "east", "south", "west"]
            .iter()
            .any(|p| get(data, ctx.occupant, p) != Some("true")),
        "glow_lichen" | "multiface" | "sculk_vein" => {
            !same
                || DIRECTIONS
                    .iter()
                    .any(|&d| get(data, state, face_name(d)) != Some("true"))
        }
        // подмостки с подмостками в руке тоже уступают место
        "scaffolding" => same,
        _ => !same && data.has(state, flag::REPLACEABLE),
    }
}

/// Ставит предмет в порядке `BlockItem.place`: блок, его соседи, затем вторая часть
/// (`setPlacedBy`). `blocked` сообщает, мешает ли блоку с такой формой кто-то из существ.
fn place(
    data: &BlockData,
    view: &mut impl BlockView,
    item: BlockItem,
    ctx: &Context,
    blocked: impl Fn(StateId) -> bool,
    random: &mut impl Random,
) {
    let pos = ctx.pos;
    let state = match item.wall {
        None => {
            state_for(data, view, item.block, ctx, random).filter(|&s| survives(data, view, s, pos))
        }
        Some((wall, attach)) => {
            let on_wall = state_for(data, view, wall, ctx, random);
            let mut found = None;
            for d in ctx.looking() {
                if d == opposite(attach) {
                    continue;
                }
                let candidate = if d == attach {
                    state_for(data, view, item.block, ctx, random)
                } else {
                    on_wall
                };
                if let Some(s) = candidate
                    && survives(data, view, s, pos)
                {
                    found = Some(s);
                    break;
                }
            }
            found
        }
    };
    let Some(state) = state.filter(|&s| !blocked(s)) else {
        return;
    };
    // `DoubleHighBlockItem`: клетка сверху сначала становится водой или воздухом без обновлений.
    if matches!(
        kind(data, state),
        "door" | "weathering_copper_door" | "double_plant" | "tall_flower" | "small_dripleaf"
    ) {
        let above = offset(pos, UP);
        let water = data.has(at(view, above), flag::WATER);
        let cleared = data.reg.default_state("minecraft:water");
        let cleared = cleared.filter(|_| water).unwrap_or(data.air);
        let flags = NEIGHBORS | CLIENTS | IMMEDIATE | KNOWN_SHAPE;
        set_flags(data, view, above, cleared, flags, random);
    }
    // `BedItem` ставит изножье без обновления соседей.
    let flags = if kind(data, state) == "bed" {
        CLIENTS | IMMEDIATE | KNOWN_SHAPE
    } else {
        NEIGHBORS | CLIENTS | IMMEDIATE
    };
    if !set_flags(data, view, pos, state, flags, random) {
        return;
    }
    set_placed_by(data, view, state, pos, random);
    redstone::placed_by(data, view, pos);
    // `BlockItem.place`: звучит то, что в клетке в итоге стоит; поставивший слышит это у себя
    if let Some(sound) = data.place_sound(at(view, pos)) {
        view.sound(Sound {
            pos,
            source: redstone::BLOCKS,
            name: sound.name.clone(),
            volume: (sound.volume + 1.0) / 2.0,
            pitch: sound.pitch * 0.8,
            own: true,
        });
    }
}

/// `Block.setPlacedBy`: вторая половина двери, растения или кровати и верх мшистого ковра.
fn set_placed_by(
    data: &BlockData,
    view: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    random: &mut impl Random,
) {
    let placed = at(view, pos);
    if !same_block(data, placed, state) {
        return;
    }
    if kind(data, placed) == "dried_ghast" {
        let wet = get(data, placed, "waterlogged") == Some("true");
        let way = if wet { "place_in_water" } else { "place" };
        let name = format!("minecraft:block.dried_ghast.{way}");
        redstone::knock(view, pos, name, 1.0, 1.0, false);
    }
    let above = offset(pos, UP);
    let upper = set(
        data,
        data.reg.block_of(placed).default_state,
        "half",
        "upper",
    );
    let soaked = |view: &_, state: StateId| {
        if data.reg.has_property(state, "waterlogged") {
            let water = flagged(data, view, above, flag::WATER);
            set(data, state, "waterlogged", bool_text(water))
        } else {
            state
        }
    };
    let (next, other) = match kind(data, placed) {
        "door" | "weathering_copper_door" => (above, set(data, placed, "half", "upper")),
        "double_plant" | "tall_flower" => (above, soaked(view, upper)),
        "small_dripleaf" => {
            let facing = get(data, placed, "facing").unwrap_or("north");
            (above, soaked(view, set(data, upper, "facing", facing)))
        }
        "bed" => (
            offset(pos, facing(data, placed)),
            set(data, placed, "part", "head"),
        ),
        "mossy_carpet" => {
            let topper = mossy_topper(view, pos, || random.next_bool());
            if data.is_air_state(topper) || !mossy_has_faces(view, topper) {
                return;
            }
            (above, topper)
        }
        _ => return,
    };
    replace(data, view, next, other, random);
}

/// `Level.destroyBlock`: убирает блок, оставляя его жидкость, и обновляет соседей; возвращает
/// прежнее состояние. Разрушенный блок оставляет добычу.
pub fn destroy(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<StateId> {
    remove(data, view, pos, true, random)
}

/// Блок ломает игрок. Добычу своего блока он считает сам, поэтому `drops` тогда ложно, а
/// едущий блок забирает с собой выпустившее его основание.
pub(crate) fn remove(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    drops: bool,
    random: &mut impl Random,
) -> Option<StateId> {
    let state = at(view, pos);
    let left = emptied(data, state);
    let flags = NEIGHBORS | CLIENTS;
    if data.is_air_state(state) || left == state || !write(data, view, pos, left, flags, random) {
        return None;
    }
    if drops {
        view.drop_resources(pos, state);
    }
    announce(data, view, pos, state, left, flags, random);
    if !drops && kind(data, state) == "moving_piston" {
        piston::ghost_removed(data, view, pos, state, random);
    }
    Some(state)
}

/// Творческое ломание игроком (`ServerPlayerGameMode.destroyBlock`). Возвращает блоки, о разрушении
/// которых сообщают остальным, по порядку: вторую половину, убранную заранее, и щелкнутый.
pub fn dig(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Vec<(Pos, StateId)> {
    let state = at(view, pos);
    let mut broken = Vec::new();
    if data.is_air_state(state) || emptied(data, state) == state {
        return broken;
    }
    if let Some((other, theirs, left)) = other_half(data, view, pos, state) {
        replace(data, view, other, left, random);
        broken.push((other, theirs));
    }
    // `PistonHeadBlock.playerWillDestroy`: основание уходит первым и без добычи
    if let Some(base) = piston::base_of(data, view, pos, state) {
        let theirs = at(view, base);
        replace(data, view, base, data.air, random);
        broken.push((base, theirs));
    }
    // вторая половина могла уже разрушить и этот блок, но о нем все равно сообщают
    if remove(data, view, pos, false, random).is_some() || !broken.is_empty() {
        broken.push((pos, state));
    }
    broken
}

/// Вторая половина, которую `playerWillDestroy` в творческом убирает раньше щелкнутой, чтобы из нее
/// не выпали вещи: где она, что в ней и что там останется.
fn other_half(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
) -> Option<(Pos, StateId, StateId)> {
    let bed = kind(data, state) == "bed";
    let (other, property, value) = match kind(data, state) {
        "door"
        | "weathering_copper_door"
        | "double_plant"
        | "tall_flower"
        | "tall_seagrass"
        | "small_dripleaf"
        | "pitcher_crop"
            if get(data, state, "half") == Some("upper") =>
        {
            (offset(pos, DOWN), "half", "lower")
        }
        "bed" if get(data, state, "part") == Some("foot") => {
            (offset(pos, facing(data, state)), "part", "head")
        }
        _ => return None,
    };
    let theirs = at(view, other);
    if !same_block(data, theirs, state) || get(data, theirs, property) != Some(value) {
        return None;
    }
    // на месте растения остается вода, только если в нем был источник
    let soaked = !bed && Fluid::of(data, theirs).is_some_and(|f| f.source && !f.lava);
    let water = data.reg.default_state("minecraft:water");
    let left = water.filter(|_| soaked).unwrap_or(data.air);
    Some((other, theirs, left))
}

/// Блок сам отвечает на щелчок (меню, двери, кровати), и предмет из руки не ставится.
fn takes_click(data: &BlockData, state: StateId) -> bool {
    let name = data.reg.name(state);
    if name == "minecraft:iron_door" || name == "minecraft:iron_trapdoor" {
        return false;
    }
    matches!(
        kind(data, state),
        "chest"
            | "trapped_chest"
            | "ender_chest"
            | "copper_chest"
            | "weathering_copper_chest"
            | "barrel"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "crafting_table"
            | "enchantment_table"
            | "anvil"
            | "brewing_stand"
            | "hopper"
            | "dispenser"
            | "dropper"
            | "shulker_box"
            | "beacon"
            | "note"
            | "lever"
            | "button"
            | "door"
            | "weathering_copper_door"
            | "trapdoor"
            | "weathering_copper_trapdoor"
            | "fence_gate"
            | "bed"
            | "cartography_table"
            | "loom"
            | "stonecutter"
            | "grindstone"
            | "smithing_table"
            | "lectern"
            | "bell"
            | "repeater"
            | "comparator"
            | "crafter"
            | "daylight_detector"
    )
}

/// Каким счетчиком статистики идет щелчок по самому блоку.
pub fn click_stat(data: &BlockData, state: StateId, face: Pos, height: f32) -> Option<&'static str> {
    match kind(data, state) {
        "note" => Some("tune_noteblock"),
        "bell" if redstone::hits_bell(data, state, face, height) => Some("bell_ring"),
        _ => None,
    }
}

/// Открывает и закрывает дверь, люк или калитку, переключает рычаг.
fn interact(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    ctx: &Context,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    let property = match kind(data, state) {
        "door" | "weathering_copper_door" | "trapdoor" | "weathering_copper_trapdoor"
            if takes_click(data, state) =>
        {
            "open"
        }
        "fence_gate" => "open",
        "lever" => "powered",
        "bell" => {
            redstone::ring(view, pos, ctx.face);
            return;
        }
        _ => {
            redstone::click(data, view, pos, random);
            return;
        }
    };
    let now = get(data, state, property) != Some("true");
    let mut new = set(data, state, property, bool_text(now));
    if kind(data, state) == "fence_gate" && now && facing(data, state) == opposite(ctx.horizontal())
    {
        new = set(data, new, "facing", face_name(ctx.horizontal()));
    }
    // двери, калитки и люки соседей не будят, рычаг будит
    let lever = kind(data, new) == "lever";
    let flags = if lever {
        NEIGHBORS | CLIENTS
    } else {
        CLIENTS | IMMEDIATE
    };
    if set_flags(data, view, pos, new, flags, random) {
        if lever {
            // `LeverBlock.pull` после записи будит соседей еще раз и соседей опоры
            notify_attached(data, view, pos, new, random);
        }
        if kind(data, new).ends_with("trapdoor") && get(data, new, "waterlogged") == Some("true") {
            fluid::schedule_water(view, pos);
        }
    }
    if lever {
        let pitch = if now { 0.6 } else { 0.5 };
        let name = "minecraft:block.lever.click".to_string();
        // рычаг сервер щелкает всем: клиент рисует только частицы
        redstone::knock(view, pos, name, 0.3, pitch, false);
    } else {
        redstone::swing(data, view, pos, new, now, true, random);
    }
}

/// Разбирает фигуру голема или иссушителя: блоки пропадают с крошками, соседи узнают потом.
pub fn dismantle(
    data: &BlockData,
    view: &mut impl BlockView,
    cells: &[Pos],
    random: &mut impl Random,
) {
    for &pos in cells {
        let old = at(view, pos);
        set_flags(data, view, pos, data.air, CLIENTS, random);
        view.level_event(pos, 2001, i32::from(old));
    }
    for &pos in cells {
        notify(data, view, pos, data.air, random);
    }
}

/// Замена состояния без оглядки на соседей: так правит блоки отладочная палка.
pub fn repaint(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    random: &mut impl Random,
) {
    set_flags(data, view, pos, state, CLIENTS | KNOWN_SHAPE, random);
}

/// `onExplosionHit` порыва ветра: двери, люки, калитки, рычаги, кнопки и колокол отзываются,
/// будто их тронули. `true`, если тут горящая свеча: гасит ее зовущий.
pub fn gust(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    let free = !redstone::is(data, state, "powered");
    match kind(data, state) {
        // железные двери и люки ветру не по силам
        "door" | "weathering_copper_door"
            if get(data, state, "half") == Some("lower") && takes_click(data, state) && free =>
        {
            let open = !redstone::is(data, state, "open");
            let new = redstone::with(data, state, "open", open);
            if set_flags(data, view, pos, new, CLIENTS | IMMEDIATE, random) {
                redstone::swing(data, view, pos, new, open, false, random);
            }
        }
        "trapdoor" | "weathering_copper_trapdoor" if takes_click(data, state) && free => {
            let open = !redstone::is(data, state, "open");
            let new = redstone::with(data, state, "open", open);
            if set_flags(data, view, pos, new, CLIENTS | IMMEDIATE, random) {
                redstone::swing(data, view, pos, new, open, false, random);
                if redstone::is(data, new, "waterlogged") {
                    fluid::schedule_water(view, pos);
                }
            }
        }
        "fence_gate" if free => {
            let open = !redstone::is(data, state, "open");
            let new = redstone::with(data, state, "open", open);
            if set_flags(data, view, pos, new, CLIENTS | IMMEDIATE | NEIGHBORS, random) {
                redstone::swing(data, view, pos, new, open, false, random);
            }
        }
        "lever" => {
            let on = !redstone::is(data, state, "powered");
            let new = redstone::with(data, state, "powered", on);
            if set_flags(data, view, pos, new, NEIGHBORS | CLIENTS, random) {
                notify_attached(data, view, pos, new, random);
            }
            let pitch = if on { 0.6 } else { 0.5 };
            let name = "minecraft:block.lever.click".to_string();
            redstone::knock(view, pos, name, 0.3, pitch, false);
        }
        "button" => redstone::press_button(data, view, pos, state, false, random),
        "bell" => redstone::ring(view, pos, facing(data, state)),
        "candle" | "candle_cake" => return redstone::is(data, state, "lit"),
        _ => {}
    }
    false
}

/// Щелчок правой кнопкой по блоку.
pub struct Click {
    pub pos: Pos,
    pub face: Pos,
    /// Точка щелчка относительно `pos`.
    pub cursor: [f32; 3],
    /// Глаза игрока внутри щелкнутого блока.
    pub inside: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub sneaking: bool,
    /// В какой-то из рук есть предмет: приседающий тогда ставит его и блок не трогает.
    pub holding: bool,
}

/// Щелчок по блоку: блок реагирует сам (дверь, рычаг) или ставится `item` из руки, и соседи
/// приходят в соответствие. `true`, если щелчок забрал себе блок. `blocked` сообщает, мешает ли блоку в этой клетке кто-то из существ,
/// `random` служит случайными числами мира.
pub fn use_on(
    data: &BlockData,
    view: &mut impl BlockView,
    item: Option<BlockItem>,
    click: &Click,
    blocked: impl Fn(StateId, Pos) -> bool,
    random: &mut impl Random,
) -> bool {
    let state = at(view, click.pos);
    let mut context = Context {
        pos: click.pos,
        face: click.face,
        hit: click.cursor,
        replacing: true,
        occupant: state,
        yaw: click.yaw,
        pitch: click.pitch,
        sneaking: click.sneaking,
    };
    if !(click.sneaking && click.holding) {
        // мимо колокола щелчок достается предмету в руке
        let missed = kind(data, state) == "bell"
            && !redstone::hits_bell(data, state, click.face, click.cursor[1]);
        if takes_click(data, state) && !missed {
            interact(data, view, click.pos, &context, random);
            return true;
        }
        // крест провода щелчком сворачивается в точку и обратно
        if kind(data, state) == "redstone_wire" && redstone::click(data, view, click.pos, random) {
            return true;
        }
    }
    let Some(item) = item else {
        return false;
    };
    // Кувшинку и икру лягушек ставит только щелчок по воде (`PlaceOnWaterBlockItem`): он
    // приходит сюда клеткой воздуха над ней, а щелчок по настоящему блоку их не ставит.
    if matches!(
        data.reg.name(item.block),
        "minecraft:lily_pad" | "minecraft:frogspawn"
    ) && !data.is_air_state(state)
    {
        return false;
    }
    if !replaceable(data, state, item.block, &context, true) {
        context.pos = offset(click.pos, click.face);
        context.replacing = false;
        context.hit = [
            click.cursor[0] - click.face.0 as f32,
            click.cursor[1] - click.face.1 as f32,
            click.cursor[2] - click.face.2 as f32,
        ];
        let there = at(view, context.pos);
        context.occupant = there;
        if !replaceable(data, there, item.block, &context, false) {
            return false;
        }
    }
    if data.reg.name(item.block) == "minecraft:scaffolding"
        && !grow_scaffolding(data, view, click, &mut context)
    {
        return false;
    }
    let pos = context.pos;
    let blocked = |state| blocked(state, pos);
    place(data, view, item, &context, blocked, random);
    false
}

/// `ScaffoldingBlockItem`: щелчок по подмосткам растит их дальше, вверх или вбок. `false`,
/// если ставить некуда.
fn grow_scaffolding(
    data: &BlockData,
    view: &impl BlockView,
    click: &Click,
    ctx: &mut Context,
) -> bool {
    if kind(data, at(view, ctx.pos)) != "scaffolding" {
        // дальше семи клеток от опоры подмостки не стоят
        return tick::scaffolding_distance(data, view, ctx.pos) < 7;
    }
    let direction = match (click.sneaking, click.face) {
        (true, face) if click.inside => opposite(face),
        (true, face) => face,
        (false, UP) => horizontal(click.yaw),
        (false, _) => UP,
    };
    let mut pos = offset(ctx.pos, direction);
    let mut far = 0;
    while far < 7 {
        let there = at(view, pos);
        if kind(data, there) != "scaffolding" {
            if !data.has(there, flag::REPLACEABLE) {
                return false;
            }
            ctx.pos = pos;
            ctx.face = direction;
            ctx.hit = [direction.0, direction.1, direction.2].map(|v| 0.5 + 0.5 * v as f32);
            ctx.replacing = true;
            ctx.occupant = there;
            return true;
        }
        pos = offset(pos, direction);
        if direction.1 == 0 {
            far += 1;
        }
    }
    false
}

/// Пересекает ли коллизия блока `state` в `pos` коробку от `min` до `max`. Касание не в счет.
pub fn intersects(
    data: &BlockData,
    state: StateId,
    pos: Pos,
    min: [f64; 3],
    max: [f64; 3],
) -> bool {
    let origin = [f64::from(pos.0), f64::from(pos.1), f64::from(pos.2)];
    data.collision.boxes(state, pos).iter().any(|b| {
        (0..3).all(|i| origin[i] + b[i] < max[i] - 1e-7 && origin[i] + b[i + 3] > min[i] + 1e-7)
    })
}

#[cfg(test)]
mod tests;
