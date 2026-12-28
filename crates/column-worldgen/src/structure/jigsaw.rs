//! Jigsaw: пулы шаблонов, элементы и раскладка частей (`JigsawStructure`, `JigsawPlacement`).
//! Здесь стадия старта: рамки частей и случайные выборы; сами блоки ставятся позже.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;

use super::bbox::BoundingBox;
use super::generate::{GenContext, Generator, Stub};
use super::piece::{Piece, PieceData};
use super::Parts;
use crate::data::{DataDir, Result};
use crate::features::level::Heightmap;
use crate::features::template::{JigsawBlock, Rotation};
use crate::random::{LegacyRandom, PositionalRandom, Random, WorldgenRandom};

type Pos = (i32, i32, i32);

const EMPTY_POOL: &str = "minecraft:empty";

/// `StructureTemplatePool.Projection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Projection {
    TerrainMatching,
    Rigid,
}

impl Projection {
    fn parse(v: Option<&Value>) -> Result<Self> {
        match v.and_then(Value::as_str) {
            Some("rigid") => Ok(Self::Rigid),
            Some("terrain_matching") => Ok(Self::TerrainMatching),
            other => Err(format!("projection: {other:?}")),
        }
    }
}

/// Элемент пула (`StructurePoolElement`).
#[derive(Debug)]
pub enum Element {
    Empty,
    /// `single_pool_element` и `legacy_single_pool_element`.
    Single {
        location: String,
        projection: Projection,
        legacy: bool,
        /// Сырой JSON `processors` и `override_liquid_settings` для стадии постановки.
        processors: Value,
        liquid: Option<String>,
    },
    List {
        elements: Vec<Arc<Element>>,
        projection: Projection,
    },
    Feature {
        feature: String,
        projection: Projection,
    },
}

impl Element {
    pub fn projection(&self) -> Projection {
        match self {
            Element::Empty => Projection::TerrainMatching,
            Element::Single { projection, .. }
            | Element::List { projection, .. }
            | Element::Feature { projection, .. } => *projection,
        }
    }

    fn parse(v: &Value, outer: Option<Projection>) -> Result<Arc<Self>> {
        let kind = v
            .get("element_type")
            .and_then(Value::as_str)
            .ok_or("element_type")?;
        let projection = match outer {
            Some(p) => p,
            None if kind == "minecraft:empty_pool_element" => Projection::TerrainMatching,
            None => Projection::parse(v.get("projection"))?,
        };
        Ok(Arc::new(match kind {
            "minecraft:empty_pool_element" => Element::Empty,
            "minecraft:single_pool_element" | "minecraft:legacy_single_pool_element" => {
                Element::Single {
                    location: v
                        .get("location")
                        .and_then(Value::as_str)
                        .ok_or("location")?
                        .to_string(),
                    projection,
                    legacy: kind == "minecraft:legacy_single_pool_element",
                    processors: v.get("processors").cloned().unwrap_or(Value::Null),
                    liquid: v
                        .get("override_liquid_settings")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                }
            }
            "minecraft:feature_pool_element" => Element::Feature {
                feature: v
                    .get("feature")
                    .and_then(Value::as_str)
                    .ok_or("feature")?
                    .to_string(),
                projection,
            },
            "minecraft:list_pool_element" => {
                let elements = v
                    .get("elements")
                    .and_then(Value::as_array)
                    .ok_or("elements")?
                    .iter()
                    // `setProjectionOnEachElement`: проекция списка перекрывает вложенные.
                    .map(|e| Element::parse(e, Some(projection)))
                    .collect::<Result<Vec<_>>>()?;
                if elements.is_empty() {
                    return Err("ListPoolElement: пустой список".into());
                }
                Element::List {
                    elements,
                    projection,
                }
            }
            other => return Err(format!("элемент пула {other}")),
        }))
    }

    /// `getSize(rotation)`.
    fn size(&self, generator: &Generator, rotation: Rotation) -> Pos {
        match self {
            Element::Empty | Element::Feature { .. } => (0, 0, 0),
            Element::Single { location, .. } => generator.template(location).size_rotated(rotation),
            Element::List { elements, .. } => elements.iter().fold((0, 0, 0), |acc, e| {
                let s = e.size(generator, rotation);
                (acc.0.max(s.0), acc.1.max(s.1), acc.2.max(s.2))
            }),
        }
    }

