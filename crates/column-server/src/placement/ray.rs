//! Луч взгляда по блокам (`BlockGetter.clip`): контуры блоков и источники жидкостей.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView};
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::fluid::Fluid;
use column_worldgen::jmath::{floor, mth_cos, mth_sin};

use super::{Pos, at, get, kind};

/// Клетка, в которую попал луч, и грань.
pub struct Hit {
    pub pos: Pos,
    pub face: Pos,
}

/// Коробка `[x0, y0, z0, x1, y1, z1]` от угла клетки.
type Cube = [f64; 6];

const FULL: Cube = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
/// Источник жидкости как цель луча. Ваниль кэширует эту форму по состоянию жидкости при первом
/// обращении (`FlowingFluid.getShape`), а первой почти всегда оказывается открытая поверхность,
/// поэтому под водой она тоже на 8/9.
const SOURCE: Cube = [0.0, 0.0, 0.0, 1.0, (8.0f32 / 9.0) as f64, 1.0];

/// `Entity.calculateViewVector`.
pub fn view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let radians = std::f32::consts::PI / 180.0;
    let (x, y) = (f64::from(pitch * radians), f64::from(-yaw * radians));
    let (y_cos, y_sin) = (mth_cos(y), mth_sin(y));
    let (x_cos, x_sin) = (mth_cos(x), mth_sin(x));
    [
        f64::from(y_sin * x_cos),
        f64::from(-x_sin),
        f64::from(y_cos * x_cos),
    ]
}

/// Первая клетка на отрезке от `from` до `to`, где луч задел контур блока; с `sources` цель это и
/// источник воды или лавы.
pub fn clip(
    data: &BlockData,
    view: &impl BlockView,
    from: [f64; 3],
    to: [f64; 3],
    sources: bool,
) -> Option<Hit> {
    walk(from, to, |pos| cell_hit(data, view, pos, from, to, sources))
}

/// Первый блок на взгляде, жидкости не в счет (`ClipContext.Fluid.NONE`).
pub fn aimed(
    data: &BlockData,
    state_at: impl Fn(Pos) -> StateId,
    from: [f64; 3],
    to: [f64; 3],
) -> Option<Pos> {
    walk(from, to, |pos| {
        clip_boxes(&data.outline.boxes(state_at(pos), pos), pos, from, to).map(|_| pos)
    })
}

/// Как `aimed`, но вместе с гранью, в которую вошел взгляд.
pub fn aimed_face(
    data: &BlockData,
    state_at: impl Fn(Pos) -> StateId,
    from: [f64; 3],
    to: [f64; 3],
) -> Option<Hit> {
    walk(from, to, |pos| {
        let touch = clip_boxes(&data.outline.boxes(state_at(pos), pos), pos, from, to)?;
        Some(Hit {
            pos,
            face: touch.face,
        })
    })
}

/// Точка, где взгляд впервые задевает контур блока или жидкость любой высоты
/// (`ClipContext.Fluid.ANY`).
pub fn sight(
    data: &BlockData,
    state_at: impl Fn(Pos) -> StateId,
    from: [f64; 3],
    to: [f64; 3],
) -> Option<[f64; 3]> {
    walk(from, to, |pos| {
        let state = state_at(pos);
        let block = clip_boxes(&data.outline.boxes(state, pos), pos, from, to);
        let liquid = Fluid::of(data, state).and_then(|f| {
            let above = Fluid::of(data, state_at((pos.0, pos.1 + 1, pos.2)));
            let height = if above.is_some_and(|a| a.lava == f.lava) {
                1.0
            } else {
                f64::from(f32::from(f.amount) / 9.0)
            };
            clip_boxes(&[[0.0, 0.0, 0.0, 1.0, height, 1.0]], pos, from, to)
        });
        let nearest = [block, liquid]
            .into_iter()
            .flatten()
            .min_by(|a, b| a.distance.total_cmp(&b.distance))?;
        Some(std::array::from_fn(|i| {
            from[i] + (to[i] - from[i]) * nearest.distance
        }))
    })
}

/// Первое столкновение отрезка с коллизией блоков: доля пути, клетка и грань.
pub fn impact(
    data: &BlockData,
    state_at: impl Fn(Pos) -> StateId,
    from: [f64; 3],
    to: [f64; 3],
) -> Option<(f64, Pos)> {
    walk(from, to, |pos| {
        let shape = data.collision.boxes(state_at(pos), pos);
        clip_boxes(&shape, pos, from, to).map(|touch| (touch.distance, pos))
    })
}

