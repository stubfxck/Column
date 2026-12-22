//! Выход из портала Нижнего мира (`PortalForcer`): поиск места под новый портал, его постройка и
//! перенос положения игрока из входного портала в выходной.

use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::random::Random;

use super::update::replace;
use super::{Pos, set};

/// Куда ведет портал Нижнего мира из измерения `from`.
pub fn other_side(from: &Dimension) -> &'static Dimension {
    if from.id == Dimension::NETHER.id {
        &Dimension::OVERWORLD
    } else {
        &Dimension::NETHER
    }
}

/// Ось портала в состоянии блока.
pub fn portal_x_axis(data: &BlockData, state: StateId) -> bool {
    super::get(data, state, "axis") != Some("z")
}

/// Дальность поиска существующего портала от расчетной точки выхода (`findClosestPortalPosition`).
pub fn search_radius(to: &Dimension) -> i32 {
    if to.id == Dimension::NETHER.id {
        16
    } else {
        128
    }
}

/// Горизонтальное направление вдоль портала: восток для оси `x`, юг для оси `z`.
fn along(x_axis: bool) -> (i32, i32) {
    if x_axis { (1, 0) } else { (0, 1) }
}

/// `getClockWise`.
fn clockwise((x, z): (i32, i32)) -> (i32, i32) {
    (-z, x)
}

/// Обход столбцов по спирали от центра (`BlockPos.spiralAround` на восток и юг).
fn spiral(center: (i32, i32), radius: i32) -> impl Iterator<Item = (i32, i32)> {
    const STEPS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let mut cursor = (center.0, center.1 + 1);
    let (mut leg, mut size, mut index) = (-1i32, 0, 0);
    std::iter::from_fn(move || {
        let step = STEPS[((leg + 4) % 4) as usize];
        cursor = (cursor.0 + step.0, cursor.1 + step.1);
        if index >= size {
            if leg >= 4 * radius {
                return None;
            }
            leg += 1;
            index = 0;
            size = leg / 2 + 1;
        }
        index += 1;
        Some(cursor)
    })
}

/// Где встанет новый портал.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    /// Нижняя клетка портала с меньшей координатой вдоль оси.
    pub corner: Pos,
    pub x_axis: bool,
    /// Подходящего места нет: порталу нужны своя площадка и расчищенный воздух.
    pub floating: bool,
}

/// Поиск места по блокам `get` и картам высот `height` (первая свободная клетка над тем, что
/// мешает движению). `None`, если портал негде поставить даже в воздухе.
pub fn find_spot(
    data: &BlockData,
    dimension: &Dimension,
    get: impl Fn(Pos) -> StateId,
    height: impl Fn(i32, i32) -> i32,
    origin: Pos,
    x_axis: bool,
) -> Option<Spot> {
    let replaceable = |pos: Pos| {
        let state = get(pos);
        data.has(state, flag::REPLACEABLE) && !data.has(state, flag::FLUID)
    };
    let direction = along(x_axis);
    let side = clockwise(direction);
    // клетка рамки: `width` вдоль портала, `offset` поперек него
    let cell = |from: Pos, width: i32, up: i32, offset: i32| {
        (
            from.0 + direction.0 * width + side.0 * offset,
            from.1 + up,
            from.2 + direction.1 * width + side.1 * offset,
        )
    };
    let hosts = |from: Pos, offset: i32| {
        (-1..3).all(|width| {
            (-1..4).all(|up| {
                let pos = cell(from, width, up, offset);
                if up < 0 {
                    data.has(get(pos), flag::SOLID)
                } else {
                    replaceable(pos)
                }
            })
        })
    };
    let vert = dimension.vert;
    let top = (vert.min_y + vert.height - 1).min(vert.min_y + dimension.logical_height - 1);
    let distance = |p: Pos| {
        let d = |a: i32, b: i32| f64::from(a - b) * f64::from(a - b);
        d(p.0, origin.0) + d(p.1, origin.1) + d(p.2, origin.2)
    };
    let mut full: Option<(f64, Pos)> = None;
    let mut partial: Option<(f64, Pos)> = None;
    for (x, z) in spiral((origin.0, origin.2), 16) {
        let mut y = top.min(height(x, z));
        while y >= vert.min_y {
            if replaceable((x, y, z)) {
                let first_empty = y;
                while y > vert.min_y && replaceable((x, y - 1, z)) {
                    y -= 1;
                }
                let depth = first_empty - y;
                let from = (x, y, z);
                if y + 4 <= top && (depth <= 0 || depth >= 3) && hosts(from, 0) {
                    let far = distance(from);
                    if hosts(from, -1) && hosts(from, 1) && full.is_none_or(|(best, _)| best > far)
                    {
                        full = Some((far, from));
                    }
                    if full.is_none() && partial.is_none_or(|(best, _)| best > far) {
                        partial = Some((far, from));
                    }
                }
            }
            y -= 1;
        }
    }
    if let Some((_, corner)) = full.or(partial) {
        return Some(Spot {
            corner,
            x_axis,
            floating: false,
        });
    }
    let lowest = (vert.min_y + 1).max(70);
    let highest = top - 9;
    (highest >= lowest).then(|| Spot {
        corner: (
            origin.0 - direction.0,
            origin.1.clamp(lowest, highest),
            origin.2 - direction.1,
        ),
        x_axis,
        floating: true,
    })
}

