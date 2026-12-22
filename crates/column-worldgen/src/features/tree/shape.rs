//! `StructureTemplate.updateShapeAtEdge`: пересчет форм блоков на границе постройки.

use super::Bounds;
use crate::blocks::StateId;
use crate::features::FRandom;
use crate::features::jset::Pos;
use crate::features::level::{BlockView, FeatureLevel, flag};
use crate::features::survival;
use crate::fluid::{self, Fluid};

/// Грани формы в порядке `DiscreteVoxelShape.forAllFaces`: (направление к соседу, позиция клетки).
fn for_all_faces(shape: &[bool], size: (i32, i32, i32), mut f: impl FnMut((i32, i32, i32), Pos)) {
    let (sx, sy, sz) = size;
    let full = |x: i32, y: i32, z: i32| shape[(((x * sy + y) * sz) + z) as usize];
    // Проход по оси Z: a = x, b = y, c = z.
    for a in 0..sx {
        for b in 0..sy {
            let mut last = false;
            for c in 0..=sz {
                let cur = c != sz && full(a, b, c);
                if !last && cur {
                    f((0, 0, -1), (a, b, c));
                }
                if last && !cur {
                    f((0, 0, 1), (a, b, c - 1));
                }
                last = cur;
            }
        }
    }
    // Проход по оси Y: a = z, b = x, c = y.
    for a in 0..sz {
        for b in 0..sx {
            let mut last = false;
            for c in 0..=sy {
                let cur = c != sy && full(b, c, a);
                if !last && cur {
                    f((0, -1, 0), (b, c, a));
                }
                if last && !cur {
                    f((0, 1, 0), (b, c - 1, a));
                }
                last = cur;
            }
        }
    }
    // Проход по оси X: a = y, b = z, c = x.
    for a in 0..sy {
        for b in 0..sz {
            let mut last = false;
            for c in 0..=sx {
                let cur = c != sx && full(c, a, b);
                if !last && cur {
                    f((-1, 0, 0), (c, a, b));
                }
                if last && !cur {
                    f((1, 0, 0), (c - 1, a, b));
                }
                last = cur;
            }
        }
    }
}

pub fn update_shape_at_edge(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    shape: &[bool],
    bounds: &Bounds,
) {
    let size = bounds.span();
    let min = bounds.min;
    let mut faces = Vec::new();
    for_all_faces(shape, size, |d, p| faces.push((d, p)));
    for (d, (x, y, z)) in faces {
        let pos = (min.0 + x, min.1 + y, min.2 + z);
        let npos = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
        let state = level.get(pos.0, pos.1, pos.2);
        let nstate = level.get(npos.0, npos.1, npos.2);
        let new_state = level.edge_shape(random, state, pos, d, npos, nstate);
        if state != new_state {
            level.edge_set(random, pos, new_state);
        }
        let opposite = (-d.0, -d.1, -d.2);
        let new_neighbor = level.edge_shape(random, nstate, npos, opposite, pos, new_state);
        if nstate != new_neighbor {
            level.edge_set(random, npos, new_neighbor);
        }
    }
}

/// `Block.updateFromNeighbourShapes`: состояние после обхода шести соседей в порядке
/// `UPDATE_SHAPE_ORDER` (запад, восток, север, юг, вниз, вверх).
pub fn update_from_neighbour_shapes(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
) -> StateId {
    let mut new_state = state;
    for d in [
        (-1, 0, 0),
        (1, 0, 0),
        (0, 0, -1),
        (0, 0, 1),
        (0, -1, 0),
        (0, 1, 0),
    ] {
        let npos = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
        let nstate = level.get(npos.0, npos.1, npos.2);
        new_state = update_shape(level, new_state, pos, d, npos, nstate);
    }
    new_state
}

/// `BlockState.updateShape` генерации: новая форма и тики, что ваниль ставит по пути.
pub fn update_shape(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    npos: Pos,
    nstate: StateId,
) -> StateId {
    shape_ticks(level, state, pos, dir, nstate);
    new_shape(level, state, pos, dir, npos, nstate)
}