/// Грань, в которую уперся отрезок, идя по коллизии блоков.
pub fn struck(
    data: &BlockData,
    state_at: impl Fn(Pos) -> StateId,
    from: [f64; 3],
    to: [f64; 3],
) -> Option<Pos> {
    walk(from, to, |pos| {
        let shape = data.collision.boxes(state_at(pos), pos);
        clip_boxes(&shape, pos, from, to).map(|touch| touch.face)
    })
}

/// Клетка с первым источником жидкости на отрезке, если раньше не попался контур блока
/// (`ClipContext.Fluid.SOURCE_ONLY`).
pub fn source(
    data: &BlockData,
    state_at: impl Fn(Pos) -> StateId,
    from: [f64; 3],
    to: [f64; 3],
) -> Option<Pos> {
    let found = walk(from, to, |pos| {
        let state = state_at(pos);
        if Fluid::of(data, state).is_some_and(|f| f.source)
            && clip_boxes(&[SOURCE], pos, from, to).is_some()
        {
            return Some((pos, true));
        }
        clip_boxes(&data.outline.boxes(state, pos), pos, from, to).map(|_| (pos, false))
    })?;
    // водный блок с контуром (затопленная плита) тоже годится: решает его жидкость
    Fluid::of(data, state_at(found.0))
        .is_some_and(|f| f.source)
        .then_some(found.0)
}

/// Первая клетка на пути отрезка, что подходит под `wanted`.
pub fn passes(from: [f64; 3], to: [f64; 3], wanted: impl Fn(Pos) -> bool) -> Option<Pos> {
    walk(from, to, |pos| wanted(pos).then_some(pos))
}

/// `clip` с `ClipContext.Block.COLLIDER`: заслоняет ли что-нибудь отрезок своей коллизией.
pub fn obstructed(data: &BlockData, view: &impl BlockView, from: [f64; 3], to: [f64; 3]) -> bool {
    walk(from, to, |pos| {
        let shape = data.collision.boxes(at(view, pos), pos);
        clip_boxes(&shape, pos, from, to)
    })
    .is_some()
}

/// `traverseBlocks`: клетки вдоль отрезка по порядку, пока `probe` что-нибудь не найдет.
fn walk<T>(from: [f64; 3], to: [f64; 3], probe: impl Fn(Pos) -> Option<T>) -> Option<T> {
    if from == to {
        return None;
    }
    let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
    let end: [f64; 3] = std::array::from_fn(|i| lerp(-1e-7, to[i], from[i]));
    let start: [f64; 3] = std::array::from_fn(|i| lerp(-1e-7, from[i], to[i]));
    let mut cell = start.map(floor);
    let probe = |c: [i32; 3]| probe((c[0], c[1], c[2]));
    if let Some(hit) = probe(cell) {
        return Some(hit);
    }
    let delta: [f64; 3] = std::array::from_fn(|i| end[i] - start[i]);
    let sign = delta.map(|d| if d == 0.0 { 0 } else { d.signum() as i32 });
    let step: [f64; 3] = std::array::from_fn(|i| {
        if sign[i] == 0 {
            f64::MAX
        } else {
            f64::from(sign[i]) / delta[i]
        }
    });
    let mut next: [f64; 3] = std::array::from_fn(|i| {
        let inside = start[i] - start[i].floor();
        step[i] * if sign[i] > 0 { 1.0 - inside } else { inside }
    });
    while next.iter().any(|&t| t <= 1.0) {
        let axis = if next[0] < next[1] {
            if next[0] < next[2] { 0 } else { 2 }
        } else if next[1] < next[2] {
            1
        } else {
            2
        };
        cell[axis] += sign[axis];
        next[axis] += step[axis];
        if let Some(hit) = probe(cell) {
            return Some(hit);
        }
    }
    None
}

/// Что луч задел в одной клетке: контур блока или жидкость, смотря что ближе.
fn cell_hit(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    from: [f64; 3],
    to: [f64; 3],
    sources: bool,
) -> Option<Hit> {
    let state = at(view, pos);
    let outline = data.outline.boxes(state, pos);
    let mut block = clip_boxes(&outline, pos, from, to);
    if let Some(found) = &mut block
        && let Some(shape) = interaction_shape(data, view, pos)
        && let Some(inner) = clip_boxes(&shape, pos, from, to)
        && inner.distance < found.distance
    {
        found.face = inner.face;
    }
    let liquid = Fluid::of(data, state)
        .filter(|f| sources && f.source)
        .and_then(|_| clip_boxes(&[SOURCE], pos, from, to));
    let nearest = match (block, liquid) {
        (Some(b), Some(l)) if l.distance < b.distance => l,
        (Some(b), _) => b,
        (None, l) => l?,
    };
    Some(Hit {
        pos,
        face: nearest.face,
    })
}

