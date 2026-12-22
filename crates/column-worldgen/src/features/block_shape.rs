//! `BlockState.updateShape` блоков, встречающихся в постройках (шаблонах структур).
//!
//! После размещения шаблона без `knownShape` ванила пересчитывает состояния блоков по соседям;
//! здесь собраны блоки, чье состояние при этом может измениться.

use super::level::{BlockData, BlockView, flag};
use crate::blocks::StateId;
use crate::collision::covered;

type Pos = (i32, i32, i32);

/// Горизонтальные направления `Direction` по часовой стрелке от севера.
const HORIZONTAL: [(&str, Pos); 4] = [
    ("north", (0, 0, -1)),
    ("east", (1, 0, 0)),
    ("south", (0, 0, 1)),
    ("west", (-1, 0, 0)),
];

fn facing_index(level: &impl BlockView, state: StateId) -> usize {
    let f = level
        .data()
        .reg
        .property(state, "facing")
        .unwrap_or("north");
    HORIZONTAL.iter().position(|(n, _)| *n == f).unwrap_or(0)
}

fn is_stairs(level: &impl BlockView, state: StateId) -> bool {
    matches!(
        level.data().reg.block_of(state).kind.as_str(),
        "minecraft:stair" | "minecraft:weathering_copper_stair"
    )
}

/// `StairBlock.canTakeShape`: сосед не ступенька с тем же поворотом и половиной.
fn can_take_shape(level: &impl BlockView, state: StateId, pos: Pos, neighbour: Pos) -> bool {
    let n = level.get(
        pos.0 + neighbour.0,
        pos.1 + neighbour.1,
        pos.2 + neighbour.2,
    );
    let reg = &level.data().reg;
    !is_stairs(level, n)
        || reg.property(n, "facing") != reg.property(state, "facing")
        || reg.property(n, "half") != reg.property(state, "half")
}

/// `StairBlock.getStairsShape`.
fn stairs_shape(level: &impl BlockView, state: StateId, pos: Pos) -> &'static str {
    let reg = &level.data().reg;
    let facing = facing_index(level, state);
    let half = reg.property(state, "half");
    let dir_of = |i: usize| HORIZONTAL[i % 4].1;
    let ahead = level.get(pos.0 + dir_of(facing).0, pos.1, pos.2 + dir_of(facing).2);
    if is_stairs(level, ahead) && reg.property(ahead, "half") == half {
        let f = facing_index(level, ahead);
        if f % 2 != facing % 2 && can_take_shape(level, state, pos, dir_of(f + 2)) {
            // `getCounterClockWise`: на единицу назад по кругу.
            return if f == (facing + 3) % 4 {
                "outer_left"
            } else {
                "outer_right"
            };
        }
    }
    let behind = level.get(
        pos.0 + dir_of(facing + 2).0,
        pos.1,
        pos.2 + dir_of(facing + 2).2,
    );
    if is_stairs(level, behind) && reg.property(behind, "half") == half {
        let f = facing_index(level, behind);
        if f % 2 != facing % 2 && can_take_shape(level, state, pos, dir_of(f)) {
            return if f == (facing + 3) % 4 {
                "inner_left"
            } else {
                "inner_right"
            };
        }
    }
    "straight"
}

fn tag(level: &impl BlockView, name: &str, state: StateId) -> bool {
    level.data().tag(name).expect("тег блоков")[state as usize]
}

fn is_named(level: &impl BlockView, state: StateId, name: &str) -> bool {
    level.data().reg.name(state) == name
}

/// `Block.isExceptionForConnection`.
fn is_exception_for_connection(level: &impl BlockView, state: StateId) -> bool {
    level.data().is_leaves(state)
        || [
            "barrier",
            "carved_pumpkin",
            "jack_o_lantern",
            "melon",
            "pumpkin",
        ]
        .iter()
        .any(|n| is_named(level, state, &format!("minecraft:{n}")))
        || tag(level, "minecraft:shulker_boxes", state)
}

/// Свойство соединения в направлении `d` (`north`, `east`, ...).
fn side_name(d: Pos) -> &'static str {
    match d {
        (0, 0, -1) => "north",
        (1, 0, 0) => "east",
        (0, 0, 1) => "south",
        _ => "west",
    }
}

fn opposite(d: Pos) -> Pos {
    (-d.0, -d.1, -d.2)
}

/// `getClockWise` для горизонтального направления.
fn clockwise(d: Pos) -> Pos {
    let i = HORIZONTAL.iter().position(|(_, h)| *h == d).unwrap_or(0);
    HORIZONTAL[(i + 1) % 4].1
}