/// Только форма для блоков, чье поведение влияет на результат рядом с деревьями; остальные
/// возвращают состояние без изменений. Нужна серверу: тики у него свои, а при выборе состояния
/// для установки ваниль их не ставит.
pub fn new_shape(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    _npos: Pos,
    nstate: StateId,
) -> StateId {
    let data = level.data();
    let kind = data.reg.block_of(state).kind.as_str();
    match kind {
        // `LeavesBlock.updateShape`: расстояние до ствола пересчитает тик.
        _ if data.is_leaves(state) => {
            let from = data.leaf_distance(nstate).unwrap_or(7) + 1;
            if from != 1 || data.leaf_distance(state).unwrap_or(7) != from {
                let block = data.reg.block_index_of(state);
                level.schedule_block_tick(pos.0, pos.1, pos.2, block, 1);
            }
            state
        }
        // Растения: не выжившее без опоры превращается в воздух.
        "minecraft:flower"
        | "minecraft:tall_grass"
        | "minecraft:bush"
        | "minecraft:sapling"
        | "minecraft:sweet_berry_bush"
        | "minecraft:firefly_bush"
        | "minecraft:eyeblossom"
        | "minecraft:flower_bed"
        | "minecraft:dry_vegetation"
        | "minecraft:azalea"
        | "minecraft:mangrove_propagule"
        | "minecraft:mushroom" => {
            if survival::can_survive(level, state, pos.0, pos.1, pos.2) {
                state
            } else {
                data.air
            }
        }
        // `HangingMossBlock.updateShape`: это кончик, если снизу не такой же блок; без опоры
        // сверху он ломается тиком.
        "minecraft:hanging_moss" => {
            use crate::features::level::flag;
            let above = level.get(pos.0, pos.1 + 1, pos.2);
            let block = data.reg.block_index_of(state);
            if !data.has(above, flag::FACE_FULL[0]) && data.reg.block_index_of(above) != block {
                level.schedule_block_tick(pos.0, pos.1, pos.2, block, 1);
            }
            let data = level.data();
            let below = level.get(pos.0, pos.1 - 1, pos.2);
            let same = data.reg.block_index_of(below) == data.reg.block_index_of(state);
            data.reg
                .with_property(state, "tip", if same { "false" } else { "true" })
                .unwrap_or(state)
        }
        "minecraft:double_plant" | "minecraft:tall_flower" => {
            let lower = data.reg.property(state, "half") == Some("lower");
            let same_block = data.reg.block_index_of(nstate) == data.reg.block_index_of(state);
            let half_differs =
                data.reg.property(nstate, "half") != data.reg.property(state, "half");
            let up = dir == (0, 1, 0);
            let vertical = dir.1 != 0;
            // Недостающая половина разрушает оставшуюся.
            if !vertical || lower != up || (same_block && half_differs) {
                if survival::can_survive(level, state, pos.0, pos.1, pos.2) {
                    state
                } else {
                    data.air
                }
            } else {
                data.air
            }
        }
        "minecraft:grass" | "minecraft:snowy_dirt" | "minecraft:mycelium" => {
            if dir == (0, 1, 0) {
                let snowy = data
                    .tag("minecraft:snow")
                    .map(|t| t[nstate as usize])
                    .unwrap_or(false);
                data.reg
                    .with_property(state, "snowy", if snowy { "true" } else { "false" })
                    .unwrap_or(state)
            } else {
                state
            }
        }
        "minecraft:vine" => {
            if dir == (0, -1, 0) {
                state
            } else {
                let updated = vine_updated_state(level, state, pos);
                if vine_has_faces(level, updated) {
                    updated
                } else {
                    data.air
                }
            }
        }
        // `MossyCarpetBlock.updateShape`: без опоры или граней ковер исчезает.
        "minecraft:mossy_carpet" => {
            if !survival::can_survive(level, state, pos.0, pos.1, pos.2) {
                return data.air;
            }
            let updated = crate::features::simple::mossy_updated_state(level, state, pos, false);
            if crate::features::simple::mossy_has_faces(level, updated) {
                updated
            } else {
                data.air
            }
        }
        "minecraft:potent_sulfur" => potent_sulfur_state(level, state, pos),
        "minecraft:pointed_dripstone" | "minecraft:sulfur_spike" => {
            speleothem_update_shape(level, state, pos, dir)
        }
        _ => crate::features::block_shape::update_shape(level, state, kind, pos, dir, nstate)
            .unwrap_or(state),
    }
}

