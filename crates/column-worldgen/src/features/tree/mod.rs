//! Фича `tree`: ствол, крона, корни и декораторы с последующим пересчётом листвы.

mod decorator;
mod fallen;
mod foliage;
mod root;
mod shape;
mod trunk;

use std::sync::Arc;

use serde_json::Value;

use super::FRandom;
use super::jset::{Pos, PosSet};
use super::level::{BlockData, FeatureLevel, flag};
use super::loader::Loader;
use super::predicate::block_table;
use super::state_provider::StateProvider;
use crate::blocks::StateId;
use crate::data::{Result, full_id};
use crate::features::placement::PlaceShared;
use crate::random::Random;
pub use decorator::Lists;
use decorator::TreeDecorator;
pub use fallen::FallenTree;
use foliage::FoliagePlacer;
use root::RootPlacer;
use trunk::TrunkPlacer;

/// Горизонтальные направления в порядке `Direction.Plane.HORIZONTAL`.
pub const HORIZONTAL: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

/// `Direction.Plane.HORIZONTAL.getRandomDirection`.
pub fn random_horizontal(random: &mut FRandom) -> (i32, i32) {
    HORIZONTAL[random.next_int_bounded(4) as usize]
}

#[derive(Debug)]
enum FeatureSize {
    TwoLayers {
        limit: i32,
        lower: i32,
        upper: i32,
        min_clipped: Option<i32>,
    },
    ThreeLayers {
        limit: i32,
        upper_limit: i32,
        lower: i32,
        middle: i32,
        upper: i32,
        min_clipped: Option<i32>,
    },
}

impl FeatureSize {
    fn parse(v: &Value) -> Result<Self> {
        let int = |name: &str, default: i32| -> Result<i32> {
            match v.get(name) {
                None => Ok(default),
                Some(n) => n
                    .as_i64()
                    .map(|n| n as i32)
                    .ok_or_else(|| format!("{name}: не число")),
            }
        };
        let min_clipped = match v.get("min_clipped_height") {
            None => None,
            Some(n) => Some(n.as_i64().ok_or("min_clipped_height")? as i32),
        };
        match v
            .get("type")
            .and_then(Value::as_str)
            .map(full_id)
            .as_deref()
        {
            Some("minecraft:two_layers_feature_size") => Ok(Self::TwoLayers {
                limit: int("limit", 1)?,
                lower: int("lower_size", 0)?,
                upper: int("upper_size", 1)?,
                min_clipped,
            }),
            Some("minecraft:three_layers_feature_size") => Ok(Self::ThreeLayers {
                limit: int("limit", 1)?,
                upper_limit: int("upper_limit", 1)?,
                lower: int("lower_size", 0)?,
                middle: int("middle_size", 1)?,
                upper: int("upper_size", 1)?,
                min_clipped,
            }),
            other => Err(format!("minimum_size {other:?} не поддержан")),
        }
    }

    fn min_clipped_height(&self) -> Option<i32> {
        match self {
            Self::TwoLayers { min_clipped, .. } | Self::ThreeLayers { min_clipped, .. } => {
                *min_clipped
            }
        }
    }

    fn size_at_height(&self, tree_height: i32, y: i32) -> i32 {
        match self {
            Self::TwoLayers {
                limit,
                lower,
                upper,
                ..
            } => {
                if y < *limit {
                    *lower
                } else {
                    *upper
                }
            }
            Self::ThreeLayers {
                limit,
                upper_limit,
                lower,
                middle,
                upper,
                ..
            } => {
                if y < *limit {
                    *lower
                } else if y >= tree_height - upper_limit {
                    *upper
                } else {
                    *middle
                }
            }
        }
    }
}

/// Теги и таблицы, нужные дереву.
#[derive(Debug)]
pub struct Tables {
    pub replaceable_by_trees: Arc<Vec<bool>>,
    pub leaves: Arc<Vec<bool>>,
    pub logs: Arc<Vec<bool>>,
    pub prevents_leaf_decay: Arc<Vec<bool>>,
    pub vine: Arc<Vec<bool>>,
}

impl Tables {
    pub fn load(data: &BlockData) -> Result<Self> {
        Ok(Self {
            replaceable_by_trees: data.tag("minecraft:replaceable_by_trees")?,
            leaves: data.tag("minecraft:leaves")?,
            logs: data.tag("minecraft:logs")?,
            prevents_leaf_decay: data.tag("minecraft:prevents_nearby_leaf_decay")?,
            vine: block_table(data, &Value::String("minecraft:vine".into()))?,
        })
    }
}