    /// `getBoundingBox(position, rotation)`.
    pub fn bounding_box(
        &self,
        generator: &Generator,
        position: Pos,
        rotation: Rotation,
    ) -> BoundingBox {
        match self {
            Element::Empty => panic!("EmptyPoolElement.getBoundingBox"),
            Element::Feature { .. } => {
                let s = self.size(generator, rotation);
                BoundingBox::new(
                    position.0,
                    position.1,
                    position.2,
                    position.0 + s.0,
                    position.1 + s.1,
                    position.2 + s.2,
                )
            }
            Element::Single { location, .. } => {
                let b = generator
                    .template(location)
                    .bounding_box(position, rotation);
                BoundingBox::new(b.min.0, b.min.1, b.min.2, b.max.0, b.max.1, b.max.2)
            }
            Element::List { elements, .. } => {
                let mut it = elements
                    .iter()
                    .filter(|e| !matches!(***e, Element::Empty))
                    .map(|e| e.bounding_box(generator, position, rotation));
                let mut b = it.next().expect("ListPoolElement без рамки");
                for o in it {
                    b.encapsulate(&o);
                }
                b
            }
        }
    }

    /// `getShuffledJigsawBlocks`.
    fn shuffled_jigsaws(
        &self,
        generator: &Generator,
        position: Pos,
        rotation: Rotation,
        random: &mut impl Random,
    ) -> Vec<JigsawBlock> {
        match self {
            Element::Empty => Vec::new(),
            Element::Feature { .. } => vec![JigsawBlock::feature_default(position)],
            Element::Single { location, .. } => {
                let mut list = generator.template(location).jigsaws(position, rotation);
                shuffle(&mut list, random);
                // Стабильная сортировка: больший `selection_priority` первым.
                list.sort_by_key(|j| std::cmp::Reverse(j.selection_priority));
                list
            }
            Element::List { elements, .. } => {
                elements[0].shuffled_jigsaws(generator, position, rotation, random)
            }
        }
    }

    pub fn ground_level_delta(&self) -> i32 {
        1
    }
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut impl Random) {
    let mut i = list.len();
    while i > 1 {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, swap_to);
        i -= 1;
    }
}

/// Пул шаблонов.
#[derive(Debug)]
pub struct Pool {
    pub fallback: String,
    /// Элементы, размноженные по весу (`templates`).
    templates: Vec<Arc<Element>>,
}

impl Pool {
    fn load(data: &DataDir, id: &str) -> Result<Self> {
        let v = data.worldgen("template_pool", id)?;
        let fallback = v
            .get("fallback")
            .and_then(Value::as_str)
            .ok_or("fallback")?
            .to_string();
        let mut templates = Vec::new();
        for e in v
            .get("elements")
            .and_then(Value::as_array)
            .ok_or("elements")?
        {
            let weight = e.get("weight").and_then(Value::as_i64).ok_or("weight")?;
            let element = Element::parse(e.get("element").ok_or("element")?, None)?;
            for _ in 0..weight {
                templates.push(element.clone());
            }
        }
        Ok(Self {
            fallback,
            templates,
        })
    }

    pub fn size(&self) -> usize {
        self.templates.len()
    }

    /// `getRandomTemplate`.
    fn random_template(&self, random: &mut impl Random) -> Arc<Element> {
        if self.templates.is_empty() {
            Arc::new(Element::Empty)
        } else {
            self.templates[random.next_int_bounded(self.templates.len() as i32) as usize].clone()
        }
    }

    /// `getShuffledTemplates`.
    fn shuffled(&self, random: &mut impl Random) -> Vec<Arc<Element>> {
        let mut list = self.templates.clone();
        shuffle(&mut list, random);
        list
    }

    /// `getMaxSize`: наибольшая высота рамки среди непустых элементов.
    fn max_size(&self, generator: &Generator) -> i32 {
        self.templates
            .iter()
            .filter(|e| !matches!(***e, Element::Empty))
            .map(|e| {
                e.bounding_box(generator, (0, 0, 0), Rotation::None)
                    .y_span()
            })
            .max()
            .unwrap_or(0)
    }
}