/// Ставит рамку и портал в найденном месте (`createPortal`).
pub fn build(data: &BlockData, view: &mut impl BlockView, spot: Spot, random: &mut impl Random) {
    let block = |name: &str| data.reg.default_state(name).unwrap_or(data.air);
    let obsidian = block("minecraft:obsidian");
    let direction = along(spot.x_axis);
    let side = clockwise(direction);
    let cell = |width: i32, up: i32, offset: i32| {
        (
            spot.corner.0 + direction.0 * width + side.0 * offset,
            spot.corner.1 + up,
            spot.corner.2 + direction.1 * width + side.1 * offset,
        )
    };
    if spot.floating {
        for offset in -1..2 {
            for width in 0..2 {
                for up in -1..3 {
                    let state = if up < 0 { obsidian } else { data.air };
                    replace(data, view, cell(width, up, offset), state, random);
                }
            }
        }
    }
    for width in -1..3 {
        for up in -1..4 {
            if width == -1 || width == 2 || up == -1 || up == 3 {
                replace(data, view, cell(width, up, 0), obsidian, random);
            }
        }
    }
    let portal = block("minecraft:nether_portal");
    let portal = set(data, portal, "axis", if spot.x_axis { "x" } else { "z" });
    for width in 0..2 {
        for up in 0..3 {
            let (x, y, z) = cell(width, up, 0);
            view.set(x, y, z, portal);
        }
    }
}

/// Прямоугольник из одинаковых блоков: угол с меньшими координатами, ширина вдоль оси и высота.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rectangle {
    pub corner: Pos,
    pub width: i32,
    pub height: i32,
}

/// `BlockUtil.getLargestRectangleAround` в вертикальной плоскости портала, до 21 клетки в стороны.
pub fn rectangle(test: impl Fn(Pos) -> bool, center: Pos, x_axis: bool) -> Rectangle {
    const LIMIT: i32 = 21;
    let direction = along(x_axis);
    let shifted = |across: i32, up: i32| {
        (
            center.0 + direction.0 * across,
            center.1 + up,
            center.2 + direction.1 * across,
        )
    };
    // сколько клеток подряд от `(across, up)` в сторону шага проходят проверку
    let run = |across: i32, up: i32, (da, du): (i32, i32), limit: i32| {
        let mut length = 0;
        while length < limit && test(shifted(across + da * (length + 1), up + du * (length + 1))) {
            length += 1;
        }
        length
    };
    let before = run(0, 0, (-1, 0), LIMIT);
    let after = run(0, 0, (1, 0), LIMIT);
    let middle = before as usize;
    let mut bounds = vec![(0, 0); (before + 1 + after) as usize];
    bounds[middle] = (run(0, 0, (0, -1), LIMIT), run(0, 0, (0, 1), LIMIT));
    let down = bounds[middle].0;
    for i in 1..=before {
        let last = bounds[middle - (i - 1) as usize];
        bounds[middle - i as usize] = (run(-i, 0, (0, -1), last.0), run(-i, 0, (0, 1), last.1));
    }
    for i in 1..=after {
        let last = bounds[middle + (i - 1) as usize];
        bounds[middle + i as usize] = (run(i, 0, (0, -1), last.0), run(i, 0, (0, 1), last.1));
    }
    let (mut best_across, mut best_up, mut width, mut height) = (0, 0, 0, 0);
    let mut columns = vec![0; bounds.len()];
    for row in (0..=down).rev() {
        for (column, &(below, above)) in columns.iter_mut().zip(&bounds) {
            let (low, high) = (down - below, down + above);
            *column = if row >= low && row <= high {
                high + 1 - row
            } else {
                0
            };
        }
        let (start, end, tall) = max_rectangle(&columns);
        let wide = end - start + 1;
        if wide * tall > width * height {
            (best_across, best_up, width, height) = (start, row, wide, tall);
        }
    }
    Rectangle {
        corner: shifted(best_across - before, best_up - down),
        width,
        height,
    }
}