fn bool_text(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

/// `FenceBlock.connectsTo`.
fn fence_connects(
    level: &impl BlockView,
    fence: StateId,
    n: StateId,
    sturdy: bool,
    d: Pos,
) -> bool {
    let same_fence = tag(level, "minecraft:fences", n)
        && tag(level, "minecraft:wooden_fences", n) == tag(level, "minecraft:wooden_fences", fence);
    let gate = level.data().reg.block_of(n).kind == "minecraft:fence_gate"
        && level
            .data()
            .reg
            .property(n, "facing")
            .and_then(|f| HORIZONTAL.iter().find(|(name, _)| *name == f))
            .is_some_and(|(_, f)| (f.0 != 0) == (clockwise(d).0 != 0));
    (!is_exception_for_connection(level, n) && sturdy) || same_fence || gate
}

/// `WallBlock.connectsTo`: стена, опорная грань, решетка или калитка вдоль оси.
fn wall_connects(level: &impl BlockView, n: StateId, sturdy: bool, d: Pos) -> bool {
    let gate = level.data().reg.block_of(n).kind == "minecraft:fence_gate"
        && level
            .data()
            .reg
            .property(n, "facing")
            .and_then(|f| HORIZONTAL.iter().find(|(name, _)| *name == f))
            .is_some_and(|(_, f)| (f.0 != 0) == (clockwise(d).0 != 0));
    tag(level, "minecraft:walls", n)
        || (!is_exception_for_connection(level, n) && sturdy)
        || matches!(
            level.data().reg.block_of(n).kind.as_str(),
            "minecraft:iron_bars"
                | "minecraft:weathering_copper_bar"
                | "minecraft:stained_glass_pane"
        )
        || gate
}

/// Проверочные коробки стены в клетке над ней: столб и стороны в порядке север, восток, юг, запад
/// (`[x0, z0, x1, z1]` в долях блока).
const WALL_TESTS: [[f64; 4]; 5] = [
    [0.4375, 0.4375, 0.5625, 0.5625],
    [0.4375, 0.0, 0.5625, 0.5625],
    [0.4375, 0.4375, 1.0, 0.5625],
    [0.4375, 0.4375, 0.5625, 1.0],
    [0.0, 0.4375, 0.5625, 0.5625],
];

/// Накрывает ли низ блока `above` в `pos` проверочную коробку стены номер `test`.
fn covers_wall(data: &BlockData, above: StateId, pos: Pos, test: usize) -> bool {
    if !data.collision.is_shifted(above) {
        return data.has(above, flag::COVERS_WALL_TEST[test]);
    }
    let bottom: Vec<[f64; 4]> = data
        .collision
        .boxes(above, pos)
        .iter()
        .filter(|b| b[1] <= 1e-7)
        .map(|b| [b[0], b[2], b[3], b[5]])
        .collect();
    covered(&bottom, WALL_TESTS[test])
}

/// `WallBlock.updateShape` (после выбора соединений): стороны low/tall/none и столб.
fn wall_update(
    level: &impl BlockView,
    state: StateId,
    above: StateId,
    above_pos: Pos,
    conn: [bool; 4],
) -> StateId {
    const SIDES: [&str; 4] = ["north", "east", "south", "west"];
    let data = level.data();
    let mut sides = [""; 4];
    let mut s = state;
    for i in 0..4 {
        let value = if conn[i] {
            if covers_wall(data, above, above_pos, 1 + i) {
                "tall"
            } else {
                "low"
            }
        } else {
            "none"
        };
        sides[i] = value;
        s = data.reg.with_property(s, SIDES[i], value).unwrap_or(s);
    }
    let above_post = data.reg.block_of(above).kind == "minecraft:wall"
        && data.reg.property(above, "up") == Some("true");
    let none = |i: usize| sides[i] == "none";
    let (n, e, so, w) = (none(0), none(1), none(2), none(3));
    let raise = if above_post {
        true
    } else if (n && so && w && e) || n != so || w != e {
        true
    } else if (sides[0] == "tall" && sides[2] == "tall")
        || (sides[1] == "tall" && sides[3] == "tall")
    {
        false
    } else {
        tag(level, "minecraft:wall_post_override", above) || covers_wall(data, above, above_pos, 0)
    };
    data.reg
        .with_property(s, "up", bool_text(raise))
        .unwrap_or(s)
}

/// `ChestBlock.getConnectedDirection`.
fn chest_connected_direction(level: &impl BlockView, state: StateId) -> Pos {
    let facing = facing_index(level, state);
    if level.data().reg.property(state, "type") == Some("left") {
        HORIZONTAL[(facing + 1) % 4].1
    } else {
        HORIZONTAL[(facing + 3) % 4].1
    }
}

/// Результат `updateShape` для блоков построек; `None`, если эта функция такой блок не обрабатывает.
/// `neighbour`: состояние соседа со стороны `dir`, каким его передала цепочка обновлений; оно
/// может отставать от того, что уже стоит в мире.
pub fn update_shape(
    level: &impl BlockView,
    state: StateId,
    kind: &str,
    pos: Pos,
    dir: Pos,
    neighbour: StateId,
) -> Option<StateId> {
    match kind {
        "minecraft:stair" | "minecraft:weathering_copper_stair" => {
            if dir.1 != 0 {
                return Some(state);
            }
            let shape = stairs_shape(level, state, pos);
            Some(
                level
                    .data()
                    .reg
                    .with_property(state, "shape", shape)
                    .unwrap_or(state),
            )
        }
        "minecraft:fence" => {
            if dir.1 != 0 {
                return Some(state);
            }
            let n = neighbour;
            let sturdy = level.data().has(n, flag::sturdy_face(opposite(dir)));
            let connects = fence_connects(level, state, n, sturdy, opposite(dir));
            Some(
                level
                    .data()
                    .reg
                    .with_property(state, side_name(dir), bool_text(connects))
                    .unwrap_or(state),
            )
        }
        "minecraft:iron_bars"
        | "minecraft:weathering_copper_bar"
        | "minecraft:stained_glass_pane" => {
            if dir.1 != 0 {
                return Some(state);
            }
            let n = neighbour;
            let sturdy = level.data().has(n, flag::sturdy_face(opposite(dir)));
            let attaches = (!is_exception_for_connection(level, n) && sturdy)
                || matches!(
                    level.data().reg.block_of(n).kind.as_str(),
                    "minecraft:iron_bars"
                        | "minecraft:weathering_copper_bar"
                        | "minecraft:stained_glass_pane"
                )
                || tag(level, "minecraft:walls", n);
            Some(
                level
                    .data()
                    .reg
                    .with_property(state, side_name(dir), bool_text(attaches))
                    .unwrap_or(state),
            )
        }
        "minecraft:wall" => {
            if dir.1 < 0 {
                return Some(state);
            }
            const SIDES: [Pos; 4] = [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];
            let above = if dir.1 > 0 {
                neighbour
            } else {
                level.get(pos.0, pos.1 + 1, pos.2)
            };
            let mut conn = [false; 4];
            for (i, d) in SIDES.iter().enumerate() {
                conn[i] = if dir.1 == 0 && *d == dir {
                    let n = neighbour;
                    let sturdy = level.data().has(n, flag::sturdy_face(opposite(dir)));
                    wall_connects(level, n, sturdy, opposite(dir))
                } else {
                    level
                        .data()
                        .reg
                        .property(state, side_name(*d))
                        .is_some_and(|v| v != "none")
                };
            }
            let above_pos = (pos.0, pos.1 + 1, pos.2);
            Some(wall_update(level, state, above, above_pos, conn))
        }
        // `CropBlock.canSurvive` требует освещенность >= 8; в стадии FEATURES свет считается нулевым
        // (чанк еще не освещен), поэтому посевы, поставленные шаблоном, сразу исчезают.
        "minecraft:crop"
        | "minecraft:beetroot"
        | "minecraft:carrot"
        | "minecraft:potato"
        | "minecraft:torchflower_crop" => Some(level.data().air),
        // `FaceAttachedHorizontalDirectionalBlock.updateShape`: без прочной опоры исчезает.
        // Точильному камню опора не нужна (`GrindstoneBlock.canSurvive`).
        "minecraft:lever" | "minecraft:button" => {
            let reg = &level.data().reg;
            let connected = match reg.property(state, "face") {
                Some("ceiling") => (0, -1, 0),
                Some("floor") => (0, 1, 0),
                _ => HORIZONTAL[facing_index(level, state)].1,
            };
            if dir == opposite(connected) {
                let n = level.get(pos.0 + dir.0, pos.1 + dir.1, pos.2 + dir.2);
                if !level.data().has(n, flag::sturdy_face(connected)) {
                    return Some(level.data().air);
                }
            }
            Some(state)
        }
        // `AttachedStemBlock.updateShape`: без плода в стороне взгляда становится стеблем (возраст 7),
        // затем обычное правило `BushBlock` (опора по тегу).
        "minecraft:attached_stem" => {
            let reg = &level.data().reg;
            let crop = if reg.name(state).contains("pumpkin") {
                "pumpkin"
            } else {
                "melon"
            };
            let facing = HORIZONTAL[facing_index(level, state)].1;
            let n = neighbour;
            let fruit = reg.block_index(&format!("minecraft:{crop}"));
            if dir == facing && Some(reg.block_index_of(n)) != fruit {
                let stem = reg.default_state(&format!("minecraft:{crop}_stem"));
                if let Some(stem) = stem {
                    return Some(reg.with_property(stem, "age", "7").unwrap_or(stem));
                }
            }
            let below = level.get(pos.0, pos.1 - 1, pos.2);
            if !tag(level, &format!("minecraft:supports_{crop}_stem"), below) {
                return Some(level.data().air);
            }
            Some(state)
        }
        "minecraft:wall_banner" => {
            let facing = HORIZONTAL[facing_index(level, state)].1;
            if dir == opposite(facing) {
                let n = level.get(pos.0 + dir.0, pos.1, pos.2 + dir.2);
                if !level.data().has(n, flag::SOLID) {
                    return Some(level.data().air);
                }
            }
            Some(state)
        }
        "minecraft:fence_gate" => {
            let facing = HORIZONTAL[facing_index(level, state)].1;
            // Реагирует на соседей вдоль оси, перпендикулярной повороту.
            if dir.1 != 0 || (clockwise(facing).0 != 0) != (dir.0 != 0) {
                return Some(state);
            }
            let behind = level.get(pos.0 - dir.0, pos.1, pos.2 - dir.2);
            let ahead = neighbour;
            let in_wall =
                tag(level, "minecraft:walls", ahead) || tag(level, "minecraft:walls", behind);
            Some(
                level
                    .data()
                    .reg
                    .with_property(state, "in_wall", bool_text(in_wall))
                    .unwrap_or(state),
            )
        }
        "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:copper_chest"
        | "minecraft:weathering_copper_chest" => {
            if dir.1 != 0 {
                return Some(state);
            }
            let n = neighbour;
            let reg = &level.data().reg;
            if reg.block_index_of(n) == reg.block_index_of(state) {
                let n_type = reg.property(n, "type").unwrap_or("single");
                if reg.property(state, "type") == Some("single")
                    && n_type != "single"
                    && reg.property(state, "facing") == reg.property(n, "facing")
                    && chest_connected_direction(level, n) == opposite(dir)
                {
                    let flipped = if n_type == "left" { "right" } else { "left" };
                    return Some(reg.with_property(state, "type", flipped).unwrap_or(state));
                }
            } else if reg.property(state, "type") != Some("single")
                && chest_connected_direction(level, state) == dir
            {
                return Some(reg.with_property(state, "type", "single").unwrap_or(state));
            }
            Some(state)
        }
        "minecraft:door" | "minecraft:weathering_copper_door" => {
            let reg = &level.data().reg;
            let lower = reg.property(state, "half") == Some("lower");
            if dir.1 == 0 || lower != (dir.1 > 0) {
                if lower && dir.1 < 0 {
                    let below = level.get(pos.0, pos.1 - 1, pos.2);
                    if !level.data().has(below, flag::STURDY_UP) {
                        return Some(level.data().air);
                    }
                }
                return Some(state);
            }
            let n = neighbour;
            if matches!(
                reg.block_of(n).kind.as_str(),
                "minecraft:door" | "minecraft:weathering_copper_door"
            ) && reg.property(n, "half") != reg.property(state, "half")
            {
                let half = if lower { "lower" } else { "upper" };
                return Some(reg.with_property(n, "half", half).unwrap_or(n));
            }
            Some(level.data().air)
        }
        "minecraft:ladder" => {
            let facing = HORIZONTAL[facing_index(level, state)].1;
            if opposite(dir) == facing {
                let support = level.get(pos.0 - facing.0, pos.1, pos.2 - facing.2);
                if !level.data().has(support, flag::sturdy_face(facing)) {
                    return Some(level.data().air);
                }
            }
            Some(state)
        }
        "minecraft:torch" | "minecraft:redstone_torch" => {
            if dir == (0, -1, 0) {
                let below = level.get(pos.0, pos.1 - 1, pos.2);
                if !level.data().has(below, flag::STURDY_UP_CENTER) {
                    return Some(level.data().air);
                }
            }
            Some(state)
        }
        "minecraft:wall_torch" | "minecraft:redstone_wall_torch" => {
            let facing = HORIZONTAL[facing_index(level, state)].1;
            if opposite(dir) == facing {
                let support = level.get(pos.0 - facing.0, pos.1, pos.2 - facing.2);
                if !level.data().has(support, flag::sturdy_face(facing)) {
                    return Some(level.data().air);
                }
            }
            Some(state)
        }
        _ => None,
    }
}