/// Тики, которые `updateShape` ванили ставит помимо новой формы: вода залитых блоков, падение,
/// растение без опоры, сохнущий коралл. Задержки нужны живому миру, генерация их не запоминает.
fn shape_ticks(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    nstate: StateId,
) {
    liquid_ticks(level, state, pos, dir, nstate);
    if water_tick(level, state, pos, dir, nstate) {
        level.schedule_fluid_tick(pos.0, pos.1, pos.2, fluid::WATER, 5);
    }
    if let Some(delay) = block_tick(level, state, pos, dir, nstate) {
        let block = level.data().reg.block_index_of(state);
        level.schedule_block_tick(pos.0, pos.1, pos.2, block, delay);
    }
}

/// `LiquidBlock.updateShape`: у источника жидкость потечет, а над песком душ и магмой вода
/// станет пузырьковым столбом.
fn liquid_ticks(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    nstate: StateId,
) {
    let data = level.data();
    if data.reg.block_of(state).kind != "minecraft:liquid" {
        return;
    }
    let Some(fluid) = Fluid::of(data, state) else {
        return;
    };
    let source_near = data.has(nstate, flag::SOURCE);
    let column = ["push_up", "drag_down"].into_iter().any(|side| {
        let tag = format!("minecraft:enables_bubble_column_{side}");
        data.tag(&tag).is_ok_and(|t| t[nstate as usize])
    });
    let block = data.reg.block_index_of(state);
    if fluid.source || source_near {
        let delay = if fluid.lava { 30 } else { 5 };
        level.schedule_fluid_tick(pos.0, pos.1, pos.2, fluid.kind(), delay);
    }
    if dir == (0, -1, 0) && !fluid.lava && fluid.source && column {
        level.schedule_block_tick(pos.0, pos.1, pos.2, block, 20);
    }
}

fn water_tick(
    level: &impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    nstate: StateId,
) -> bool {
    let data = level.data();
    let kind = data.reg.block_of(state).kind.as_str();
    let survives = || survival::can_survive(level, state, pos.0, pos.1, pos.2);
    match kind {
        "minecraft:bubble_column" => true,
        "minecraft:seagrass" => survives(),
        // голова или стебель, что сейчас превратятся друг в друга, тик не ставят
        "minecraft:kelp" | "minecraft:kelp_plant" => {
            growing_plant(level, state, pos, dir, nstate).is_some_and(|plant| !plant.turns)
        }
        _ => waterlogged_tick(level, state, pos, dir),
    }
}

/// Ставит ли залитый блок тик воды: виды, что без опоры отвечают воздухом раньше, его не ставят.
pub fn waterlogged_tick(
    level: &impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
) -> bool {
    let data = level.data();
    if data.reg.property(state, "waterlogged") != Some("true") {
        return false;
    }
    let survives = || survival::can_survive(level, state, pos.0, pos.1, pos.2);
    match data.reg.block_of(state).kind.as_str() {
        "minecraft:big_dripleaf" => dir != (0, -1, 0) || survives(),
        "minecraft:hanging_roots" => dir != (0, 1, 0) || survives(),
        "minecraft:sea_pickle" => survives(),
        "minecraft:coral_fan" | "minecraft:coral_plant" => {
            dir != (0, -1, 0) || holds(level, pos, (0, -1, 0))
        }
        "minecraft:ladder" | "minecraft:coral_wall_fan" => holds_behind(level, state, pos, dir),
        _ => true,
    }
}