#[derive(Debug)]
pub struct TreeConfig {
    trunk_provider: StateProvider,
    trunk: TrunkPlacer,
    foliage_provider: StateProvider,
    foliage: FoliagePlacer,
    root: Option<RootPlacer>,
    size: FeatureSize,
    decorators: Vec<TreeDecorator>,
    ignore_vines: bool,
    below_trunk: StateProvider,
    tables: Tables,
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

impl TreeConfig {
    pub fn parse(loader: &Loader, config: &Value) -> Result<Self> {
        let data = loader.blocks;
        let tables = Tables::load(data)?;
        let trunk_provider = StateProvider::parse(data, field(config, "trunk_provider")?)?;
        let foliage_provider = StateProvider::parse(data, field(config, "foliage_provider")?)?;
        let below_trunk = StateProvider::parse(data, field(config, "below_trunk_provider")?)?;
        let decorators = field(config, "decorators")?
            .as_array()
            .ok_or("decorators")?
            .iter()
            .map(|d| TreeDecorator::parse(loader, d))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            trunk: TrunkPlacer::parse(data, field(config, "trunk_placer")?)?,
            foliage: FoliagePlacer::parse(field(config, "foliage_placer")?)?,
            root: match config.get("root_placer") {
                None => None,
                Some(r) => Some(RootPlacer::parse(data, r)?),
            },
            size: FeatureSize::parse(field(config, "minimum_size")?)?,
            ignore_vines: config
                .get("ignore_vines")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            trunk_provider,
            foliage_provider,
            below_trunk,
            decorators,
            tables,
        })
    }

    /// `TreeFeature.place`.
    pub fn place(
        &self,
        shared: &PlaceShared,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: Pos,
    ) -> bool {
        let mut tree = Tree {
            level,
            random,
            cfg: self,
            roots: PosSet::new(),
            trunks: PosSet::new(),
            foliage: PosSet::new(),
            decorations: PosSet::new(),
        };
        let placed = tree.do_place(origin);
        if !(placed && (!tree.trunks.is_empty() || !tree.foliage.is_empty())) {
            return false;
        }
        if !self.decorators.is_empty() {
            let sorted = |set: &PosSet| {
                let mut v = set.to_vec();
                v.sort_by_key(|p| p.1);
                v
            };
            let lists = Lists {
                logs: sorted(&tree.trunks),
                leaves: sorted(&tree.foliage),
                roots: sorted(&tree.roots),
            };
            let mut deco = Deco {
                level: &mut *tree.level,
                random: &mut *tree.random,
                tables: &self.tables,
                shared,
                decorations: std::mem::take(&mut tree.decorations),
            };
            for decorator in &self.decorators {
                decorator.place(&mut deco, &lists);
            }
            tree.decorations = deco.decorations;
        }
        let Some(bounds) = tree.bounds() else {
            return false;
        };
        let shape = tree.update_leaves(&bounds);
        shape::update_shape_at_edge(tree.level, &shape, &bounds);
        true
    }
}

/// Прямоугольник по позициям (`BoundingBox.encapsulatingPositions`).
pub struct Bounds {
    pub min: Pos,
    pub max: Pos,
}

impl Bounds {
    pub fn span(&self) -> (i32, i32, i32) {
        (
            self.max.0 - self.min.0 + 1,
            self.max.1 - self.min.1 + 1,
            self.max.2 - self.min.2 + 1,
        )
    }

    pub fn contains(&self, p: Pos) -> bool {
        p.0 >= self.min.0
            && p.0 <= self.max.0
            && p.1 >= self.min.1
            && p.1 <= self.max.1
            && p.2 >= self.min.2
            && p.2 <= self.max.2
    }
}

/// Контекст декораторов: уровень, ГСЧ, таблицы блоков и множество декораций.
pub struct Deco<'a, 'l> {
    pub level: &'a mut FeatureLevel<'l>,
    pub random: &'a mut FRandom,
    pub tables: &'a Tables,
    pub shared: &'a PlaceShared,
    pub decorations: PosSet,
}

impl Deco<'_, '_> {
    fn data(&self) -> &BlockData {
        self.level.data
    }

