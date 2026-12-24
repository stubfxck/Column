//! Порталы Края: глаз Края в рамку (`EnderEyeItem.useOn`) и обсидиановая площадка в Краю
//! (`EndPlatformFeature.createEndPlatform`).

use column_worldgen::blocks::StateId;
use column_worldgen::features::end::Spike;
use column_worldgen::features::level::{BlockData, BlockView};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::random::Random;

use super::update::{replace, replace_quietly};
use super::{Pos, at, destroy, get, is_fire, kind, same_block, set};

/// `ServerLevel.END_SPAWN_POINT` без единицы по высоте: сюда переносится середина площадки.
pub const PLATFORM: Pos = (100, 49, 0);
/// Разрушение блока и вставленный глаз среди событий мира.
const BROKEN: i32 = 2001;
const EYE_PLACED: i32 = 1503;

pub fn is_end_portal(data: &BlockData, state: StateId) -> bool {
    kind(data, state) == "end_portal"
}

pub fn is_end_gateway(data: &BlockData, state: StateId) -> bool {
    kind(data, state) == "end_gateway"
}

/// Убирает из коробки все, что не воздух (`removeBlock`).
pub fn clear_box(
    data: &BlockData,
    view: &mut impl BlockView,
    low: Pos,
    high: Pos,
    random: &mut impl Random,
) {
    for z in low.2..=high.2 {
        for y in low.1..=high.1 {
            for x in low.0..=high.0 {
                if !data.is_air_state(at(view, (x, y, z))) {
                    replace(data, view, (x, y, z), data.air, random);
                }
            }
        }
    }
}

/// Шип Края заново (`EndSpikeFeature` без кристалла): обсидиановый столб, клетка из прутьев у
/// двух из них, бедрок и огонь на вершине.
pub fn end_spike(
    data: &BlockData,
    view: &mut impl BlockView,
    spike: &Spike,
    random: &mut impl Random,
) {
    let state = |name: &str| data.reg.default_state(name).unwrap_or(data.air);
    let obsidian = state("minecraft:obsidian");
    let (cx, cz, r, height) = (spike.center_x, spike.center_z, spike.radius, spike.height);
    for z in cz - r..=cz + r {
        for y in 0..=height + 10 {
            for x in cx - r..=cx + r {
                let (dx, dz) = (x - cx, z - cz);
                let block = if dx * dx + dz * dz <= r * r + 1 && y < height {
                    obsidian
                } else if y > 65 {
                    data.air
                } else {
                    continue;
                };
                replace(data, view, (x, y, z), block, random);
            }
        }
    }
    if spike.guarded {
        let bars = state("minecraft:iron_bars");
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                for dy in 0..=3 {
                    let top = dy == 3;
                    if dx.abs() != 2 && dz.abs() != 2 && !top {
                        continue;
                    }
                    let x_edge = dx.abs() == 2 || top;
                    let z_edge = dz.abs() == 2 || top;
                    let mut block = bars;
                    for (side, on) in [
                        ("north", x_edge && dz != -2),
                        ("south", x_edge && dz != 2),
                        ("west", z_edge && dx != -2),
                        ("east", z_edge && dx != 2),
                    ] {
                        let value = if on { "true" } else { "false" };
                        block = data.reg.with_property(block, side, value).unwrap_or(block);
                    }
                    let pos = (cx + dx, height + dy, cz + dz);
                    replace(data, view, pos, block, random);
                }
            }
        }
    }
    replace(
        data,
        view,
        (cx, height, cz),
        state("minecraft:bedrock"),
        random,
    );
    replace(
        data,
        view,
        (cx, height + 1, cz),
        state("minecraft:fire"),
        random,
    );
}

/// `EndIslandFeature`: сужающиеся книзу круги из камня Края, самый широкий на высоте `origin`.
pub fn end_island(
    data: &BlockData,
    view: &mut impl BlockView,
    origin: Pos,
    random: &mut impl Random,
) {
    let stone = data
        .reg
        .default_state("minecraft:end_stone")
        .unwrap_or(data.air);
    let mut size = random.next_int_bounded(3) as f32 + 4.0;
    let mut y = 0;
    while size > 0.5 {
        let (low, high) = ((-size).floor() as i32, size.ceil() as i32);
        let limit = (size + 1.0) * (size + 1.0);
        for x in low..=high {
            for z in low..=high {
                if ((x * x + z * z) as f32) <= limit {
                    let pos = (origin.0 + x, origin.1 + y, origin.2 + z);
                    replace(data, view, pos, stone, random);
                }
            }
        }
        size -= random.next_int_bounded(2) as f32 + 0.5;
        y -= 1;
    }
}

/// Вставляет глаз в пустую рамку. `None`, если в клетке не она; `Some(Some(pos))`, если рамки
/// замкнулись и портал открыт, `pos` его середина.
pub fn insert_eye(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) -> Option<Option<Pos>> {
    let state = at(view, pos);
    if kind(data, state) != "end_portal_frame" || get(data, state, "eye") != Some("false") {
        return None;
    }
    let filled = set(data, state, "eye", "true");
    replace_quietly(data, view, pos, filled, random);
    view.level_event(pos, EYE_PLACED, 0);
    let Some(corner) = find_ring(data, view, pos) else {
        return Some(None);
    };
    let portal = data.reg.default_state("minecraft:end_portal")?;
    let inner = (corner.0 - 3, corner.1, corner.2 - 3);
    for x in 0..3 {
        for z in 0..3 {
            let cell = (inner.0 + x, inner.1, inner.2 + z);
            broken(data, view, cell, random);
            replace_quietly(data, view, cell, portal, random);
        }
    }
    Some(Some((inner.0 + 1, inner.1, inner.2 + 1)))
}