fn block_tick(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    nstate: StateId,
) -> Option<i32> {
    use crate::features::level::flag;
    let data = level.data();
    let kind = data.reg.block_of(state).kind.as_str();
    let survives = || survival::can_survive(level, state, pos.0, pos.1, pos.2);
    let beside = |d: (i32, i32, i32)| level.get(pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
    let in_tag = |of: StateId, name: &str| data.tag(name).is_ok_and(|t| t[of as usize]);
    // есть ли вода в соседней клетке
    let wet = || {
        survival::DIRECTIONS
            .into_iter()
            .any(|d| data.has(beside(d), flag::WATER))
    };
    let dies = match kind {
        "minecraft:colored_falling"
        | "minecraft:sand"
        | "minecraft:concrete_powder"
        | "minecraft:anvil"
        | "minecraft:dragon_egg"
        | "minecraft:brushable" => return Some(2),
        "minecraft:scaffolding" | "minecraft:creaking_heart" => return Some(1),
        "minecraft:cactus" | "minecraft:sugar_cane" | "minecraft:bamboo_stalk" => {
            return (!survives()).then_some(1);
        }
        "minecraft:big_dripleaf_stem" => return (dir.1 != 0 && !survives()).then_some(1),
        "minecraft:dirt_path" | "minecraft:farmland" => {
            let above = beside((0, 1, 0));
            let kept = !data.has(above, flag::SOLID)
                || if kind == "minecraft:farmland" {
                    in_tag(above, "minecraft:maintains_farmland")
                } else {
                    data.reg.block_of(above).kind == "minecraft:fence_gate"
                };
            return (dir == (0, 1, 0) && !kept).then_some(1);
        }
        "minecraft:bubble_column" => {
            let below = beside((0, -1, 0));
            let same = |of: StateId| data.reg.block_of(of).kind == kind;
            let stands = same(below)
                || in_tag(below, "minecraft:enables_bubble_column_drag_down")
                || in_tag(below, "minecraft:enables_bubble_column_push_up");
            let water_source = Fluid::of(data, nstate).is_some_and(|f| f.source && !f.lava)
                && data.reg.block_of(nstate).kind == "minecraft:liquid";
            let spreads = dir == (0, 1, 0) && !same(nstate) && water_source;
            return (!stands || dir == (0, -1, 0) || spreads).then_some(5);
        }
        "minecraft:coral" => !wet(),
        "minecraft:coral_fan" | "minecraft:coral_plant" => {
            let breaks = dir == (0, -1, 0) && !holds(level, pos, (0, -1, 0));
            !breaks && data.reg.property(state, "waterlogged") != Some("true") && !wet()
        }
        "minecraft:coral_wall_fan" => {
            holds_behind(level, state, pos, dir)
                && data.reg.property(state, "waterlogged") != Some("true")
                && !wet()
        }
        _ => {
            return growing_plant(level, state, pos, dir, nstate)
                .filter(|plant| plant.falls)
                .map(|_| 1);
        }
    };
    dies.then(|| 60 + level.level_random(40))
}

/// Опорная грань соседа со стороны `side`.
fn holds(level: &impl BlockView, pos: Pos, side: (i32, i32, i32)) -> bool {
    let next = level.get(pos.0 + side.0, pos.1 + side.1, pos.2 + side.2);
    let face = (-side.0, -side.1, -side.2);
    level
        .data()
        .has(next, crate::features::level::flag::sturdy_face(face))
}

/// Настенный блок остается на месте: изменение пришло не от опоры или опора прочная.
fn holds_behind(level: &impl BlockView, state: StateId, pos: Pos, dir: (i32, i32, i32)) -> bool {
    let facing = level.data().reg.property(state, "facing");
    let behind = survival::DIRECTIONS
        .into_iter()
        .find(|&d| Some(survival::face_name(d)) == facing)
        .map_or((0, 0, 0), |(x, y, z)| (-x, -y, -z));
    dir != behind || holds(level, pos, behind)
}

struct GrowingPlant {
    /// Без опоры растение ломается тиком.
    falls: bool,
    /// Голова и стебель превращаются друг в друга, дальше правила не идут.
    turns: bool,
}

/// `GrowingPlantHeadBlock` и `GrowingPlantBodyBlock`: ламинария и лозы.
fn growing_plant(
    level: &impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    nstate: StateId,
) -> Option<GrowingPlant> {
    let data = level.data();
    let kind = data.reg.block_of(state).kind.as_str();
    let family = kind.trim_end_matches("_plant");
    let up = match family {
        "minecraft:kelp" | "minecraft:twisting_vines" => 1,
        "minecraft:weeping_vines" | "minecraft:cave_vines" => -1,
        _ => return None,
    };
    let head = family == kind;
    let same = |of: StateId| data.reg.block_of(of).kind.trim_end_matches("_plant") == family;
    let (ahead, behind) = ((0, up, 0), (0, -up, 0));
    let support = level.get(pos.0, pos.1 - up, pos.2);
    let magma = family == "minecraft:kelp" && data.reg.block_of(support).kind == "minecraft:magma";
    let stands = !magma && (same(support) || holds(level, pos, behind));
    let falls = dir == behind && !stands;
    let turns = if head {
        (dir == behind && stands && same(level.get(pos.0, pos.1 + up, pos.2)))
            || (dir == ahead && same(nstate))
    } else {
        dir == ahead && !same(nstate)
    };
    Some(GrowingPlant { falls, turns })
}

/// `PotentSulfurBlock.validBlockState`: состояние по воде сверху и блоку снизу.
fn potent_sulfur_state(level: &impl BlockView, state: StateId, pos: Pos) -> StateId {
    use crate::features::level::flag;
    let data = level.data();
    let set = |value: &str| {
        data.reg
            .with_property(state, "potent_sulfur_state", value)
            .unwrap_or(state)
    };
    let above = data.flags(level.get(pos.0, pos.1 + 1, pos.2));
    if above & (flag::WATER | flag::SOURCE) != (flag::WATER | flag::SOURCE) {
        return set("dry");
    }
    let below = level.get(pos.0, pos.1 - 1, pos.2);
    let below_flags = data.flags(below);
    // Жидкость внизу должна быть источником или отсутствовать.
    let source_if_fluid = below_flags & flag::FLUID == 0 || below_flags & flag::SOURCE != 0;
    let in_tag = |name: &str| data.tag(name).map(|t| t[below as usize]).unwrap_or(false);
    if in_tag("minecraft:causes_continuous_geyser_eruptions") && source_if_fluid {
        return set("continuous");
    }
    if in_tag("minecraft:causes_periodic_geyser_eruptions") && source_if_fluid {
        let current = data.reg.property(state, "potent_sulfur_state");
        return if current == Some("erupting") {
            state
        } else {
            set("dormant")
        };
    }
    set("wet")
}

/// Направление острия: `vertical_direction` (1 вверх, -1 вниз).
fn tip_of(level: &impl BlockView, state: StateId) -> i32 {
    if level.data().reg.property(state, "vertical_direction") == Some("up") {
        1
    } else {
        -1
    }
}

/// `isSpeleothemWithDirection`: блок из тега `speleothems` с таким острием.
fn speleothem_with_direction(level: &impl BlockView, state: StateId, tip: i32) -> bool {
    let tagged = level
        .data()
        .tag("minecraft:speleothems")
        .map(|t| t[state as usize])
        .unwrap_or(false);
    tagged && tip_of(level, state) == tip
}

/// `SpeleothemBlock.canSurvive` (`isValidSpeleothemPlacement`).
fn speleothem_can_survive(level: &impl BlockView, pos: Pos, tip: i32, block: u32) -> bool {
    let behind = level.get(pos.0, pos.1 - tip, pos.2);
    level.data().has(
        behind,
        crate::features::level::flag::sturdy_face((0, tip, 0)),
    ) || (speleothem_with_direction(level, behind, tip)
        && level.data().reg.block_index_of(behind) == block)
}

/// `SpeleothemBlock.canSurvive` для стоящего в `pos` состояния.
pub fn speleothem_survives(level: &impl BlockView, state: StateId, pos: Pos) -> bool {
    let block = level.data().reg.block_index_of(state);
    speleothem_can_survive(level, pos, tip_of(level, state), block)
}

/// `SpeleothemBlock.updateShape`: толщина по соседям и отложенный тик, если опоры нет.
fn speleothem_update_shape(
    level: &mut impl BlockView,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
) -> StateId {
    if dir.0 != 0 || dir.2 != 0 {
        return state;
    }
    let data = level.data();
    let block = data.reg.block_index_of(state);
    let tip = tip_of(level, state);
    if tip == -1 && level.has_block_tick(pos.0, pos.1, pos.2, block) {
        return state;
    }
    if dir.1 == -tip && !speleothem_can_survive(level, pos, tip, block) {
        // сталактит падает чуть позже, чем ломается сталагмит
        let delay = if tip == -1 { 2 } else { 1 };
        level.schedule_block_tick(pos.0, pos.1, pos.2, block, delay);
        return state;
    }
    let merge = data.reg.property(state, "thickness") == Some("tip_merge");
    let base = -tip;
    let in_front = level.get(pos.0, pos.1 + tip, pos.2);
    let thickness = if speleothem_with_direction(level, in_front, base)
        && data.reg.block_index_of(in_front) == block
    {
        if !merge && data.reg.property(in_front, "thickness") != Some("tip_merge") {
            "tip"
        } else {
            "tip_merge"
        }
    } else if !speleothem_with_direction(level, in_front, tip) {
        "tip"
    } else {
        match data.reg.property(in_front, "thickness") {
            Some("tip" | "tip_merge") => "frustum",
            _ => {
                let behind = level.get(pos.0, pos.1 + base, pos.2);
                if speleothem_with_direction(level, behind, tip) {
                    "middle"
                } else {
                    "base"
                }
            }
        }
    };
    data.reg
        .with_property(state, "thickness", thickness)
        .unwrap_or(state)
}

const HORIZONTAL_FACES: [(&str, (i32, i32, i32)); 4] = [
    ("north", (0, 0, -1)),
    ("east", (1, 0, 0)),
    ("south", (0, 0, 1)),
    ("west", (-1, 0, 0)),
];

fn is_vine_with(level: &impl BlockView, p: Pos, prop: &str) -> bool {
    let s = level.get(p.0, p.1, p.2);
    level.data().reg.block_of(s).kind == "minecraft:vine"
        && level.data().reg.property(s, prop) == Some("true")
}

/// `VineBlock.canSupportAtFace` для горизонтального направления.
fn vine_can_support(level: &impl BlockView, pos: Pos, name: &str, d: (i32, i32, i32)) -> bool {
    survival::vine_acceptable(level, (pos.0 + d.0, pos.1, pos.2 + d.2), d)
        || is_vine_with(level, (pos.0, pos.1 + 1, pos.2), name)
}

/// `VineBlock.getUpdatedState`.
pub fn vine_updated_state(level: &impl BlockView, mut state: StateId, pos: Pos) -> StateId {
    let reg = &level.data().reg;
    if reg.property(state, "up") == Some("true") {
        let ok = survival::vine_acceptable(level, (pos.0, pos.1 + 1, pos.2), (0, -1, 0));
        state = reg
            .with_property(state, "up", if ok { "true" } else { "false" })
            .unwrap_or(state);
    }
    for (name, d) in HORIZONTAL_FACES {
        if reg.property(state, name) == Some("true") {
            let ok = vine_can_support(level, pos, name, d);
            state = reg
                .with_property(state, name, if ok { "true" } else { "false" })
                .unwrap_or(state);
        }
    }
    state
}

pub fn vine_has_faces(level: &impl BlockView, state: StateId) -> bool {
    let reg = &level.data().reg;
    ["up", "north", "east", "south", "west"]
        .iter()
        .any(|p| reg.property(state, p) == Some("true"))
}