    pub fn is_air(&self, p: Pos) -> bool {
        self.level.is_air(p.0, p.1, p.2)
    }

    pub fn state(&self, p: Pos) -> StateId {
        self.level.get(p.0, p.1, p.2)
    }

    pub fn is_log(&self, p: Pos) -> bool {
        self.tables.logs[self.state(p) as usize]
    }

    pub fn is_vine(&self, p: Pos) -> bool {
        self.tables.vine[self.state(p) as usize]
    }

    pub fn set_decoration(&mut self, p: Pos, state: StateId) -> bool {
        self.decorations.insert(p);
        self.level.set(p.0, p.1, p.2, state)
    }

    pub fn try_set(&self, state: StateId, prop: &str, value: &str) -> StateId {
        self.data()
            .reg
            .with_property(state, prop, value)
            .unwrap_or(state)
    }
}

/// Состояние одной посадки дерева.
pub struct Tree<'a, 'l> {
    pub level: &'a mut FeatureLevel<'l>,
    pub random: &'a mut FRandom,
    pub cfg: &'a TreeConfig,
    pub roots: PosSet,
    pub trunks: PosSet,
    pub foliage: PosSet,
    pub decorations: PosSet,
}

impl Tree<'_, '_> {
    fn data(&self) -> &BlockData {
        self.level.data
    }

    pub fn is_air(&self, p: Pos) -> bool {
        self.level.is_air(p.0, p.1, p.2)
    }

    pub fn state(&self, p: Pos) -> StateId {
        self.level.get(p.0, p.1, p.2)
    }

    /// `TreeFeature.validTreePos`.
    pub fn valid_tree_pos(&self, p: Pos) -> bool {
        let s = self.state(p);
        self.data().has(s, flag::AIR) || self.cfg.tables.replaceable_by_trees[s as usize]
    }

    pub fn is_air_or_leaves(&self, p: Pos) -> bool {
        let s = self.state(p);
        self.data().has(s, flag::AIR) || self.cfg.tables.leaves[s as usize]
    }

    pub fn is_vine(&self, p: Pos) -> bool {
        self.cfg.tables.vine[self.state(p) as usize]
    }

    pub fn is_log(&self, p: Pos) -> bool {
        self.cfg.tables.logs[self.state(p) as usize]
    }

    /// Вода-источник в позиции (`isSourceOfType(WATER)`).
    pub fn is_water_source(&self, p: Pos) -> bool {
        let s = self.state(p);
        self.data().has(s, flag::WATER) && self.data().has(s, flag::SOURCE)
    }

    /// Вода любого уровня в позиции (тег жидкостей `water`).
    pub fn is_water(&self, p: Pos) -> bool {
        self.data().has(self.state(p), flag::WATER)
    }

    fn put(&mut self, p: Pos, state: StateId) -> bool {
        self.level.set(p.0, p.1, p.2, state)
    }

    pub fn set_root(&mut self, p: Pos, state: StateId) -> bool {
        self.roots.insert(p);
        self.put(p, state)
    }

    pub fn set_trunk(&mut self, p: Pos, state: StateId) -> bool {
        self.trunks.insert(p);
        self.put(p, state)
    }

    pub fn set_foliage(&mut self, p: Pos, state: StateId) -> bool {
        self.foliage.insert(p);
        self.put(p, state)
    }

    pub fn set_decoration(&mut self, p: Pos, state: StateId) -> bool {
        self.decorations.insert(p);
        self.put(p, state)
    }

    /// Установка значения свойства, если оно у блока есть (`trySetValue`).
    pub fn try_set(&self, state: StateId, prop: &str, value: &str) -> StateId {
        self.data()
            .reg
            .with_property(state, prop, value)
            .unwrap_or(state)
    }

