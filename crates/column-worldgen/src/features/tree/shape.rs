//! `StructureTemplate.updateShapeAtEdge`: пересчёт форм блоков на границе постройки.

use super::Bounds;
use crate::blocks::StateId;
use crate::features::jset::Pos;
use crate::features::level::FeatureLevel;
use crate::features::survival;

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

pub fn update_shape_at_edge(level: &mut FeatureLevel, shape: &[bool], bounds: &Bounds) {
    let size = bounds.span();
    let min = bounds.min;
    let mut faces = Vec::new();
    for_all_faces(shape, size, |d, p| faces.push((d, p)));
    for (d, (x, y, z)) in faces {
        let pos = (min.0 + x, min.1 + y, min.2 + z);
        let npos = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
        let state = level.get(pos.0, pos.1, pos.2);
        let nstate = level.get(npos.0, npos.1, npos.2);
        let new_state = update_shape(level, state, pos, d, npos, nstate);
        if state != new_state {
            level.set(pos.0, pos.1, pos.2, new_state);
        }
        let opposite = (-d.0, -d.1, -d.2);
        let new_neighbor = update_shape(level, nstate, npos, opposite, pos, new_state);
        if nstate != new_neighbor {
            level.set(npos.0, npos.1, npos.2, new_neighbor);
        }
    }
}

/// `BlockState.updateShape` для блоков, чьё поведение влияет на результат рядом с деревьями.
/// Остальные блоки возвращают состояние без изменений.
fn update_shape(
    level: &mut FeatureLevel,
    state: StateId,
    pos: Pos,
    dir: (i32, i32, i32),
    _npos: Pos,
    nstate: StateId,
) -> StateId {
    let data = level.data;
    let kind = data.reg.block_of(state).kind.as_str();
    match kind {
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
        | "minecraft:mushroom" => {
            if survival::can_survive(level, state, pos.0, pos.1, pos.2) {
                state
            } else {
                data.air
            }
        }
        // `MangrovePropaguleBlock.updateShape`: висячий росток без опоры сверху исчезает.
        "minecraft:mangrove_propagule" => {
            if dir == (0, 1, 0) && !survival::can_survive(level, state, pos.0, pos.1, pos.2) {
                data.air
            } else {
                state
            }
        }
        // `HangingMossBlock.updateShape`: кончик — если снизу не такой же блок.
        "minecraft:hanging_moss" => {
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
        _ => state,
    }
}

const HORIZONTAL_FACES: [(&str, (i32, i32, i32)); 4] = [
    ("north", (0, 0, -1)),
    ("east", (1, 0, 0)),
    ("south", (0, 0, 1)),
    ("west", (-1, 0, 0)),
];

fn is_vine_with(level: &FeatureLevel, p: Pos, prop: &str) -> bool {
    let s = level.get(p.0, p.1, p.2);
    level.data.reg.block_of(s).kind == "minecraft:vine"
        && level.data.reg.property(s, prop) == Some("true")
}

/// `VineBlock.canSupportAtFace` для горизонтального направления.
fn vine_can_support(level: &FeatureLevel, pos: Pos, name: &str, d: (i32, i32, i32)) -> bool {
    survival::vine_acceptable(level, (pos.0 + d.0, pos.1, pos.2 + d.2), d)
        || is_vine_with(level, (pos.0, pos.1 + 1, pos.2), name)
}

/// `VineBlock.getUpdatedState`.
fn vine_updated_state(level: &FeatureLevel, mut state: StateId, pos: Pos) -> StateId {
    let reg = &level.data.reg;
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

fn vine_has_faces(level: &FeatureLevel, state: StateId) -> bool {
    let reg = &level.data.reg;
    ["up", "north", "east", "south", "west"]
        .iter()
        .any(|p| reg.property(state, p) == Some("true"))
}