/// `Level.destroyBlock` вместе с осколками.
fn broken(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let state = at(view, pos);
    if destroy(data, view, pos, random).is_some() && !is_fire(data, state) {
        view.level_event(pos, BROKEN, i32::from(state));
    }
}

/// Ищет замкнутое кольцо рамок с глазами, как `BlockPattern.find`: перебирает начала в кубе 5x5x5
/// от щелкнутой рамки и все повороты. Возвращает начало совпавшего узора.
fn find_ring(data: &BlockData, view: &impl BlockView, origin: Pos) -> Option<Pos> {
    for z in 0..5 {
        for y in 0..5 {
            for x in 0..5 {
                let start = (origin.0 + x, origin.1 + y, origin.2 + z);
                for forwards in DIRECTIONS {
                    for up in DIRECTIONS {
                        let along = up == forwards || up == (-forwards.0, -forwards.1, -forwards.2);
                        if !along && ring_at(data, view, start, forwards, up) {
                            return Some(start);
                        }
                    }
                }
            }
        }
    }
    None
}

fn ring_at(data: &BlockData, view: &impl BlockView, start: Pos, forwards: Pos, up: Pos) -> bool {
    let right = (
        forwards.1 * up.2 - forwards.2 * up.1,
        forwards.2 * up.0 - forwards.0 * up.2,
        forwards.0 * up.1 - forwards.1 * up.0,
    );
    // стороны узора: куда смотрит рамка и какие клетки кольца ее ждут
    (0..5).all(|row| {
        (0..5).all(|column| {
            let inner = |v: i32| (1..4).contains(&v);
            let facing = match (column, row) {
                (c, 0) if inner(c) => "north",
                (c, 4) if inner(c) => "south",
                (0, r) if inner(r) => "west",
                (4, r) if inner(r) => "east",
                _ => return true,
            };
            let cell = (
                start.0 + right.0 * column - up.0 * row,
                start.1 + right.1 * column - up.1 * row,
                start.2 + right.2 * column - up.2 * row,
            );
            let state = at(view, cell);
            kind(data, state) == "end_portal_frame"
                && get(data, state, "eye") == Some("true")
                && get(data, state, "facing") == Some(facing)
        })
    })
}

/// Площадка 5x5 из обсидиана под `origin` и три слоя воздуха над ней; мешающие блоки разрушаются.
pub fn end_platform(
    data: &BlockData,
    view: &mut impl BlockView,
    origin: Pos,
    random: &mut impl Random,
) {
    let Some(obsidian) = data.reg.default_state("minecraft:obsidian") else {
        return;
    };
    for z in -2..=2 {
        for x in -2..=2 {
            for y in -1..3 {
                let pos = (origin.0 + x, origin.1 + y, origin.2 + z);
                let block = if y == -1 { obsidian } else { data.air };
                if !same_block(data, at(view, pos), block) {
                    broken(data, view, pos, random);
                    replace(data, view, pos, block, random);
                }
            }
        }
    }
}

/// Подиум в центре острова (`EndPodiumFeature`): чаша из бедрока, столб с факелами, а после
/// победы над драконом и портал в чаше. Открытый подиум разрушает все, что ему мешает.
pub fn podium(
    data: &BlockData,
    view: &mut impl BlockView,
    origin: Pos,
    open: bool,
    random: &mut impl Random,
) {
    let state = |name: &str| data.reg.default_state(name).unwrap_or(data.air);
    let bedrock = state("minecraft:bedrock");
    let stone = state("minecraft:end_stone");
    let portal = state("minecraft:end_portal");
    for z in -4..=4 {
        for y in -1..=32 {
            for x in -4..=4 {
                let square = x * x + y * y + z * z;
                let inside = square <= 6;
                if !inside && square > 12 {
                    continue;
                }
                let pos = (origin.0 + x, origin.1 + y, origin.2 + z);
                let (block, clears) = match y {
                    ..0 if inside => (bedrock, false),
                    ..0 => (stone, open),
                    1.. => (data.air, open),
                    0 if !inside => (bedrock, false),
                    0 if open => (portal, true),
                    0 => (data.air, false),
                };
                if clears {
                    if same_block(data, at(view, pos), block) {
                        continue;
                    }
                    broken(data, view, pos, random);
                }
                replace(data, view, pos, block, random);
            }
        }
    }
    for y in 0..4 {
        replace(
            data,
            view,
            (origin.0, origin.1 + y, origin.2),
            bedrock,
            random,
        );
    }
    let torch = state("minecraft:wall_torch");
    for (x, z, facing) in [
        (0, -1, "north"),
        (1, 0, "east"),
        (0, 1, "south"),
        (-1, 0, "west"),
    ] {
        let pos = (origin.0 + x, origin.1 + 2, origin.2 + z);
        let turned = set(data, torch, "facing", facing);
        replace(data, view, pos, turned, random);
    }
}

/// Врата Края, что открываются после дракона (`EndGatewayFeature`).
pub fn gateway(data: &BlockData, view: &mut impl BlockView, origin: Pos, random: &mut impl Random) {
    let state = |name: &str| data.reg.default_state(name).unwrap_or(data.air);
    let core = state("minecraft:end_gateway");
    let bedrock = state("minecraft:bedrock");
    for z in -1..=1i32 {
        for y in -2..=2i32 {
            for x in -1..=1i32 {
                let block = match (x, y, z) {
                    (0, 0, 0) => core,
                    (_, 0, _) => data.air,
                    (0, -2 | 2, 0) => bedrock,
                    (0, -1 | 1, _) | (_, -1 | 1, 0) => bedrock,
                    _ => data.air,
                };
                let pos = (origin.0 + x, origin.1 + y, origin.2 + z);
                replace(data, view, pos, block, random);
            }
        }
    }
}