    fn do_place(&mut self, origin: Pos) -> bool {
        let cfg = self.cfg;
        let tree_height = cfg.trunk.tree_height(self.random);
        let foliage_height = cfg.foliage.foliage_height(self.random, tree_height);
        let trunk_height = tree_height - foliage_height;
        let leaf_radius = cfg.foliage.foliage_radius(self.random, trunk_height);
        let trunk_origin = match &cfg.root {
            Some(r) => r.trunk_origin(origin, self.random),
            None => origin,
        };
        let min_y = origin.1.min(trunk_origin.1);
        let max_y = origin.1.max(trunk_origin.1) + tree_height + 1;
        if !(min_y > self.level.min_y() && max_y <= self.level.max_y() + 1) {
            return false;
        }
        let clipped = self.max_free_tree_height(tree_height, trunk_origin);
        let min_clipped = cfg.size.min_clipped_height();
        if !(clipped >= tree_height || min_clipped.is_some_and(|m| clipped >= m)) {
            return false;
        }
        if let Some(root) = &cfg.root
            && !root.place_roots(self, origin, trunk_origin)
        {
            return false;
        }
        let attachments = cfg.trunk.place_trunk(self, clipped, trunk_origin);
        for a in &attachments {
            cfg.foliage
                .create_foliage(self, clipped, a, foliage_height, leaf_radius);
        }
        true
    }

    fn max_free_tree_height(&self, max_height: i32, tree_pos: Pos) -> i32 {
        let cfg = self.cfg;
        for y in 0..=max_height + 1 {
            let r = cfg.size.size_at_height(max_height, y);
            for x in -r..=r {
                for z in -r..=r {
                    let p = (tree_pos.0 + x, tree_pos.1 + y, tree_pos.2 + z);
                    if !cfg.trunk.is_free(self, p) || !cfg.ignore_vines && self.is_vine(p) {
                        return y - 2;
                    }
                }
            }
        }
        max_height
    }

    fn bounds(&self) -> Option<Bounds> {
        let mut it = self
            .roots
            .iter()
            .chain(self.trunks.iter())
            .chain(self.foliage.iter())
            .chain(self.decorations.iter());
        let first = it.next()?;
        let mut b = Bounds {
            min: first,
            max: first,
        };
        for p in it {
            b.min = (b.min.0.min(p.0), b.min.1.min(p.1), b.min.2.min(p.2));
            b.max = (b.max.0.max(p.0), b.max.1.max(p.1), b.max.2.max(p.2));
        }
        Some(b)
    }

    /// `TreeFeature.updateLeaves`: расстояния листвы до брёвен; результат — форма затронутых клеток.
    fn update_leaves(&mut self, bounds: &Bounds) -> Vec<bool> {
        let (sx, sy, sz) = bounds.span();
        let index = |p: Pos| -> usize {
            (((p.0 - bounds.min.0) * sy + (p.1 - bounds.min.1)) * sz + (p.2 - bounds.min.2))
                as usize
        };
        let mut shape = vec![false; (sx * sy * sz) as usize];
        for p in self.decorations.iter().chain(self.roots.iter()) {
            if bounds.contains(p) {
                shape[index(p)] = true;
            }
        }
        // Множества `HashSet`: порядок выбора первой позиции влияет на итоговые расстояния.
        let mut to_check: Vec<PosSet> = (0..7).map(|_| PosSet::new()).collect();
        for p in self.trunks.iter() {
            to_check[0].insert(p);
        }
        let mut smallest = 0usize;
        let dirs: [(i32, i32, i32); 6] = [
            (0, -1, 0),
            (0, 1, 0),
            (0, 0, -1),
            (0, 0, 1),
            (-1, 0, 0),
            (1, 0, 0),
        ];
        loop {
            while smallest >= 7 || !to_check[smallest].is_empty() {
                if smallest >= 7 {
                    return shape;
                }
                let pos = to_check[smallest].first().unwrap();
                to_check[smallest].remove(pos);
                if bounds.contains(pos) {
                    if smallest != 0 {
                        let s = self.state(pos);
                        let new = self.try_set(s, "distance", &smallest.to_string());
                        self.put(pos, new);
                    }
                    shape[index(pos)] = true;
                    for d in dirs {
                        let n = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
                        if !bounds.contains(n) || shape[index(n)] {
                            continue;
                        }
                        let ns = self.state(n);
                        if let Some(dist) = self.leaf_distance(ns) {
                            let new = dist.min(smallest as i32 + 1);
                            if new < 7 {
                                let new = new as usize;
                                to_check[new].insert(n);
                                smallest = smallest.min(new);
                            }
                        }
                    }
                }
            }
            smallest += 1;
        }
    }

    /// `LeavesBlock.getOptionalDistanceAt`.
    fn leaf_distance(&self, state: StateId) -> Option<i32> {
        if self.cfg.tables.prevents_leaf_decay[state as usize] {
            return Some(0);
        }
        self.data()
            .reg
            .property(state, "distance")
            .and_then(|v| v.parse().ok())
    }
}