/// Кэш пулов.
#[derive(Default)]
pub struct Pools {
    cache: RefCell<HashMap<String, Option<Arc<Pool>>>>,
}

impl Pools {
    fn get(&self, shared: &Parts, data: &DataDir, id: &str) -> Option<Arc<Pool>> {
        if let Some(p) = self.cache.borrow().get(id) {
            return p.clone();
        }
        if let Some(p) = shared.pools.lock().expect("пулы").get(id) {
            self.cache.borrow_mut().insert(id.to_string(), p.clone());
            return p.clone();
        }
        // Отсутствующий пул у ванили дает только предупреждение в журнале; ошибка разбора остается ошибкой.
        let pool = data
            .has_worldgen("template_pool", id)
            .then(|| Arc::new(Pool::load(data, id).unwrap_or_else(|e| panic!("пул {id}: {e}"))));
        let pool = shared
            .pools
            .lock()
            .expect("пулы")
            .entry(id.to_string())
            .or_insert(pool)
            .clone();
        self.cache.borrow_mut().insert(id.to_string(), pool.clone());
        pool
    }
}

/// Привязка псевдонима пула (`PoolAliasBinding`).
#[derive(Debug, Clone)]
pub enum Alias {
    Direct {
        alias: String,
        target: String,
    },
    Random {
        alias: String,
        targets: Vec<(String, i32)>,
    },
    RandomGroup(Vec<(Vec<Alias>, i32)>),
}

/// `WeightedList.getRandomOrThrow`: индекс по накопленному весу.
fn pick_weighted(random: &mut impl Random, weights: &[i32]) -> usize {
    let total: i32 = weights.iter().sum();
    let mut selection = random.next_int_bounded(total);
    for (i, w) in weights.iter().enumerate() {
        selection -= w;
        if selection < 0 {
            return i;
        }
    }
    weights.len() - 1
}

