//! Климатические параметры и поиск ближайшего биома (`specs/biomes.md`).
//!
//! Параметры квантуются: `(long)(значение * 10000f)`. Поиск идет по R-дереву, построенному
//! так же, как в ванили: порядок построения влияет на выбор при равных расстояниях.

use std::cmp::Ordering;

/// `Climate.quantizeCoord`.
pub fn quantize(v: f32) -> i64 {
    (v * 10000.0f32) as i64
}

/// Отрезок значений параметра (в квантованных единицах).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub min: i64,
    pub max: i64,
}

impl Parameter {
    pub fn span(min: f32, max: f32) -> Self {
        assert!(min <= max, "min > max: {min} {max}");
        Self {
            min: quantize(min),
            max: quantize(max),
        }
    }

    pub fn point(v: f32) -> Self {
        Self::span(v, v)
    }

    /// Отрезок от начала `a` до конца `b`.
    pub fn between(a: Parameter, b: Parameter) -> Self {
        assert!(a.min <= b.max);
        Self {
            min: a.min,
            max: b.max,
        }
    }

    fn distance(&self, target: i64) -> i64 {
        let above = target - self.max;
        let below = self.min - target;
        if above > 0 { above } else { below.max(0) }
    }

    fn union(&self, other: Option<Parameter>) -> Parameter {
        match other {
            None => *self,
            Some(o) => Parameter {
                min: self.min.min(o.min),
                max: self.max.max(o.max),
            },
        }
    }
}

/// Шесть параметров и смещение.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParameterPoint {
    pub temperature: Parameter,
    pub humidity: Parameter,
    pub continentalness: Parameter,
    pub erosion: Parameter,
    pub depth: Parameter,
    pub weirdness: Parameter,
    pub offset: i64,
}

impl ParameterPoint {
    pub fn new(
        temperature: Parameter,
        humidity: Parameter,
        continentalness: Parameter,
        erosion: Parameter,
        depth: Parameter,
        weirdness: Parameter,
        offset: f32,
    ) -> Self {
        Self {
            temperature,
            humidity,
            continentalness,
            erosion,
            depth,
            weirdness,
            offset: quantize(offset),
        }
    }

    /// Квадрат расстояния до точки вместе с надбавкой `offset`.
    pub fn fitness(&self, target: &TargetPoint) -> i64 {
        let pairs = self.space().into_iter().zip(target.array());
        pairs.map(|(p, t)| p.distance(t).pow(2)).sum()
    }

    fn space(&self) -> [Parameter; 7] {
        [
            self.temperature,
            self.humidity,
            self.continentalness,
            self.erosion,
            self.depth,
            self.weirdness,
            Parameter {
                min: self.offset,
                max: self.offset,
            },
        ]
    }
}

/// Целевая точка (шесть параметров, уже квантованных).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetPoint {
    pub temperature: i64,
    pub humidity: i64,
    pub continentalness: i64,
    pub erosion: i64,
    pub depth: i64,
    pub weirdness: i64,
}

impl TargetPoint {
    /// `Climate.target`: float-значения квантуются.
    pub fn from_floats(t: f32, h: f32, c: f32, e: f32, d: f32, w: f32) -> Self {
        Self {
            temperature: quantize(t),
            humidity: quantize(h),
            continentalness: quantize(c),
            erosion: quantize(e),
            depth: quantize(d),
            weirdness: quantize(w),
        }
    }

    fn array(&self) -> [i64; 7] {
        [
            self.temperature,
            self.humidity,
            self.continentalness,
            self.erosion,
            self.depth,
            self.weirdness,
            0,
        ]
    }
}

const CHILDREN_PER_NODE: usize = 6;

use std::sync::Arc as Rc;

#[derive(Debug)]
enum Node {
    Leaf {
        space: [Parameter; 7],
        value: usize,
    },
    SubTree {
        space: [Parameter; 7],
        children: Vec<Rc<Node>>,
    },
}

impl Node {
    fn space(&self) -> &[Parameter; 7] {
        match self {
            Node::Leaf { space, .. } | Node::SubTree { space, .. } => space,
        }
    }

    fn distance(&self, target: &[i64; 7]) -> i64 {
        let mut d = 0i64;
        for (p, &t) in self.space().iter().zip(target) {
            let x = p.distance(t);
            d += x * x;
        }
        d
    }
}

/// Список "параметры -> значение" с деревом поиска.
pub struct ParameterList<T> {
    values: Vec<(ParameterPoint, T)>,
    root: Rc<Node>,
}