/// `getInteractionShape`: по этой форме берется грань, если она ближе контура.
fn interaction_shape(data: &BlockData, view: &impl BlockView, pos: Pos) -> Option<Vec<Cube>> {
    const P: f64 = 1.0 / 16.0;
    let state = at(view, pos);
    Some(match kind(data, state) {
        "composter" | "scaffolding" => vec![FULL],
        "cauldron" | "layered_cauldron" | "lava_cauldron" => {
            vec![[2.0 * P, 4.0 * P, 2.0 * P, 14.0 * P, 1.0, 14.0 * P]]
        }
        "hopper" => {
            let inside = [2.0 * P, 11.0 * P, 2.0 * P, 14.0 * P, 1.0, 14.0 * P];
            let spout = |x0: f64, z0: f64, x1: f64, z1: f64| {
                [x0 * P, 8.0 * P, z0 * P, x1 * P, 10.0 * P, z1 * P]
            };
            match get(data, state, "facing")? {
                "north" => vec![inside, spout(6.0, 0.0, 10.0, 4.0)],
                "south" => vec![inside, spout(6.0, 12.0, 10.0, 16.0)],
                "west" => vec![inside, spout(0.0, 6.0, 4.0, 10.0)],
                "east" => vec![inside, spout(12.0, 6.0, 16.0, 10.0)],
                _ => vec![inside],
            }
        }
        _ => return None,
    })
}

struct Touch {
    /// Доля отрезка до точки попадания.
    distance: f64,
    face: Pos,
}

/// `VoxelShape.clip`: начало внутри формы попадает сразу, иначе ближайшая грань коробок.
fn clip_boxes(boxes: &[Cube], pos: Pos, from: [f64; 3], to: [f64; 3]) -> Option<Touch> {
    let delta: [f64; 3] = std::array::from_fn(|i| to[i] - from[i]);
    if boxes.is_empty() || delta.iter().map(|d| d * d).sum::<f64>() < 1e-7 {
        return None;
    }
    let corner = [f64::from(pos.0), f64::from(pos.1), f64::from(pos.2)];
    let probe: [f64; 3] = std::array::from_fn(|i| from[i] + delta[i] * 0.001 - corner[i]);
    let holds = |b: &Cube| (0..3).all(|i| probe[i] >= b[i] && probe[i] < b[i + 3]);
    if boxes.iter().any(holds) {
        return Some(Touch {
            distance: 0.001,
            face: opposite_of_nearest(delta),
        });
    }
    let mut best = Touch {
        distance: 1.0,
        face: (0, 0, 0),
    };
    for b in boxes {
        for axis in 0..3 {
            if delta[axis].abs() <= 1e-7 {
                continue;
            }
            // луч входит с той стороны коробки, что смотрит навстречу
            let forward = delta[axis] > 0.0;
            let plane = corner[axis] + b[axis + if forward { 0 } else { 3 }];
            let t = (plane - from[axis]) / delta[axis];
            let others = [(axis + 1) % 3, (axis + 2) % 3];
            let within = others.iter().all(|&i| {
                let at = from[i] + t * delta[i];
                corner[i] + b[i] - 1e-7 < at && at < corner[i] + b[i + 3] + 1e-7
            });
            if 0.0 < t && t < best.distance && within {
                let mut face = [0; 3];
                face[axis] = if forward { -1 } else { 1 };
                best = Touch {
                    distance: t,
                    face: (face[0], face[1], face[2]),
                };
            }
        }
    }
    (best.face != (0, 0, 0)).then_some(best)
}

/// `Direction.getApproximateNearest(delta).getOpposite()`.
fn opposite_of_nearest(delta: [f64; 3]) -> Pos {
    let [x, y, z] = delta.map(|d| d as f32);
    let mut best = (f32::MIN_POSITIVE, (0, 0, -1));
    for d in DIRECTIONS {
        let dot = x * d.0 as f32 + y * d.1 as f32 + z * d.2 as f32;
        if dot > best.0 {
            best = (dot, d);
        }
    }
    let (dx, dy, dz) = best.1;
    (-dx, -dy, -dz)
}