impl Alias {
    fn parse(v: &Value) -> Result<Self> {
        let s = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or(format!("alias.{k}"))
        };
        let weight = |t: &Value| {
            t.get("weight")
                .and_then(Value::as_i64)
                .map(|w| w as i32)
                .ok_or("weight".to_string())
        };
        match v.get("type").and_then(Value::as_str).ok_or("alias.type")? {
            "minecraft:direct" => Ok(Alias::Direct {
                alias: s("alias")?,
                target: s("target")?,
            }),
            "minecraft:random" => {
                let targets = v
                    .get("targets")
                    .and_then(Value::as_array)
                    .ok_or("alias.targets")?
                    .iter()
                    .map(|t| {
                        Ok((
                            t.get("data")
                                .and_then(Value::as_str)
                                .ok_or("alias.data")?
                                .to_string(),
                            weight(t)?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(Alias::Random {
                    alias: s("alias")?,
                    targets,
                })
            }
            "minecraft:random_group" => {
                let groups = v
                    .get("groups")
                    .and_then(Value::as_array)
                    .ok_or("alias.groups")?
                    .iter()
                    .map(|g| {
                        let list = g
                            .get("data")
                            .and_then(Value::as_array)
                            .ok_or("alias.data")?
                            .iter()
                            .map(Alias::parse)
                            .collect::<Result<Vec<_>>>()?;
                        Ok((list, weight(g)?))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(Alias::RandomGroup(groups))
            }
            other => Err(format!("alias {other}")),
        }
    }

    fn resolve(&self, random: &mut impl Random, out: &mut HashMap<String, String>) {
        match self {
            Alias::Direct { alias, target } => {
                out.insert(alias.clone(), target.clone());
            }
            Alias::Random { alias, targets } => {
                let w: Vec<i32> = targets.iter().map(|t| t.1).collect();
                let i = pick_weighted(random, &w);
                out.insert(alias.clone(), targets[i].0.clone());
            }
            Alias::RandomGroup(groups) => {
                let w: Vec<i32> = groups.iter().map(|g| g.1).collect();
                let i = pick_weighted(random, &w);
                for b in &groups[i].0 {
                    b.resolve(random, out);
                }
            }
        }
    }
}

/// `PoolAliasLookup.create`: `RandomSource.create(seed).forkPositional().at(pos)`.
fn alias_lookup(aliases: &[Alias], pos: Pos, seed: i64) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if aliases.is_empty() {
        return out;
    }
    let mut base = LegacyRandom::new(seed);
    let factory = base.fork_positional();
    let mut random = factory.at(pos.0, pos.1, pos.2);
    for a in aliases {
        a.resolve(&mut random, &mut out);
    }
    out
}

/// `VerticalAnchor`.
#[derive(Debug, Clone, Copy)]
pub enum Anchor {
    Absolute(i32),
    AboveBottom(i32),
    BelowTop(i32),
}

impl Anchor {
    fn parse(v: &Value) -> Result<Self> {
        let get = |k: &str| v.get(k).and_then(Value::as_i64).map(|x| x as i32);
        if let Some(y) = get("absolute") {
            Ok(Self::Absolute(y))
        } else if let Some(y) = get("above_bottom") {
            Ok(Self::AboveBottom(y))
        } else if let Some(y) = get("below_top") {
            Ok(Self::BelowTop(y))
        } else {
            Err(format!("vertical anchor: {v}"))
        }
    }

    fn resolve(self, min_y: i32, height: i32) -> i32 {
        match self {
            Anchor::Absolute(y) => y,
            Anchor::AboveBottom(o) => min_y + o,
            Anchor::BelowTop(o) => height - 1 + min_y - o,
        }
    }
}

/// `HeightProvider`: константа или равномерное распределение.
#[derive(Debug, Clone)]
pub enum HeightProvider {
    Anchor(Anchor),
    Uniform { min: Anchor, max: Anchor },
}

impl HeightProvider {
    fn parse(v: &Value) -> Result<Self> {
        match v.get("type").and_then(Value::as_str) {
            None => Ok(Self::Anchor(Anchor::parse(v)?)),
            Some("minecraft:constant") => Ok(Self::Anchor(Anchor::parse(
                v.get("value").ok_or("constant.value")?,
            )?)),
            Some("minecraft:uniform") => Ok(Self::Uniform {
                min: Anchor::parse(v.get("min_inclusive").ok_or("min_inclusive")?)?,
                max: Anchor::parse(v.get("max_inclusive").ok_or("max_inclusive")?)?,
            }),
            Some(other) => Err(format!("height provider {other}")),
        }
    }

    fn sample(&self, random: &mut impl Random, min_y: i32, height: i32) -> i32 {
        match self {
            HeightProvider::Anchor(a) => a.resolve(min_y, height),
            HeightProvider::Uniform { min, max } => {
                let (lo, hi) = (min.resolve(min_y, height), max.resolve(min_y, height));
                if lo > hi {
                    lo
                } else {
                    random.next_int_bounded(hi - lo + 1) + lo
                }
            }
        }
    }
}

/// Параметры `JigsawStructure`.
#[derive(Debug, Clone)]
pub struct Params {
    pub start_pool: String,
    pub start_jigsaw_name: Option<String>,
    pub max_depth: i32,
    pub start_height: HeightProvider,
    pub use_expansion_hack: bool,
    pub project_to_heightmap: Option<Heightmap>,
    pub max_horizontal: i32,
    pub max_vertical: i32,
    pub aliases: Vec<Alias>,
    pub padding_bottom: i32,
    pub padding_top: i32,
    pub liquid_settings: String,
}

impl Params {
    pub fn parse(json: &Value) -> Result<Self> {
        let (h, v) = match json
            .get("max_distance_from_center")
            .ok_or("max_distance_from_center")?
        {
            Value::Number(n) => {
                let n = n.as_i64().ok_or("max_distance")? as i32;
                (n, n)
            }
            o => (
                o.get("horizontal")
                    .and_then(Value::as_i64)
                    .ok_or("horizontal")? as i32,
                o.get("vertical").and_then(Value::as_i64).unwrap_or(384) as i32,
            ),
        };
        let (pb, pt) = match json.get("dimension_padding") {
            None => (0, 0),
            Some(Value::Number(n)) => {
                let n = n.as_i64().ok_or("padding")? as i32;
                (n, n)
            }
            Some(o) => (
                o.get("bottom").and_then(Value::as_i64).unwrap_or(0) as i32,
                o.get("top").and_then(Value::as_i64).unwrap_or(0) as i32,
            ),
        };
        let heightmap = match json
            .get("project_start_to_heightmap")
            .and_then(Value::as_str)
        {
            None => None,
            Some("WORLD_SURFACE_WG") => Some(Heightmap::WorldSurfaceWg),
            Some("OCEAN_FLOOR_WG") => Some(Heightmap::OceanFloorWg),
            Some(other) => return Err(format!("project_start_to_heightmap {other}")),
        };
        Ok(Self {
            start_pool: json
                .get("start_pool")
                .and_then(Value::as_str)
                .ok_or("start_pool")?
                .to_string(),
            start_jigsaw_name: json
                .get("start_jigsaw_name")
                .and_then(Value::as_str)
                .map(str::to_string),
            max_depth: json.get("size").and_then(Value::as_i64).ok_or("size")? as i32,
            start_height: HeightProvider::parse(json.get("start_height").ok_or("start_height")?)?,
            use_expansion_hack: json
                .get("use_expansion_hack")
                .and_then(Value::as_bool)
                .ok_or("use_expansion_hack")?,
            project_to_heightmap: heightmap,
            max_horizontal: h,
            max_vertical: v,
            aliases: json
                .get("pool_aliases")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(Alias::parse).collect::<Result<Vec<_>>>())
                .transpose()?
                .unwrap_or_default(),
            padding_bottom: pb,
            padding_top: pt,
            liquid_settings: json
                .get("liquid_settings")
                .and_then(Value::as_str)
                .unwrap_or("apply_waterlogging")
                .to_string(),
        })
    }
}

/// Часть-элемент пула (`PoolElementStructurePiece`).
#[derive(Debug, Clone)]
pub struct JigsawPiece {
    pub element: Arc<Element>,
    pub position: Pos,
    pub ground_level_delta: i32,
    pub rotation: Rotation,
    pub junctions: Vec<Junction>,
    pub liquid_settings: String,
}

/// `JigsawJunction`.
#[derive(Debug, Clone)]
pub struct Junction {
    pub source_x: i32,
    pub source_ground_y: i32,
    pub source_z: i32,
    pub delta_y: i32,
    pub dest_projection: Projection,
}

/// Свободный объем (`VoxelShape`): внешний параллелепипед (верхние границы исключены)
/// без прямоугольных "дыр". Для целочисленных рамок это точный эквивалент форм ванили.
#[derive(Debug, Clone)]
struct Region {
    outer: [i32; 6],
    holes: Vec<BoundingBox>,
}

impl Region {
    fn of_box(b: &BoundingBox) -> Self {
        Self {
            outer: [
                b.min_x,
                b.min_y,
                b.min_z,
                b.max_x + 1,
                b.max_y + 1,
                b.max_z + 1,
            ],
            holes: Vec::new(),
        }
    }

    /// `!joinIsNotEmpty(free, AABB.of(b).deflate(0.25), ONLY_SECOND)`: рамка целиком свободна.
    fn contains(&self, b: &BoundingBox) -> bool {
        let o = &self.outer;
        b.min_x >= o[0]
            && b.min_y >= o[1]
            && b.min_z >= o[2]
            && b.max_x < o[3]
            && b.max_y < o[4]
            && b.max_z < o[5]
            && self.holes.iter().all(|h| !h.intersects(b))
    }
}

type Shared = Rc<RefCell<Option<Region>>>;

struct State {
    piece: usize,
    free: Shared,
    depth: i32,
}

/// `SequencedPriorityIterator`: по убыванию приоритета, при равном в порядке добавления.
#[derive(Default)]
struct PriorityQueue {
    queues: BTreeMap<i32, VecDeque<State>>,
}

impl PriorityQueue {
    fn add(&mut self, state: State, priority: i32) {
        self.queues.entry(priority).or_default().push_back(state);
    }

    fn next(&mut self) -> Option<State> {
        let (&p, q) = self.queues.iter_mut().rev().find(|(_, q)| !q.is_empty())?;
        let state = q.pop_front();
        if q.is_empty() {
            self.queues.remove(&p);
        }
        state
    }
}

struct Placer<'a> {
    generator: &'a Generator<'a>,
    max_depth: i32,
    aliases: &'a HashMap<String, String>,
    pieces: Vec<(JigsawPiece, BoundingBox)>,
    queue: PriorityQueue,
    use_hack: bool,
}

/// `JigsawBlock.canAttach`.
fn can_attach(source: &JigsawBlock, target: &JigsawBlock) -> bool {
    source.front == target.front.opposite()
        && (source.rollable || source.top == target.top)
        && source.target == target.name
}

impl Placer<'_> {
    fn resolve<'b>(&'b self, name: &'b str) -> &'b str {
        self.aliases.get(name).map_or(name, String::as_str)
    }

    fn pool(&self, name: &str) -> Option<Arc<Pool>> {
        self.generator
            .jigsaw_pools()
            .get(
                &self.generator.world.parts,
                self.generator.data(),
                self.resolve(name),
            )
    }

    /// `Placer.tryPlacingChildren`.
    fn try_placing_children(
        &mut self,
        source_index: usize,
        context_free: &Shared,
        depth: i32,
        random: &mut WorldgenRandom<LegacyRandom>,
    ) {
        let (source_piece, source_bb) = self.pieces[source_index].clone();
        let source_element = source_piece.element.clone();
        let source_rotation = source_piece.rotation;
        let source_projection = source_element.projection();
        let source_rigid = source_projection == Projection::Rigid;
        let source_free: Shared = Rc::new(RefCell::new(None));
        let source_box_y = source_bb.min_y;
        let generator = self.generator;
        let jigsaws = source_element.shuffled_jigsaws(
            generator,
            source_piece.position,
            source_rotation,
            random,
        );
        'next_jigsaw: for source_jigsaw in jigsaws {
            let source_jigsaw_pos = source_jigsaw.pos;
            let step = source_jigsaw.front.step();
            let target_jigsaw_pos = (
                source_jigsaw_pos.0 + step.0,
                source_jigsaw_pos.1 + step.1,
                source_jigsaw_pos.2 + step.2,
            );
            let source_jigsaw_local_y = source_jigsaw_pos.1 - source_box_y;
            let mut source_base_height = i32::MIN;
            let pool_name = self.resolve(&source_jigsaw.pool).to_string();
            let Some(target_pool) = self.pool(&pool_name) else {
                continue;
            };
            if target_pool.size() == 0 && pool_name != EMPTY_POOL {
                continue;
            }
            let Some(fallback) = self.pool(&target_pool.fallback) else {
                continue;
            };
            if fallback.size() == 0 && self.resolve(&target_pool.fallback) != EMPTY_POOL {
                continue;
            }
            let attach_inside_source = source_bb.is_inside(
                target_jigsaw_pos.0,
                target_jigsaw_pos.1,
                target_jigsaw_pos.2,
            );
            let children_free: Shared = if attach_inside_source {
                if source_free.borrow().is_none() {
                    *source_free.borrow_mut() = Some(Region::of_box(&source_bb));
                }
                source_free.clone()
            } else {
                context_free.clone()
            };
            let mut target_pieces: Vec<Arc<Element>> = Vec::new();
            if depth != self.max_depth {
                target_pieces.extend(target_pool.shuffled(random));
            }
            target_pieces.extend(fallback.shuffled(random));
            let placement_priority = source_jigsaw.placement_priority;
            for target_element in target_pieces {
                if matches!(*target_element, Element::Empty) {
                    break;
                }
                let mut rotations = Rotation::ALL;
                shuffle(&mut rotations, random);
                for target_rotation in rotations {
                    let target_jigsaws = target_element.shuffled_jigsaws(
                        generator,
                        (0, 0, 0),
                        target_rotation,
                        random,
                    );
                    let hack_box =
                        target_element.bounding_box(generator, (0, 0, 0), target_rotation);
                    let expand_to = if self.use_hack && hack_box.y_span() <= 16 {
                        target_jigsaws
                            .iter()
                            .map(|tj| {
                                let f = tj.front.step();
                                if !hack_box.is_inside(
                                    tj.pos.0 + f.0,
                                    tj.pos.1 + f.1,
                                    tj.pos.2 + f.2,
                                ) {
                                    return 0;
                                }
                                let child = self.pool(&tj.pool);
                                let child_size =
                                    child.as_ref().map_or(0, |p| p.max_size(generator));
                                let fallback_size = child
                                    .as_ref()
                                    .and_then(|p| self.pool(&p.fallback))
                                    .map_or(0, |p| p.max_size(generator));
                                child_size.max(fallback_size)
                            })
                            .max()
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    for target_jigsaw in &target_jigsaws {
                        if !can_attach(&source_jigsaw, target_jigsaw) {
                            continue;
                        }
                        let target_local = target_jigsaw.pos;
                        let raw_pos = (
                            target_jigsaw_pos.0 - target_local.0,
                            target_jigsaw_pos.1 - target_local.1,
                            target_jigsaw_pos.2 - target_local.2,
                        );
                        let raw_bb =
                            target_element.bounding_box(generator, raw_pos, target_rotation);
                        let target_projection = target_element.projection();
                        let target_rigid = target_projection == Projection::Rigid;
                        let target_local_y = target_local.1;
                        let delta_y = source_jigsaw_local_y - target_local_y + step.1;
                        let target_box_y = if source_rigid && target_rigid {
                            source_box_y + delta_y
                        } else {
                            if source_base_height == i32::MIN {
                                source_base_height = generator.base_height(
                                    source_jigsaw_pos.0,
                                    source_jigsaw_pos.2,
                                    Heightmap::WorldSurfaceWg,
                                );
                            }
                            source_base_height - target_local_y
                        };
                        let y_offset = target_box_y - raw_bb.min_y;
                        let mut target_bb = raw_bb.moved(0, y_offset, 0);
                        let target_pos = (raw_pos.0, raw_pos.1 + y_offset, raw_pos.2);
                        if expand_to > 0 {
                            let new_size = (expand_to + 1).max(target_bb.max_y - target_bb.min_y);
                            let y = target_bb.min_y + new_size;
                            target_bb.encapsulate(&BoundingBox::new(
                                target_bb.min_x,
                                y,
                                target_bb.min_z,
                                target_bb.min_x,
                                y,
                                target_bb.min_z,
                            ));
                        }
                        let free = children_free
                            .borrow()
                            .as_ref()
                            .is_some_and(|r| r.contains(&target_bb));
                        if !free {
                            continue;
                        }
                        if let Some(r) = children_free.borrow_mut().as_mut() {
                            r.holes.push(target_bb);
                        }
                        let source_ground = self.pieces[source_index].0.ground_level_delta;
                        let target_ground = if target_rigid {
                            source_ground - delta_y
                        } else {
                            target_element.ground_level_delta()
                        };
                        let junction_y = if source_rigid {
                            source_box_y + source_jigsaw_local_y
                        } else if target_rigid {
                            target_box_y + target_local_y
                        } else {
                            if source_base_height == i32::MIN {
                                source_base_height = generator.base_height(
                                    source_jigsaw_pos.0,
                                    source_jigsaw_pos.2,
                                    Heightmap::WorldSurfaceWg,
                                );
                            }
                            source_base_height + delta_y / 2
                        };
                        self.pieces[source_index].0.junctions.push(Junction {
                            source_x: target_jigsaw_pos.0,
                            source_ground_y: junction_y - source_jigsaw_local_y + source_ground,
                            source_z: target_jigsaw_pos.2,
                            delta_y,
                            dest_projection: target_projection,
                        });
                        let target_piece = JigsawPiece {
                            element: target_element.clone(),
                            position: target_pos,
                            ground_level_delta: target_ground,
                            rotation: target_rotation,
                            junctions: vec![Junction {
                                source_x: source_jigsaw_pos.0,
                                source_ground_y: junction_y - target_local_y + target_ground,
                                source_z: source_jigsaw_pos.2,
                                delta_y: -delta_y,
                                dest_projection: source_projection,
                            }],
                            liquid_settings: source_piece.liquid_settings.clone(),
                        };
                        self.pieces.push((target_piece, target_bb));
                        if depth < self.max_depth {
                            self.queue.add(
                                State {
                                    piece: self.pieces.len() - 1,
                                    free: children_free.clone(),
                                    depth: depth + 1,
                                },
                                placement_priority,
                            );
                        }
                        continue 'next_jigsaw;
                    }
                }
            }
        }
    }
}

/// `JigsawPlacement.addPieces`: старт и отложенная раскладка.
pub fn find_generation_point(ctx: &mut GenContext, params: &Params) -> Option<Stub> {
    let generator = ctx.generator;
    let (min_y, height) = (generator.min_y(), generator.height());
    let h = params.start_height.sample(&mut ctx.random, min_y, height);
    let position = (ctx.min_block_x(), h, ctx.min_block_z());
    let aliases = alias_lookup(&params.aliases, position, generator.seed);
    let resolve = |name: &str| {
        aliases
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    };
    let center_rotation = Rotation::random(&mut ctx.random);
    let center_pool = generator
        .jigsaw_pools()
        .get(
            &generator.world.parts,
            generator.data(),
            &resolve(&params.start_pool),
        )?;
    let center_element = center_pool.random_template(&mut ctx.random);
    if matches!(*center_element, Element::Empty) {
        return None;
    }
    let anchored = match &params.start_jigsaw_name {
        Some(name) => {
            let jigsaws = center_element.shuffled_jigsaws(
                generator,
                position,
                center_rotation,
                &mut ctx.random,
            );
            jigsaws.iter().find(|j| &j.name == name)?.pos
        }
        None => position,
    };
    let local_anchor = (
        anchored.0 - position.0,
        anchored.1 - position.1,
        anchored.2 - position.2,
    );
    let adjusted = (
        position.0 - local_anchor.0,
        position.1 - local_anchor.1,
        position.2 - local_anchor.2,
    );
    let mut center_bb = center_element.bounding_box(generator, adjusted, center_rotation);
    let mut center_piece = JigsawPiece {
        element: center_element.clone(),
        position: adjusted,
        ground_level_delta: center_element.ground_level_delta(),
        rotation: center_rotation,
        junctions: Vec::new(),
        liquid_settings: params.liquid_settings.clone(),
    };
    let center_x = (center_bb.max_x + center_bb.min_x) / 2;
    let center_z = (center_bb.max_z + center_bb.min_z) / 2;
    let bottom_y = match params.project_to_heightmap {
        None => adjusted.1,
        Some(map) => position.1 + generator.base_height(center_x, center_z, map),
    };
    let old_ground_y = center_bb.min_y + center_piece.ground_level_delta;
    let dy = bottom_y - old_ground_y;
    center_bb.move_by(0, dy, 0);
    center_piece.position.1 += dy;
    if (params.padding_bottom != 0 || params.padding_top != 0)
        && (center_bb.min_y < min_y + params.padding_bottom
            || center_bb.max_y > min_y + height - 1 - params.padding_top)
    {
        return None;
    }
    let center_y = bottom_y + local_anchor.1;
    let params = params.clone();
    Some(Stub {
        position: (center_x, center_y, center_z),
        build: Box::new(move |ctx, out| {
            let generator = ctx.generator;
            let mut placer = Placer {
                generator,
                max_depth: params.max_depth,
                aliases: &aliases,
                pieces: vec![(center_piece, center_bb)],
                queue: PriorityQueue::default(),
                use_hack: params.use_expansion_hack,
            };
            if params.max_depth > 0 {
                let h = params.max_horizontal;
                let region = Region {
                    outer: [
                        center_x - h,
                        (center_y - params.max_vertical).max(min_y + params.padding_bottom),
                        center_z - h,
                        center_x + h + 1,
                        (center_y + params.max_vertical + 1)
                            .min(min_y + height - params.padding_top),
                        center_z + h + 1,
                    ],
                    holes: vec![center_bb],
                };
                let shape: Shared = Rc::new(RefCell::new(Some(region)));
                placer.try_placing_children(0, &shape, 0, &mut ctx.random);
                while let Some(state) = placer.queue.next() {
                    placer.try_placing_children(
                        state.piece,
                        &state.free,
                        state.depth,
                        &mut ctx.random,
                    );
                }
                // В ванили части попадают в строитель только при `maxDepth > 0`.
                for (piece, bbox) in placer.pieces {
                    out.add(Piece {
                        kind: "jigsaw",
                        bbox,
                        orientation: None,
                        gen_depth: 0,
                        data: PieceData::Jigsaw(Box::new(piece)),
                    });
                }
            }
        }),
    })
}