/// `getMaxRectangleLocation`: наибольший прямоугольник под гистограммой, первый и последний
/// столбец и высота.
fn max_rectangle(columns: &[i32]) -> (i32, i32, i32) {
    let (mut best_start, mut best_end, mut best_height) = (0, 0, 0);
    let mut stack = vec![0usize];
    for column in 1..=columns.len() {
        let height = columns.get(column).copied().unwrap_or(0);
        while let Some(&top) = stack.last() {
            if height >= columns[top] {
                stack.push(column);
                break;
            }
            stack.pop();
            let start = stack.last().map_or(0, |&s| s + 1) as i32;
            if columns[top] * (column as i32 - start) > best_height * (best_end - best_start) {
                (best_start, best_end, best_height) = (start, column as i32, columns[top]);
            }
        }
        if stack.is_empty() {
            stack.push(column);
        }
    }
    (best_start, best_end - 1, best_height)
}

/// Место игрока относительно портала (`getRelativePosition`): доля ширины, доля высоты и отступ
/// от плоскости портала в блоках.
pub fn relative(portal: Rectangle, x_axis: bool, position: [f64; 3], size: (f64, f64)) -> [f64; 3] {
    let corner = [portal.corner.0, portal.corner.1, portal.corner.2].map(f64::from);
    let (axis, forward) = if x_axis { (0, 2) } else { (2, 0) };
    let width = f64::from(portal.width) - size.0;
    let height = f64::from(portal.height) - size.1;
    let right = if width > 0.0 {
        ((position[axis] - (corner[axis] + size.0 / 2.0)) / width).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let up = if height > 0.0 {
        ((position[1] - corner[1]) / height).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [right, up, position[forward] - (corner[forward] + 0.5)]
}

/// Где в выходном портале появится игрок (`createDimensionTransition`).
pub fn arrival(portal: Rectangle, x_axis: bool, offset: [f64; 3], size: (f64, f64)) -> [f64; 3] {
    let corner = [portal.corner.0, portal.corner.1, portal.corner.2].map(f64::from);
    let right = size.0 / 2.0 + (f64::from(portal.width) - size.0) * offset[0];
    let up = (f64::from(portal.height) - size.1) * offset[1];
    let forward = 0.5 + offset[2];
    let (x, z) = if x_axis {
        (right, forward)
    } else {
        (forward, right)
    };
    [corner[0] + x, corner[1] + up, corner[2] + z]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spiral_goes_around_the_center() {
        let cells: Vec<(i32, i32)> = spiral((0, 0), 2).collect();
        assert_eq!(&cells[..5], &[(0, 0), (1, 0), (1, 1), (0, 1), (-1, 1)]);
        let distinct: std::collections::HashSet<_> = cells.iter().collect();
        assert_eq!(distinct.len(), cells.len());
        assert!(cells.iter().all(|c| c.0.abs() <= 2 && c.1.abs() <= 3));
    }

    #[test]
    fn rectangle_is_the_whole_opening() {
        let inside = |p: Pos| (3..5).contains(&p.0) && (10..13).contains(&p.1) && p.2 == 7;
        for center in [(3, 10, 7), (4, 12, 7), (3, 11, 7)] {
            let found = rectangle(inside, center, true);
            let want = Rectangle {
                corner: (3, 10, 7),
                width: 2,
                height: 3,
            };
            assert_eq!(found, want, "{center:?}");
        }
    }

    #[test]
    fn arriving_keeps_the_place_inside_the_portal() {
        let portal = Rectangle {
            corner: (10, 64, 5),
            width: 2,
            height: 3,
        };
        let position = [10.7, 64.5, 5.5];
        let offset = relative(portal, true, position, (0.6, 1.8));
        let back = arrival(portal, true, offset, (0.6, 1.8));
        assert!(position.iter().zip(back).all(|(a, b)| (a - b).abs() < 1e-9));
    }
}
