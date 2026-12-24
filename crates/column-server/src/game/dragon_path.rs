//! Дорожки дракона: двадцать четыре узла тремя кольцами вокруг подиума и поиск пути между ними,
//! как `EnderDragon.findPath` с двоичной кучей `BinaryHeap`.

use column_worldgen::jmath;

use crate::placement::Pos;

/// Узлов всего: двенадцать на радиусе 60, восемь на 40 и четыре на 20.
pub(super) const NODES: usize = 24;
/// С этого узла начинается внутреннее кольцо: пока кристаллов нет, дракон держится его.
const INNER: usize = 12;

/// Соседи каждого узла битами.
const ADJACENT: [i32; NODES] = [
    6146, 8197, 8202, 16404, 32808, 32848, 65696, 131_392, 131_712, 263_424, 526_848, 525_313,
    1_581_057, 3_166_214, 2_138_120, 6_373_424, 4_358_208, 12_910_976, 9_044_480, 9_706_496,
    15_216_640, 13_688_832, 11_763_712, 8_257_536,
];

/// Места узлов в плане и насколько каждый выше поверхности.
pub(super) fn spots() -> [(i32, i32, i32); NODES] {
    let pi = std::f32::consts::PI;
    std::array::from_fn(|i| {
        let (ring, count, step, lift) = match i {
            0..12 => (60.0f32, 0, pi / 12.0, 5),
            12..20 => (40.0, 12, pi / 8.0, 15),
            _ => (20.0, 20, pi / 4.0, 5),
        };
        let angle = 2.0f32 * (-pi + step * (i - count) as f32);
        let x = jmath::floor(f64::from(ring * jmath::mth_cos(f64::from(angle))));
        let z = jmath::floor(f64::from(ring * jmath::mth_sin(f64::from(angle))));
        (x, z, lift)
    })
}

/// Путь по узлам: сколько пройдено и что осталось.
#[derive(Clone, Default)]
pub(super) struct Route {
    points: Vec<Pos>,
    cursor: usize,
}

impl Route {
    pub(super) fn done(&self) -> bool {
        self.cursor >= self.points.len()
    }

    pub(super) fn next(&self) -> Option<Pos> {
        self.points.get(self.cursor).copied()
    }

    pub(super) fn advance(&mut self) {
        self.cursor += 1;
    }

    /// Дойти некуда: остаток пути пропускается.
    pub(super) fn finish(&mut self) {
        self.cursor = self.points.len();
    }
}

fn squared(a: Pos, b: Pos) -> f32 {
    let x = (b.0 - a.0) as f32;
    let y = (b.1 - a.1) as f32;
    let z = (b.2 - a.2) as f32;
    x * x + y * y + z * z
}

fn distance(a: Pos, b: Pos) -> f32 {
    squared(a, b).sqrt()
}

/// Ближайший к точке узел; без кристаллов только из внутренних колец.
pub(super) fn closest(nodes: &[Pos; NODES], at: [f64; 3], crystals: bool) -> usize {
    let here = (
        jmath::floor(at[0]),
        jmath::floor(at[1]),
        jmath::floor(at[2]),
    );
    let mut best = (10_000.0f32, 0);
    for (i, &node) in nodes
        .iter()
        .enumerate()
        .skip(if crystals { 0 } else { INNER })
    {
        let gap = squared(node, here);
        if gap < best.0 {
            best = (gap, i);
        }
    }
    best.1
}

/// Куча открытых узлов с теми же перестановками, что у ванили: от них зависит выбор из равных.
#[derive(Default)]
struct Heap {
    items: Vec<usize>,
    cost: [f32; NODES],
    place: [Option<usize>; NODES],
}

impl Heap {
    fn put(&mut self, at: usize, node: usize) {
        self.items[at] = node;
        self.place[node] = Some(at);
    }

    fn up(&mut self, mut at: usize) {
        let node = self.items[at];
        while at > 0 {
            let parent = (at - 1) >> 1;
            let above = self.items[parent];
            if self.cost[node] >= self.cost[above] {
                break;
            }
            self.put(at, above);
            at = parent;
        }
        self.put(at, node);
    }

    fn down(&mut self, mut at: usize) {
        let node = self.items[at];
        let cost = self.cost[node];
        loop {
            let left = 1 + (at << 1);
            let right = left + 1;
            if left >= self.items.len() {
                break;
            }
            let first = self.cost[self.items[left]];
            let second = self
                .items
                .get(right)
                .map_or(f32::INFINITY, |&n| self.cost[n]);
            let (child, price) = if first < second {
                (left, first)
            } else {
                (right, second)
            };
            if price >= cost {
                break;
            }
            let moved = self.items[child];
            self.put(at, moved);
            at = child;
        }
        self.put(at, node);
    }

    fn insert(&mut self, node: usize, cost: f32) {
        self.cost[node] = cost;
        self.items.push(node);
        self.up(self.items.len() - 1);
    }

    fn pop(&mut self) -> Option<usize> {
        let first = *self.items.first()?;
        let last = self.items.pop()?;
        if !self.items.is_empty() {
            self.items[0] = last;
            self.down(0);
        }
        self.place[first] = None;
        Some(first)
    }

    fn change(&mut self, node: usize, cost: f32) {
        let Some(at) = self.place[node] else {
            return;
        };
        let old = self.cost[node];
        self.cost[node] = cost;
        if cost < old {
            self.up(at);
        } else {
            self.down(at);
        }
    }
}

/// `findPath`: от узла `start` до `end`, а за ним, если задана, конечная точка вне сетки. `None`,
/// если с места не сдвинуться.
pub(super) fn find(
    nodes: &[Pos; NODES],
    crystals: bool,
    start: usize,
    end: usize,
    last: Option<Pos>,
) -> Option<Route> {
    let mut walked = [0.0f32; NODES];
    let mut came: [Option<usize>; NODES] = [None; NODES];
    let mut closed = [false; NODES];
    let mut open = Heap::default();
    open.insert(start, distance(nodes[start], nodes[end]));
    let mut nearest = start;
    let lowest = if crystals { 0 } else { INNER };
    let rebuild = |came: &[Option<usize>; NODES], to: usize| {
        let mut points = vec![nodes[to]];
        let mut node = to;
        while let Some(before) = came[node] {
            node = before;
            points.push(nodes[node]);
        }
        points.reverse();
        points.extend(last);
        Route { points, cursor: 0 }
    };
    while let Some(here) = open.pop() {
        if here == end {
            return Some(rebuild(&came, end));
        }
        if distance(nodes[here], nodes[end]) < distance(nodes[nearest], nodes[end]) {
            nearest = here;
        }
        closed[here] = true;
        for next in lowest..NODES {
            if ADJACENT[here] & (1 << next) == 0 || closed[next] {
                continue;
            }
            let through = walked[here] + distance(nodes[here], nodes[next]);
            let known = open.place[next].is_some();
            if known && through >= walked[next] {
                continue;
            }
            came[next] = Some(here);
            walked[next] = through;
            let cost = through + distance(nodes[next], nodes[end]);
            if known {
                open.change(next, cost);
            } else {
                open.insert(next, cost);
            }
        }
    }
    (nearest != start).then(|| rebuild(&came, nearest))
}