fn sub_tree(children: Vec<Rc<Node>>) -> Rc<Node> {
    let mut space: [Option<Parameter>; 7] = [None; 7];
    for c in &children {
        for (d, p) in c.space().iter().enumerate() {
            space[d] = Some(p.union(space[d]));
        }
    }
    Rc::new(Node::SubTree {
        space: space.map(|p| p.unwrap()),
        children,
    })
}

fn center(p: &Parameter) -> i64 {
    (p.min + p.max) / 2
}

/// Сортировка по цепочке измерений, начиная с `dimension` (стабильная, как `List.sort`).
fn sort_nodes(nodes: &mut [Rc<Node>], dimension: usize, absolute: bool) {
    let key = |n: &Rc<Node>, d: usize| {
        let c = center(&n.space()[d]);
        if absolute { c.abs() } else { c }
    };
    nodes.sort_by(|a, b| {
        for k in 0..7 {
            let d = (dimension + k) % 7;
            let o = key(a, d).cmp(&key(b, d));
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
}

fn bucketize(nodes: &[Rc<Node>]) -> Vec<Rc<Node>> {
    let exponent = ((nodes.len() as f64 - 0.01).ln() / 6f64.ln()).floor() as i32;
    let expected = 6usize.pow(exponent.max(0) as u32);
    let mut buckets = Vec::new();
    let mut children = Vec::new();
    for child in nodes {
        children.push(child.clone());
        if children.len() >= expected {
            buckets.push(sub_tree(std::mem::take(&mut children)));
        }
    }
    if !children.is_empty() {
        buckets.push(sub_tree(children));
    }
    buckets
}

fn cost(space: &[Parameter; 7]) -> i64 {
    space.iter().map(|p| (p.max - p.min).abs()).sum()
}

fn build(mut children: Vec<Rc<Node>>) -> Rc<Node> {
    assert!(!children.is_empty());
    if children.len() == 1 {
        return children.pop().unwrap();
    }
    if children.len() <= CHILDREN_PER_NODE {
        children.sort_by_key(|n| n.space().iter().map(|p| center(p).abs()).sum::<i64>());
        return sub_tree(children);
    }
    let mut min_cost = i64::MAX;
    let mut best: Option<(usize, Vec<Rc<Node>>)> = None;
    for d in 0..7 {
        // Список сортируется на месте от измерения к измерению, как в ванили.
        sort_nodes(&mut children, d, false);
        let buckets = bucketize(&children);
        let total: i64 = buckets.iter().map(|b| cost(b.space())).sum();
        if min_cost > total {
            min_cost = total;
            best = Some((d, buckets));
        }
    }
    let (dimension, mut buckets) = best.unwrap();
    sort_nodes(&mut buckets, dimension, true);
    sub_tree(
        buckets
            .into_iter()
            .map(|b| match &*b {
                Node::SubTree { children, .. } => build(children.clone()),
                _ => b.clone(),
            })
            .collect(),
    )
}

/// Поиск с памятью последнего результата (как в ванили он хранится на поток).
pub struct Searcher {
    last: Option<usize>,
}

impl Searcher {
    pub fn new() -> Self {
        Self { last: None }
    }
}

impl Default for Searcher {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ParameterList<T> {
    pub fn new(values: Vec<(ParameterPoint, T)>) -> Self {
        assert!(!values.is_empty(), "нужно хотя бы одно значение");
        let leaves = values
            .iter()
            .enumerate()
            .map(|(i, (p, _))| {
                Rc::new(Node::Leaf {
                    space: p.space(),
                    value: i,
                })
            })
            .collect();
        let root = build(leaves);
        Self { values, root }
    }

    pub fn values(&self) -> &[(ParameterPoint, T)] {
        &self.values
    }

    /// Ближайшее значение: порядок обхода и выбор при равенстве как в ванили.
    pub fn find(&self, target: &TargetPoint, searcher: &mut Searcher) -> &T {
        let t = target.array();
        let candidate = searcher
            .last
            .map(|i| (i, leaf_distance(&self.values[i].0, &t)));
        let found = search(&self.root, &t, candidate);
        searcher.last = Some(found.0);
        &self.values[found.0].1
    }

    /// Поиск без кандидата: первый в порядке обхода лист с наименьшим расстоянием и признак
    /// единственности такого листа. При единственном листе история запросов не влияет на
    /// результат; при ничьей берется кандидат, если он на том же расстоянии, иначе `first`.
    pub fn tie_info(&self, target: &TargetPoint) -> TieInfo {
        let t = target.array();
        let (first, distance) = search(&self.root, &t, None);
        let mut count = 0;
        count_at_distance(&self.root, &t, distance, &mut count);
        TieInfo {
            first,
            distance,
            unique: count == 1,
        }
    }

    /// То же, что `tie_info`, за один проход и с подсказкой: `hint` это любой лист, найденный раньше
    /// (обычно у соседней ячейки). Его расстояние служит верхней границей для отсечения ветвей,
    /// на результат граница не влияет: ближайший лист не дальше любого другого листа.
    pub fn tie_info_hinted(&self, target: &TargetPoint, hint: Option<usize>) -> TieInfo {
        let t = target.array();
        let bound = hint.map_or(i64::MAX, |h| leaf_distance(&self.values[h].0, &t));
        let mut state = Tie {
            first: usize::MAX,
            distance: bound,
            count: 0,
        };
        visit_tie(&self.root, &t, &mut state);
        TieInfo {
            first: state.first,
            distance: state.distance,
            unique: state.count == 1,
        }
    }

    /// Расстояние от цели до листа с индексом `leaf`.
    pub fn distance_to(&self, leaf: usize, target: &TargetPoint) -> i64 {
        leaf_distance(&self.values[leaf].0, &target.array())
    }

    pub fn value(&self, leaf: usize) -> &T {
        &self.values[leaf].1
    }

    /// Полный перебор (для проверки): первое значение с наименьшей "пригодностью".
    pub fn find_brute_force(&self, target: &TargetPoint) -> &T {
        let t = target.array();
        let mut best = 0;
        let mut best_fit = leaf_distance(&self.values[0].0, &t);
        for (i, (p, _)) in self.values.iter().enumerate().skip(1) {
            let f = leaf_distance(p, &t);
            if f < best_fit {
                best_fit = f;
                best = i;
            }
        }
        &self.values[best].1
    }
}

fn leaf_distance(p: &ParameterPoint, t: &[i64; 7]) -> i64 {
    let mut d = 0i64;
    for (s, &x) in p.space().iter().zip(t) {
        let v = s.distance(x);
        d += v * v;
    }
    d
}

/// Возвращает (индекс листа, расстояние до него).
fn search(node: &Node, target: &[i64; 7], candidate: Option<(usize, i64)>) -> (usize, i64) {
    match node {
        Node::Leaf { value, .. } => (*value, node.distance(target)),
        Node::SubTree { children, .. } => {
            let mut min_distance = candidate.map_or(i64::MAX, |c| c.1);
            let mut closest = candidate;
            for child in children {
                let child_distance = child.distance(target);
                if min_distance > child_distance {
                    let leaf = search(child, target, closest);
                    let leaf_distance = if matches!(**child, Node::Leaf { .. }) {
                        child_distance
                    } else {
                        leaf.1
                    };
                    if min_distance > leaf_distance {
                        min_distance = leaf_distance;
                        closest = Some(leaf);
                    }
                }
            }
            closest.expect("в поддереве нет листьев")
        }
    }
}

struct Tie {
    first: usize,
    distance: i64,
    count: u32,
}

/// Обход в порядке дерева: ближайший лист (первый при равенстве) и число листьев на этом расстоянии.
/// Ветви с нижней границей больше текущего минимума отсекаются; равные границы обходятся,
/// чтобы посчитать все листья на минимальном расстоянии.
fn visit_tie(node: &Node, target: &[i64; 7], state: &mut Tie) {
    match node {
        Node::Leaf { value, .. } => {
            let d = node.distance(target);
            if d < state.distance || (state.count == 0 && d == state.distance) {
                state.first = *value;
                state.distance = d;
                state.count = 1;
            } else if d == state.distance {
                state.count += 1;
            }
        }
        Node::SubTree { children, .. } => {
            for child in children {
                if child.distance(target) <= state.distance {
                    visit_tie(child, target, state);
                }
            }
        }
    }
}

/// Результат поиска без кандидата (см. `ParameterList::tie_info`).
#[derive(Debug, Clone, Copy)]
pub struct TieInfo {
    pub first: usize,
    pub distance: i64,
    pub unique: bool,
}

/// Считает листья на расстоянии `distance` (останавливается на втором).
fn count_at_distance(node: &Node, target: &[i64; 7], distance: i64, count: &mut u32) {
    if *count >= 2 {
        return;
    }
    match node {
        Node::Leaf { .. } => {
            if node.distance(target) == distance {
                *count += 1;
            }
        }
        Node::SubTree { children, .. } => {
            for child in children {
                if child.distance(target) <= distance {
                    count_at_distance(child, target, distance, count);
                }
            }
        }
    }
}
