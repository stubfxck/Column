//! Шаблоны построек (`StructureTemplate`): загрузка NBT, поворот, процессоры и размещение.
//!
//! Зеркало (`Mirror`), пивот поворота и сущности пока не нужны фичам и не поддержаны:
//! они понадобятся постройкам.

use std::sync::Arc;

use serde_json::{Map, Value};

use super::FRandom;
use super::jset::Pos;
use super::level::Heightmap;
use super::level::{BlockData, FeatureLevel, flag};
use super::predicate::block_table;
use super::tree::Bounds;
use super::tree::shape::{update_from_neighbour_shapes, update_shape_at_edge};
use crate::blocks::StateId;
use crate::data::{DataDir, Result, full_id};
use crate::nbt::{self, Tag};
use crate::random::{LegacyRandom, PositionalRandom, Random, get_seed};
use crate::structure::bbox::Dir;

/// `Rotation`: порядок значений как у `Rotation.values()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    None,
    Clockwise90,
    Clockwise180,
    Counterclockwise90,
}

impl Rotation {
    pub const ALL: [Rotation; 4] = [
        Rotation::None,
        Rotation::Clockwise90,
        Rotation::Clockwise180,
        Rotation::Counterclockwise90,
    ];

    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "none" => Self::None,
            "clockwise_90" => Self::Clockwise90,
            "180" => Self::Clockwise180,
            "counterclockwise_90" => Self::Counterclockwise90,
            other => return Err(format!("поворот {other}")),
        })
    }

    /// `Rotation.getRandom`.
    pub fn random(random: &mut impl Random) -> Self {
        Self::ALL[random.next_int_bounded(4) as usize]
    }

    /// Число поворотов на 90° по часовой стрелке.
    pub fn steps(self) -> usize {
        match self {
            Self::None => 0,
            Self::Clockwise90 => 1,
            Self::Clockwise180 => 2,
            Self::Counterclockwise90 => 3,
        }
    }

    /// Поворот горизонтального вектора `(x, z)` (север — `(0, -1)`, восток — `(1, 0)`).
    pub fn rotate_xz(self, (x, z): (i32, i32)) -> (i32, i32) {
        match self {
            Self::None => (x, z),
            Self::Clockwise90 => (-z, x),
            Self::Clockwise180 => (-x, -z),
            Self::Counterclockwise90 => (z, -x),
        }
    }

    /// `StructureTemplate.transform` с пивотом в нуле и без зеркала.
    fn transform(self, p: Pos) -> Pos {
        let (x, z) = self.rotate_xz((p.0, p.2));
        (x, p.1, z)
    }
}

/// `Mirror`: порядок значений как у `Mirror.values()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirror {
    None,
    LeftRight,
    FrontBack,
}

impl Mirror {
    pub const ALL: [Mirror; 3] = [Mirror::None, Mirror::LeftRight, Mirror::FrontBack];
}

/// `StructureTemplate.transform(BlockPos, Mirror, Rotation, pivot)`.
pub fn transform_pos(pos: Pos, mirror: Mirror, rotation: Rotation, pivot: Pos) -> Pos {
    let (mut x, y, mut z) = pos;
    match mirror {
        Mirror::LeftRight => z = -z,
        Mirror::FrontBack => x = -x,
        Mirror::None => {}
    }
    let (px, pz) = (pivot.0, pivot.2);
    match rotation {
        Rotation::Counterclockwise90 => (px - pz + z, y, px + pz - x),
        Rotation::Clockwise90 => (px + pz - z, y, pz - px + x),
        Rotation::Clockwise180 => (px + px - x, y, pz + pz - z),
        Rotation::None => (x, y, z),
    }
}

/// `StructureTemplate.getZeroPositionWithTransform` с зеркалом.
pub fn zero_position_with_transform(
    zero: Pos,
    mirror: Mirror,
    rotation: Rotation,
    size_x: i32,
    size_z: i32,
) -> Pos {
    let (sx, sz) = (size_x - 1, size_z - 1);
    let mirror_dx = if mirror == Mirror::FrontBack { sx } else { 0 };
    let mirror_dz = if mirror == Mirror::LeftRight { sz } else { 0 };
    match rotation {
        Rotation::Counterclockwise90 => (zero.0 + mirror_dz, zero.1, zero.2 + sx - mirror_dx),
        Rotation::Clockwise90 => (zero.0 + sz - mirror_dz, zero.1, zero.2 + mirror_dx),
        Rotation::Clockwise180 => (zero.0 + sx - mirror_dx, zero.1, zero.2 + sz - mirror_dz),
        Rotation::None => (zero.0 + mirror_dx, zero.1, zero.2 + mirror_dz),
    }
}

const HORIZONTAL_NAMES: [&str; 4] = ["north", "east", "south", "west"];

fn rotate_name(name: &str, rotation: Rotation) -> &str {
    match HORIZONTAL_NAMES.iter().position(|n| *n == name) {
        Some(i) => HORIZONTAL_NAMES[(i + rotation.steps()) % 4],
        None => name,
    }
}

/// `BlockState.rotate(rotation)`: поворот свойств направления, оси, вращения и соединений.
pub fn rotate_state(data: &BlockData, state: StateId, rotation: Rotation) -> StateId {
    if rotation == Rotation::None {
        return state;
    }
    let reg = &data.reg;
    let info = reg.block_of(state);
    let has = |name: &str| info.properties.iter().any(|p| p.name == name);
    let mut out = state;
    let steps = rotation.steps();
    if has("facing")
        && let Some(v) = reg.property(state, "facing")
    {
        out = reg
            .with_property(out, "facing", rotate_name(v, rotation))
            .unwrap_or(out);
    }
    if has("axis")
        && steps != 2
        && let Some(v) = reg.property(state, "axis")
    {
        let swapped = match v {
            "x" => "z",
            "z" => "x",
            other => other,
        };
        out = reg.with_property(out, "axis", swapped).unwrap_or(out);
    }
    if has("rotation")
        && let Some(v) = reg
            .property(state, "rotation")
            .and_then(|v| v.parse::<usize>().ok())
    {
        let r = ((v + steps * 4) % 16).to_string();
        out = reg.with_property(out, "rotation", &r).unwrap_or(out);
    }
    if HORIZONTAL_NAMES.iter().all(|n| has(n)) {
        // Содержимое стороны `d` переезжает на `rotate(d)`.
        let old: Vec<String> = HORIZONTAL_NAMES
            .iter()
            .map(|n| reg.property(state, n).unwrap_or("").to_string())
            .collect();
        for (i, name) in HORIZONTAL_NAMES.iter().enumerate() {
            let from = (i + 4 - steps) % 4;
            out = reg.with_property(out, name, &old[from]).unwrap_or(out);
        }
    }
    if has("shape")
        && let Some(v) = reg.property(state, "shape")
        && let Some(r) = rotate_rail_shape(v, rotation)
    {
        out = reg.with_property(out, "shape", r).unwrap_or(out);
    }
    out
}

/// `RailShape` после поворота (`None` — у блока не рельсовая форма).
fn rotate_rail_shape(shape: &str, rotation: Rotation) -> Option<&'static str> {
    const CYCLE: [&str; 4] = ["north", "east", "south", "west"];
    let (a, b) = match shape {
        "north_south" => {
            return Some(if rotation.steps() % 2 == 1 {
                "east_west"
            } else {
                "north_south"
            });
        }
        "east_west" => {
            return Some(if rotation.steps() % 2 == 1 {
                "north_south"
            } else {
                "east_west"
            });
        }
        other => {
            if let Some(dir) = other.strip_prefix("ascending_") {
                let i = CYCLE.iter().position(|n| *n == dir)?;
                return Some(match CYCLE[(i + rotation.steps()) % 4] {
                    "north" => "ascending_north",
                    "east" => "ascending_east",
                    "south" => "ascending_south",
                    _ => "ascending_west",
                });
            }
            let (a, b) = other.split_once('_')?;
            (a.to_string(), b.to_string())
        }
    };
    let ia = CYCLE.iter().position(|n| *n == a)?;
    let ib = CYCLE.iter().position(|n| *n == b)?;
    let (na, nb) = (
        CYCLE[(ia + rotation.steps()) % 4],
        CYCLE[(ib + rotation.steps()) % 4],
    );
    // Углы пишутся в каноническом порядке: север/юг, затем восток/запад.
    let (ns, ew) = if na == "north" || na == "south" {
        (na, nb)
    } else {
        (nb, na)
    };
    Some(match (ns, ew) {
        ("south", "east") => "south_east",
        ("south", "west") => "south_west",
        ("north", "west") => "north_west",
        _ => "north_east",
    })
}

/// Блок шаблона: позиция, состояние и признак данных блока-сущности.
#[derive(Debug, Clone)]
pub struct BlockInfo {
    pub pos: Pos,
    pub state: StateId,
    pub nbt: Option<Arc<Tag>>,
}

/// Шаблон постройки: размер и палитры блоков в порядке `StructureTemplate.buildInfoList`.
#[derive(Debug)]
pub struct Template {
    size: Pos,
    palettes: Vec<Vec<BlockInfo>>,
    /// Блоки-пазлы каждой палитры (`Palette.jigsaws`) в порядке палитры.
    jigsaws: Vec<Vec<JigsawBlock>>,
    has_entities: bool,
}

/// `StructureTemplate.JigsawBlockInfo`: позиция, ориентация и данные блока-пазла.
#[derive(Debug, Clone)]
pub struct JigsawBlock {
    pub pos: Pos,
    pub front: Dir,
    pub top: Dir,
    pub rollable: bool,
    pub name: String,
    pub pool: String,
    pub target: String,
    pub placement_priority: i32,
    pub selection_priority: i32,
}

impl JigsawBlock {
    /// Пазл `FeaturePoolElement`: вниз/юг, пустые имена.
    pub fn feature_default(pos: Pos) -> Self {
        Self {
            pos,
            front: Dir::Down,
            top: Dir::South,
            rollable: true,
            // `FeaturePoolElement.DEFAULT_JIGSAW_NAME`.
            name: "minecraft:bottom".into(),
            pool: "minecraft:empty".into(),
            target: "minecraft:empty".into(),
            placement_priority: 0,
            selection_priority: 0,
        }
    }
}

/// Поворот направления вокруг вертикали на `steps` четвертей по часовой стрелке.
pub fn rotate_dir(d: Dir, rotation: Rotation) -> Dir {
    (0..rotation.steps()).fold(d, |d, _| d.clockwise())
}

fn jigsaw_id(tag: &Tag, key: &str) -> String {
    tag.get(key)
        .and_then(Tag::as_str)
        .map_or_else(|| "minecraft:empty".to_string(), full_id)
}

fn dir_from_name(name: &str) -> Result<Dir> {
    Dir::ALL
        .into_iter()
        .find(|d| d.name() == name)
        .ok_or_else(|| format!("направление {name}"))
}

fn tag_int(t: &Tag, at: usize) -> Result<i32> {
    t.as_list()
        .and_then(|l| l.get(at))
        .and_then(Tag::as_int)
        .ok_or_else(|| "шаблон: ожидалось целое".to_string())
}

fn state_json(entry: &Tag) -> Result<Value> {
    let name = entry
        .get("Name")
        .and_then(Tag::as_str)
        .ok_or("палитра: нет Name")?;
    let mut json = Map::new();
    json.insert("Name".into(), Value::String(name.to_string()));
    if let Some(Tag::Compound(props)) = entry.get("Properties") {
        let mut map = Map::new();
        for (k, v) in props {
            let v = v.as_str().ok_or("палитра: свойство не строка")?;
            map.insert(k.clone(), Value::String(v.to_string()));
        }
        json.insert("Properties".into(), Value::Object(map));
    }
    Ok(Value::Object(json))
}

impl Template {
    /// Пустой шаблон: так ванильный `getOrCreate` отвечает на отсутствующий файл.
    pub fn empty() -> Self {
        Self {
            size: (0, 0, 0),
            palettes: Vec::new(),
            jigsaws: Vec::new(),
            has_entities: false,
        }
    }

    /// Все состояния блоков шаблона (по всем палитрам).
    pub fn states(&self) -> impl Iterator<Item = u16> + '_ {
        self.palettes.iter().flatten().map(|b| b.state)
    }

    /// Шаблон по идентификатору (`data/<ns>/structure/<путь>.nbt`).
    pub fn load(data: &DataDir, blocks: &BlockData, id: &str) -> Result<Arc<Self>> {
        let bytes = data.structure(id)?;
        let root = nbt::parse_gzip(&bytes).map_err(|e| format!("{id}: {e}"))?;
        Self::from_tag(blocks, &root)
            .map(Arc::new)
            .map_err(|e| format!("{id}: {e}"))
    }

    /// `StructureTemplate.load`.
    pub fn from_tag(data: &BlockData, root: &Tag) -> Result<Self> {
        let size_tag = root.get("size").ok_or("нет size")?;
        let size = (
            tag_int(size_tag, 0)?,
            tag_int(size_tag, 1)?,
            tag_int(size_tag, 2)?,
        );
        let blocks = root
            .get("blocks")
            .and_then(Tag::as_list)
            .ok_or("нет blocks")?;
        let mut palettes = Vec::new();
        let mut jigsaws = Vec::new();
        match root.get("palettes").and_then(Tag::as_list) {
            Some(lists) => {
                for p in lists {
                    let list = p.as_list().ok_or("palettes")?;
                    palettes.push(Self::load_palette(data, list, blocks)?);
                    jigsaws.push(Self::load_jigsaws(data, list, blocks)?);
                }
            }
            None => {
                let p = root
                    .get("palette")
                    .and_then(Tag::as_list)
                    .ok_or("нет palette")?;
                palettes.push(Self::load_palette(data, p, blocks)?);
                jigsaws.push(Self::load_jigsaws(data, p, blocks)?);
            }
        }
        let has_entities = root
            .get("entities")
            .and_then(Tag::as_list)
            .is_some_and(|l| !l.is_empty());
        Ok(Self {
            size,
            palettes,
            jigsaws,
            has_entities,
        })
    }

    /// Блоки `minecraft:jigsaw` палитры в её порядке (по y, x, z — как `buildInfoList`).
    fn load_jigsaws(data: &BlockData, palette: &[Tag], blocks: &[Tag]) -> Result<Vec<JigsawBlock>> {
        let mut out = Vec::new();
        let states = palette
            .iter()
            .map(|e| data.state_json(&state_json(e)?))
            .collect::<Result<Vec<_>>>()?;
        for b in blocks {
            let index = b.get("state").and_then(Tag::as_int).unwrap_or(0);
            let Some(state) = usize::try_from(index)
                .ok()
                .and_then(|i| states.get(i).copied())
            else {
                continue;
            };
            if data.reg.name(state) != "minecraft:jigsaw" {
                continue;
            }
            let pos_tag = b.get("pos").ok_or("блок без pos")?;
            let pos = (
                tag_int(pos_tag, 0)?,
                tag_int(pos_tag, 1)?,
                tag_int(pos_tag, 2)?,
            );
            let nbt = b.get("nbt").ok_or("пазл без nbt")?;
            let orientation = data
                .reg
                .property(state, "orientation")
                .ok_or("пазл без orientation")?;
            let (front, top) = orientation.split_once('_').ok_or("orientation")?;
            let (front, top) = (dir_from_name(front)?, dir_from_name(top)?);
            let rollable = match nbt.get("joint").and_then(Tag::as_str) {
                Some("rollable") => true,
                Some("aligned") => false,
                _ => !matches!(front, Dir::North | Dir::South | Dir::West | Dir::East),
            };
            out.push(JigsawBlock {
                pos,
                front,
                top,
                rollable,
                name: jigsaw_id(nbt, "name"),
                pool: jigsaw_id(nbt, "pool"),
                target: jigsaw_id(nbt, "target"),
                placement_priority: nbt
                    .get("placement_priority")
                    .and_then(Tag::as_int)
                    .unwrap_or(0),
                selection_priority: nbt
                    .get("selection_priority")
                    .and_then(Tag::as_int)
                    .unwrap_or(0),
            });
        }
        out.sort_by_key(|j| (j.pos.1, j.pos.0, j.pos.2));
        Ok(out)
    }

    /// `getJigsaws(position, rotation)`: палитра выбирается по позиции, как в ванили.
    pub fn jigsaws(&self, position: Pos, rotation: Rotation) -> Vec<JigsawBlock> {
        if self.jigsaws.is_empty() {
            return Vec::new();
        }
        let mut random = LegacyRandom::new(get_seed(position.0, position.1, position.2));
        let palette = random.next_int_bounded(self.jigsaws.len() as i32) as usize;
        self.jigsaws[palette]
            .iter()
            .map(|j| {
                let p = transform_pos(j.pos, Mirror::None, rotation, (0, 0, 0));
                JigsawBlock {
                    pos: (p.0 + position.0, p.1 + position.1, p.2 + position.2),
                    front: rotate_dir(j.front, rotation),
                    top: rotate_dir(j.top, rotation),
                    ..j.clone()
                }
            })
            .collect()
    }

    fn load_palette(data: &BlockData, palette: &[Tag], blocks: &[Tag]) -> Result<Vec<BlockInfo>> {
        let states = palette
            .iter()
            .map(|e| data.state_json(&state_json(e)?))
            .collect::<Result<Vec<_>>>()?;
        let (mut full, mut other, mut entities) = (Vec::new(), Vec::new(), Vec::new());
        for b in blocks {
            let pos_tag = b.get("pos").ok_or("блок без pos")?;
            let pos = (
                tag_int(pos_tag, 0)?,
                tag_int(pos_tag, 1)?,
                tag_int(pos_tag, 2)?,
            );
            let index = b.get("state").and_then(Tag::as_int).unwrap_or(0);
            // Неизвестный индекс даёт воздух (`SimplePalette.stateFor`).
            let state = usize::try_from(index)
                .ok()
                .and_then(|i| states.get(i).copied())
                .unwrap_or(data.air);
            let info = BlockInfo {
                pos,
                state,
                nbt: b.get("nbt").map(|n| Arc::new(n.clone())),
            };
            if info.nbt.is_some() {
                entities.push(info);
            } else if data.has(state, flag::FULL_COLLISION) {
                full.push(info);
            } else {
                other.push(info);
            }
        }
        let key = |b: &BlockInfo| (b.pos.1, b.pos.0, b.pos.2);
        full.sort_by_key(key);
        other.sort_by_key(key);
        entities.sort_by_key(key);
        full.extend(other);
        full.extend(entities);
        Ok(full)
    }

    pub fn size(&self) -> Pos {
        self.size
    }

    /// `StructureTemplate.getSize(rotation)`.
    pub fn size_rotated(&self, rotation: Rotation) -> Pos {
        match rotation {
            Rotation::Clockwise90 | Rotation::Counterclockwise90 => {
                (self.size.2, self.size.1, self.size.0)
            }
            _ => self.size,
        }
    }

    /// `getZeroPositionWithTransform` без зеркала.
    pub fn zero_position_with_transform(&self, zero: Pos, rotation: Rotation) -> Pos {
        let (sx, sz) = (self.size.0 - 1, self.size.2 - 1);
        match rotation {
            Rotation::None => zero,
            Rotation::Counterclockwise90 => (zero.0, zero.1, zero.2 + sx),
            Rotation::Clockwise90 => (zero.0 + sz, zero.1, zero.2),
            Rotation::Clockwise180 => (zero.0 + sx, zero.1, zero.2 + sz),
        }
    }

    /// `getBoundingBox(position, rotation, pivot, mirror)`.
    pub fn bounding_box_with(
        &self,
        position: Pos,
        rotation: Rotation,
        pivot: Pos,
        mirror: Mirror,
    ) -> Bounds {
        let a = transform_pos((0, 0, 0), mirror, rotation, pivot);
        let b = transform_pos(
            (self.size.0 - 1, self.size.1 - 1, self.size.2 - 1),
            mirror,
            rotation,
            pivot,
        );
        Bounds {
            min: (
                a.0.min(b.0) + position.0,
                a.1.min(b.1) + position.1,
                a.2.min(b.2) + position.2,
            ),
            max: (
                a.0.max(b.0) + position.0,
                a.1.max(b.1) + position.1,
                a.2.max(b.2) + position.2,
            ),
        }
    }

    /// `getBoundingBox(position, rotation, ZERO, NONE)`.
    pub fn bounding_box(&self, position: Pos, rotation: Rotation) -> Bounds {
        let a = rotation.transform((0, 0, 0));
        let b = rotation.transform((self.size.0 - 1, self.size.1 - 1, self.size.2 - 1));
        Bounds {
            min: (
                a.0.min(b.0) + position.0,
                a.1.min(b.1) + position.1,
                a.2.min(b.2) + position.2,
            ),
            max: (
                a.0.max(b.0) + position.0,
                a.1.max(b.1) + position.1,
                a.2.max(b.2) + position.2,
            ),
        }
    }
}

// ─────────────────────────────── процессоры ───────────────────────────────

/// `RuleTest`: условие на состояние блока.
#[derive(Debug, Clone)]
enum RuleTest {
    AlwaysTrue,
    BlockMatch(u32),
    StateMatch(StateId),
    TagMatch(Arc<Vec<bool>>),
    RandomBlockMatch(u32, f32),
    RandomStateMatch(StateId, f32),
}

impl RuleTest {
    fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        let kind = v
            .get("predicate_type")
            .and_then(Value::as_str)
            .map(full_id)
            .ok_or("правило без predicate_type")?;
        let block = |v: &Value| -> Result<u32> {
            let name = v.get("block").and_then(Value::as_str).ok_or("нет block")?;
            data.reg
                .block_index(name)
                .ok_or_else(|| format!("неизвестный блок {name}"))
        };
        let probability = |v: &Value| -> Result<f32> {
            Ok(v.get("probability")
                .and_then(Value::as_f64)
                .ok_or("нет probability")? as f32)
        };
        Ok(match kind.as_str() {
            "minecraft:always_true" => Self::AlwaysTrue,
            "minecraft:block_match" => Self::BlockMatch(block(v)?),
            "minecraft:blockstate_match" => {
                Self::StateMatch(data.state_json(v.get("block_state").ok_or("нет block_state")?)?)
            }
            "minecraft:tag_match" => {
                Self::TagMatch(data.tag(v.get("tag").and_then(Value::as_str).ok_or("нет tag")?)?)
            }
            "minecraft:random_block_match" => Self::RandomBlockMatch(block(v)?, probability(v)?),
            "minecraft:random_blockstate_match" => Self::RandomStateMatch(
                data.state_json(v.get("block_state").ok_or("нет block_state")?)?,
                probability(v)?,
            ),
            other => return Err(format!("условие {other} не поддержано")),
        })
    }

    fn test(&self, data: &BlockData, state: StateId, random: &mut LegacyRandom) -> bool {
        match self {
            Self::AlwaysTrue => true,
            Self::BlockMatch(b) => data.reg.block_index_of(state) == *b,
            Self::StateMatch(s) => state == *s,
            Self::TagMatch(t) => t[state as usize],
            Self::RandomBlockMatch(b, p) => {
                data.reg.block_index_of(state) == *b && random.next_float() < *p
            }
            Self::RandomStateMatch(s, p) => state == *s && random.next_float() < *p,
        }
    }
}

/// `PosRuleTest`: условие на положение блока.
#[derive(Debug, Clone)]
enum PosTest {
    AlwaysTrue,
    /// `AxisAlignedLinearPosTest`: вероятность линейно растёт с расстоянием вдоль оси.
    AxisAlignedLinear {
        min_chance: f32,
        max_chance: f32,
        min_dist: i32,
        max_dist: i32,
        axis: usize,
    },
}

impl PosTest {
    fn parse(v: Option<&Value>) -> Result<Self> {
        let Some(v) = v else {
            return Ok(Self::AlwaysTrue);
        };
        let kind = v
            .get("predicate_type")
            .and_then(Value::as_str)
            .map(full_id)
            .ok_or("условие положения без predicate_type")?;
        Ok(match kind.as_str() {
            "minecraft:always_true" => Self::AlwaysTrue,
            "minecraft:axis_aligned_linear_pos" => {
                let f = |name: &str| v.get(name).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let i = |name: &str| v.get(name).and_then(Value::as_i64).unwrap_or(0) as i32;
                let axis = match v.get("axis").and_then(Value::as_str).unwrap_or("y") {
                    "x" => 0,
                    "y" => 1,
                    _ => 2,
                };
                if i("min_dist") >= i("max_dist") {
                    return Err("axis_aligned_linear_pos: неверный диапазон".into());
                }
                Self::AxisAlignedLinear {
                    min_chance: f("min_chance"),
                    max_chance: f("max_chance"),
                    min_dist: i("min_dist"),
                    max_dist: i("max_dist"),
                    axis,
                }
            }
            other => return Err(format!("условие положения {other} не поддержано")),
        })
    }

    fn test(&self, world: Pos, reference: Pos, random: &mut LegacyRandom) -> bool {
        match self {
            Self::AlwaysTrue => true,
            Self::AxisAlignedLinear {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
                axis,
            } => {
                let d = [
                    world.0 - reference.0,
                    world.1 - reference.1,
                    world.2 - reference.2,
                ];
                let dist = d[*axis].abs() as f32 as i32;
                let rnd = random.next_float();
                // `Mth.clampedLerp(Mth.inverseLerp(dist, min, max), minChance, maxChance)`.
                let t = (dist as f32 - *min_dist as f32) / (*max_dist as f32 - *min_dist as f32);
                let chance = if t < 0.0 {
                    *min_chance
                } else if t > 1.0 {
                    *max_chance
                } else {
                    *min_chance + t * (*max_chance - *min_chance)
                };
                rnd <= chance
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rule {
    input: RuleTest,
    location: RuleTest,
    position: PosTest,
    output: StateId,
    /// `AppendLoot`: таблица добычи, дописываемая в данные блока-сущности.
    append_loot: Option<String>,
}

/// Процессор блоков шаблона (`StructureProcessor`).
#[derive(Debug, Clone)]
pub enum Processor {
    BlockRot {
        rottable: Option<Arc<Vec<bool>>>,
        integrity: f32,
    },
    Protected(Arc<Vec<bool>>),
    Rule(Vec<Rule>),
    /// `BlockIgnoreProcessor`: перечисленные блоки не ставятся.
    BlockIgnore(Arc<Vec<bool>>),
    /// `JigsawReplacementProcessor`: блок-пазл заменяется на `final_state`.
    JigsawReplacement,
    /// `GravityProcessor`: блок опускается на карту высот.
    Gravity {
        heightmap: Heightmap,
        offset: i32,
    },
    /// `CappedProcessor`: делегат применяется не более чем к `limit` случайным блокам шаблона.
    Capped {
        delegate: Box<Processor>,
        limit: i32,
    },
    /// `BlockAgeProcessor`: каменные кирпичи стареют (трещины, мох, плиты).
    BlockAge {
        mossiness: f32,
        stairs: Arc<Vec<bool>>,
        slabs: Arc<Vec<bool>>,
        walls: Arc<Vec<bool>>,
    },
    /// `LavaSubmergedBlockProcessor`: неполные блоки в лаве заменяются лавой.
    LavaSubmerged,
    /// `BlackstoneReplaceProcessor`.
    BlackstoneReplace,
}

/// Данные одного вызова процессора: положение шаблона, опорная точка и точка в шаблоне.
pub struct ProcCtx {
    pub position: Pos,
    pub reference: Pos,
    pub template_pos: Pos,
}

/// `StructureTemplate.StructureBlockInfo` с данными блока-сущности.
pub type Nbt = Option<Arc<Tag>>;

impl Processor {
    fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        let kind = v
            .get("processor_type")
            .and_then(Value::as_str)
            .map(full_id)
            .ok_or("процессор без processor_type")?;
        Ok(match kind.as_str() {
            "minecraft:block_rot" => Self::BlockRot {
                rottable: match v.get("rottable_blocks") {
                    Some(t) => Some(block_table(data, t)?),
                    None => None,
                },
                integrity: v
                    .get("integrity")
                    .and_then(Value::as_f64)
                    .ok_or("нет integrity")? as f32,
            },
            "minecraft:protected_blocks" => {
                Self::Protected(block_table(data, v.get("value").ok_or("нет value")?)?)
            }
            "minecraft:rule" => {
                let mut rules = Vec::new();
                for r in v
                    .get("rules")
                    .and_then(Value::as_array)
                    .ok_or("нет rules")?
                {
                    let mut append_loot = None;
                    if let Some(m) = r.get("block_entity_modifier") {
                        match m
                            .get("type")
                            .and_then(Value::as_str)
                            .map(full_id)
                            .as_deref()
                        {
                            Some("minecraft:passthrough") => {}
                            Some("minecraft:append_loot") => {
                                append_loot = Some(
                                    m.get("loot_table")
                                        .and_then(Value::as_str)
                                        .map(full_id)
                                        .ok_or("append_loot без loot_table")?,
                                );
                            }
                            _ => return Err("block_entity_modifier не поддержан".into()),
                        }
                    }
                    rules.push(Rule {
                        append_loot,
                        input: RuleTest::parse(data, r.get("input_predicate").ok_or("input")?)?,
                        location: RuleTest::parse(
                            data,
                            r.get("location_predicate").ok_or("location")?,
                        )?,
                        position: PosTest::parse(r.get("position_predicate"))?,
                        output: data.state_json(r.get("output_state").ok_or("output_state")?)?,
                    });
                }
                Self::Rule(rules)
            }
            "minecraft:capped" => Self::Capped {
                delegate: Box::new(Self::parse(data, v.get("delegate").ok_or("нет delegate")?)?),
                limit: v
                    .get("limit")
                    .and_then(Value::as_i64)
                    .ok_or("limit должен быть константой")? as i32,
            },
            other => return Err(format!("процессор {other} не поддержан")),
        })
    }

    /// `GravityProcessor(heightmap, offset)`.
    pub fn gravity(heightmap: Heightmap, offset: i32) -> Self {
        Self::Gravity { heightmap, offset }
    }

    /// `JigsawReplacementProcessor`.
    pub fn jigsaw_replacement() -> Self {
        Self::JigsawReplacement
    }

    /// Процессоры `RuinedPortalPiece.makeSettings` (без игнорирования блоков).
    pub fn ruined_portal(
        data: &BlockData,
        on_ocean_floor: bool,
        cold: bool,
        mossiness: f32,
        blackstone: bool,
    ) -> Result<Vec<Self>> {
        let state = |name: &str| {
            data.reg
                .default_state(name)
                .ok_or_else(|| format!("нет блока {name}"))
        };
        let block = |name: &str| {
            data.reg
                .block_index(name)
                .ok_or_else(|| format!("нет блока {name}"))
        };
        let rule = |input: RuleTest, output: StateId| Rule {
            input,
            location: RuleTest::AlwaysTrue,
            position: PosTest::AlwaysTrue,
            output,
            append_loot: None,
        };
        let mut rules = vec![
            rule(
                RuleTest::RandomBlockMatch(block("minecraft:gold_block")?, 0.3),
                state("minecraft:air")?,
            ),
            if on_ocean_floor {
                rule(
                    RuleTest::BlockMatch(block("minecraft:lava")?),
                    state("minecraft:magma_block")?,
                )
            } else if cold {
                rule(
                    RuleTest::BlockMatch(block("minecraft:lava")?),
                    state("minecraft:netherrack")?,
                )
            } else {
                rule(
                    RuleTest::RandomBlockMatch(block("minecraft:lava")?, 0.2),
                    state("minecraft:magma_block")?,
                )
            },
        ];
        if !cold {
            rules.push(rule(
                RuleTest::RandomBlockMatch(block("minecraft:netherrack")?, 0.07),
                state("minecraft:magma_block")?,
            ));
        }
        let mut list = vec![
            Self::Rule(rules),
            Self::BlockAge {
                mossiness,
                stairs: data.tag("minecraft:stairs")?,
                slabs: data.tag("minecraft:slabs")?,
                walls: data.tag("minecraft:walls")?,
            },
            Self::Protected(data.tag("minecraft:features_cannot_replace")?),
            Self::LavaSubmerged,
        ];
        if blackstone {
            list.push(Self::BlackstoneReplace);
        }
        Ok(list)
    }

    /// `BlockRotProcessor(integrity)` для всех блоков.
    pub fn block_rot(integrity: f32) -> Self {
        Self::BlockRot {
            rottable: None,
            integrity,
        }
    }

    /// `OceanRuinPieces.archyRuleProcessor`: до пяти блоков `candidate` становятся `replacement`
    /// с таблицей добычи археологии.
    pub fn archaeology(
        data: &BlockData,
        candidate: &str,
        replacement: &str,
        loot_table: &str,
    ) -> Result<Self> {
        let block = data
            .reg
            .block_index(candidate)
            .ok_or_else(|| format!("нет блока {candidate}"))?;
        let output = data
            .reg
            .default_state(replacement)
            .ok_or_else(|| format!("нет блока {replacement}"))?;
        Ok(Self::Capped {
            delegate: Box::new(Self::Rule(vec![Rule {
                input: RuleTest::BlockMatch(block),
                location: RuleTest::AlwaysTrue,
                position: PosTest::AlwaysTrue,
                output,
                append_loot: Some(loot_table.to_string()),
            }])),
            limit: 5,
        })
    }

    /// `BlockIgnoreProcessor` по именам блоков.
    pub fn block_ignore(data: &BlockData, names: &[&str]) -> Result<Self> {
        let list = Value::Array(names.iter().map(|n| Value::String(n.to_string())).collect());
        Ok(Self::BlockIgnore(block_table(data, &list)?))
    }

    /// `evaluatesEntirePieceState`: процессору нужен весь шаблон, а не только текущий чанк.
    fn evaluates_entire_piece(&self) -> bool {
        matches!(self, Self::Capped { .. })
    }

    /// `CappedProcessor.finalizeProcessing`.
    fn finalize(
        &self,
        level: &mut FeatureLevel,
        ctx: &ProcCtx,
        originals: &[&BlockInfo],
        mut processed: Vec<BlockInfo>,
        shared: &mut Option<&mut FRandom>,
    ) -> Vec<BlockInfo> {
        let Self::Capped { delegate, limit } = self else {
            return processed;
        };
        if *limit == 0 || processed.is_empty() || originals.len() != processed.len() {
            return processed;
        }
        let mut random = LegacyRandom::new(level.seed).fork_positional().at(
            ctx.position.0,
            ctx.position.1,
            ctx.position.2,
        );
        let max = (*limit).min(processed.len() as i32);
        if max < 1 {
            return processed;
        }
        let mut indices: Vec<usize> = (0..processed.len()).collect();
        for i in (2..=indices.len()).rev() {
            let swap = random.next_int_bounded(i as i32) as usize;
            indices.swap(i - 1, swap);
        }
        let mut replaced = 0;
        for index in indices {
            if replaced >= max {
                break;
            }
            let item_ctx = ProcCtx {
                position: ctx.position,
                reference: ctx.reference,
                template_pos: originals[index].pos,
            };
            let current = processed[index].clone();
            if let Some(altered) = delegate.process(level, &item_ctx, shared, current.clone()) {
                let same = altered.pos == current.pos
                    && altered.state == current.state
                    && match (&altered.nbt, &current.nbt) {
                        (None, None) => true,
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                        _ => false,
                    };
                if !same {
                    replaced += 1;
                    processed[index] = altered;
                }
            }
        }
        processed
    }

    /// `StructureProcessor.processBlock`: `None` — блок отбрасывается. `shared` — ГСЧ настроек
    /// (`StructurePlaceSettings.setRandom`), если он задан; иначе случайность позиционная.
    fn process(
        &self,
        level: &mut FeatureLevel,
        ctx: &ProcCtx,
        shared: &mut Option<&mut FRandom>,
        mut info: BlockInfo,
    ) -> Option<BlockInfo> {
        match self {
            Self::BlockRot {
                rottable,
                integrity,
            } => {
                let applies = rottable.as_ref().is_none_or(|t| t[info.state as usize]);
                if !applies {
                    return Some(info);
                }
                // ГСЧ расходуется только для подходящих блоков.
                let roll = match shared {
                    Some(r) => r.next_float(),
                    None => {
                        LegacyRandom::new(get_seed(info.pos.0, info.pos.1, info.pos.2)).next_float()
                    }
                };
                if roll > *integrity { None } else { Some(info) }
            }
            Self::Protected(cannot_replace) => {
                let at = level.get(info.pos.0, info.pos.1, info.pos.2);
                (!cannot_replace[at as usize]).then_some(info)
            }
            Self::Rule(rules) => {
                let mut rule_random =
                    LegacyRandom::new(get_seed(info.pos.0, info.pos.1, info.pos.2));
                for rule in rules {
                    if rule.input.test(level.data, info.state, &mut rule_random)
                        && rule.location.test(
                            level.data,
                            level.get(info.pos.0, info.pos.1, info.pos.2),
                            &mut rule_random,
                        )
                        && rule
                            .position
                            .test(info.pos, ctx.reference, &mut rule_random)
                    {
                        info.state = rule.output;
                        if let Some(table) = &rule.append_loot {
                            // `AppendLoot.apply`: копия данных блока-сущности + таблица и зерно.
                            let mut entries = match info.nbt.as_deref() {
                                Some(Tag::Compound(e)) => e.clone(),
                                _ => Vec::new(),
                            };
                            entries.retain(|(k, _)| k != "LootTable" && k != "LootTableSeed");
                            entries.push(("LootTable".into(), Tag::String(table.clone())));
                            entries
                                .push(("LootTableSeed".into(), Tag::Long(rule_random.next_long())));
                            info.nbt = Some(Arc::new(Tag::Compound(entries)));
                        }
                        return Some(info);
                    }
                }
                Some(info)
            }
            Self::BlockIgnore(table) => (!table[info.state as usize]).then_some(info),
            // Сам по себе ничего не меняет: работает на завершающем проходе.
            Self::Capped { .. } => Some(info),
            Self::JigsawReplacement => {
                let data = level.data;
                if data.reg.name(info.state) != "minecraft:jigsaw" {
                    return Some(info);
                }
                let Some(nbt) = &info.nbt else {
                    return Some(info);
                };
                let text = nbt
                    .get("final_state")
                    .and_then(Tag::as_str)
                    .unwrap_or("minecraft:air");
                let state = data.reg.parse_state(text).ok()?;
                if data.reg.name(state) == "minecraft:structure_void" {
                    return None;
                }
                Some(BlockInfo {
                    pos: info.pos,
                    state,
                    nbt: None,
                })
            }
            Self::BlockAge {
                mossiness,
                stairs,
                slabs,
                walls,
            } => {
                let data = level.data;
                let mut random = LegacyRandom::new(get_seed(info.pos.0, info.pos.1, info.pos.2));
                let name = data.reg.name(info.state);
                let s = info.state as usize;
                let new_state = if matches!(
                    name,
                    "minecraft:stone_bricks"
                        | "minecraft:stone"
                        | "minecraft:chiseled_stone_bricks"
                ) {
                    age_full_stone(data, &mut random, *mossiness)
                } else if stairs[s] {
                    age_stairs(data, info.state, &mut random, *mossiness)
                } else if slabs[s] {
                    (random.next_float() < *mossiness).then(|| {
                        with_properties_of(data, "minecraft:mossy_stone_brick_slab", info.state)
                    })
                } else if walls[s] {
                    (random.next_float() < *mossiness).then(|| {
                        with_properties_of(data, "minecraft:mossy_stone_brick_wall", info.state)
                    })
                } else if name == "minecraft:obsidian" {
                    (random.next_float() < 0.15)
                        .then(|| data.reg.default_state("minecraft:crying_obsidian").unwrap())
                } else {
                    None
                };
                if let Some(state) = new_state {
                    info.state = state;
                }
                Some(info)
            }
            Self::LavaSubmerged => {
                let data = level.data;
                let here = level.get(info.pos.0, info.pos.1, info.pos.2);
                if data.reg.name(here) == "minecraft:lava"
                    && !data.has(info.state, flag::FULL_COLLISION)
                {
                    info.state = data.reg.default_state("minecraft:lava").unwrap();
                }
                Some(info)
            }
            Self::BlackstoneReplace => {
                let data = level.data;
                let target = match data.reg.name(info.state) {
                    "minecraft:cobblestone" | "minecraft:mossy_cobblestone" => "blackstone",
                    "minecraft:stone" | "minecraft:smooth_stone_slab" | "minecraft:stone_slab" => {
                        if data.reg.name(info.state).ends_with("slab") {
                            "polished_blackstone_slab"
                        } else {
                            "polished_blackstone"
                        }
                    }
                    "minecraft:stone_bricks" | "minecraft:mossy_stone_bricks" => {
                        "polished_blackstone_bricks"
                    }
                    "minecraft:cobblestone_stairs" | "minecraft:mossy_cobblestone_stairs" => {
                        "blackstone_stairs"
                    }
                    "minecraft:stone_stairs" => "polished_blackstone_stairs",
                    "minecraft:stone_brick_stairs" | "minecraft:mossy_stone_brick_stairs" => {
                        "polished_blackstone_brick_stairs"
                    }
                    "minecraft:cobblestone_slab" | "minecraft:mossy_cobblestone_slab" => {
                        "blackstone_slab"
                    }
                    "minecraft:stone_brick_slab" | "minecraft:mossy_stone_brick_slab" => {
                        "polished_blackstone_brick_slab"
                    }
                    "minecraft:stone_brick_wall" | "minecraft:mossy_stone_brick_wall" => {
                        "polished_blackstone_brick_wall"
                    }
                    "minecraft:cobblestone_wall" | "minecraft:mossy_cobblestone_wall" => {
                        "blackstone_wall"
                    }
                    "minecraft:chiseled_stone_bricks" => "chiseled_polished_blackstone",
                    "minecraft:cracked_stone_bricks" => "cracked_polished_blackstone_bricks",
                    "minecraft:iron_bars" => "iron_chain",
                    _ => return Some(info),
                };
                let mut new_state = data
                    .reg
                    .default_state(&format!("minecraft:{target}"))
                    .unwrap_or_else(|| panic!("нет блока {target}"));
                for prop in ["facing", "half", "type"] {
                    if let Some(v) = data.reg.property(info.state, prop) {
                        new_state = data
                            .reg
                            .with_property(new_state, prop, v)
                            .unwrap_or(new_state);
                    }
                }
                info.state = new_state;
                Some(info)
            }
            Self::Gravity { heightmap, offset } => {
                let height = level.height(*heightmap, info.pos.0, info.pos.2) + offset;
                info.pos = (info.pos.0, height + ctx.template_pos.1, info.pos.2);
                Some(info)
            }
        }
    }
}

/// `Block.withPropertiesOf(state)`: значения общих свойств копируются в состояние по умолчанию.
fn with_properties_of(data: &BlockData, target: &str, from: StateId) -> StateId {
    let mut out = data
        .reg
        .default_state(target)
        .unwrap_or_else(|| panic!("нет блока {target}"));
    for p in &data.reg.block_of(from).properties {
        if let Some(v) = data.reg.property(from, &p.name) {
            out = data.reg.with_property(out, &p.name, v).unwrap_or(out);
        }
    }
    out
}

/// `BlockAgeProcessor.getRandomFacingStairs`: случайные сторона и половина.
fn random_facing_stairs(data: &BlockData, random: &mut LegacyRandom, name: &str) -> StateId {
    const FACING: [&str; 4] = ["north", "east", "south", "west"];
    let facing = FACING[random.next_int_bounded(4) as usize];
    let half = ["top", "bottom"][random.next_int_bounded(2) as usize];
    let mut s = data.reg.default_state(name).unwrap();
    s = data.reg.with_property(s, "facing", facing).unwrap_or(s);
    data.reg.with_property(s, "half", half).unwrap_or(s)
}

/// `BlockAgeProcessor.maybeReplaceFullStoneBlock`.
fn age_full_stone(data: &BlockData, random: &mut LegacyRandom, mossiness: f32) -> Option<StateId> {
    if random.next_float() >= 0.5 {
        return None;
    }
    let plain = [
        data.reg
            .default_state("minecraft:cracked_stone_bricks")
            .unwrap(),
        random_facing_stairs(data, random, "minecraft:stone_brick_stairs"),
    ];
    let mossy = [
        data.reg
            .default_state("minecraft:mossy_stone_bricks")
            .unwrap(),
        random_facing_stairs(data, random, "minecraft:mossy_stone_brick_stairs"),
    ];
    let list = if random.next_float() < mossiness {
        mossy
    } else {
        plain
    };
    Some(list[random.next_int_bounded(2) as usize])
}

/// `BlockAgeProcessor.maybeReplaceStairs`.
fn age_stairs(
    data: &BlockData,
    state: StateId,
    random: &mut LegacyRandom,
    mossiness: f32,
) -> Option<StateId> {
    if random.next_float() >= 0.5 {
        return None;
    }
    let plain = [
        data.reg.default_state("minecraft:stone_slab").unwrap(),
        data.reg
            .default_state("minecraft:stone_brick_slab")
            .unwrap(),
    ];
    let mossy = [
        with_properties_of(data, "minecraft:mossy_stone_brick_stairs", state),
        data.reg
            .default_state("minecraft:mossy_stone_brick_slab")
            .unwrap(),
    ];
    let list = if random.next_float() < mossiness {
        mossy
    } else {
        plain
    };
    Some(list[random.next_int_bounded(2) as usize])
}

/// Список процессоров: идентификатор из `processor_list` или вложенный объект.
pub fn load_processors(data: &DataDir, blocks: &BlockData, v: &Value) -> Result<Vec<Processor>> {
    let owned;
    let json = match v {
        Value::String(id) => {
            owned = data.worldgen("processor_list", id)?;
            &owned
        }
        other => other,
    };
    let list = match json {
        Value::Array(a) => a,
        obj => obj
            .get("processors")
            .and_then(Value::as_array)
            .ok_or("нет processors")?,
    };
    list.iter().map(|p| Processor::parse(blocks, p)).collect()
}

// ──────────────────────────────── размещение ────────────────────────────────

/// `StructurePlaceSettings`.
pub struct PlaceSettings<'p> {
    pub rotation: Rotation,
    pub mirror: Mirror,
    pub pivot: Pos,
    /// Записываются только блоки внутри (обычно — чанк, который сейчас строится).
    pub bounding_box: Option<Bounds>,
    pub processors: &'p [Processor],
    /// ГСЧ настроек — тот же поток, что и у вызывающего (`setRandom(random)`); иначе позиционный.
    pub shared_random: bool,
    pub apply_waterlogging: bool,
    pub ignore_entities: bool,
    pub known_shape: bool,
}

impl<'p> PlaceSettings<'p> {
    pub fn new(rotation: Rotation) -> Self {
        Self {
            rotation,
            mirror: Mirror::None,
            pivot: (0, 0, 0),
            bounding_box: None,
            processors: &[],
            shared_random: false,
            apply_waterlogging: true,
            ignore_entities: false,
            known_shape: false,
        }
    }
}

/// `BlockState.getPostProcessPos`: у грибов — сам блок, у песка душ и магмы — блок над ним.
fn post_process_pos(level: &FeatureLevel, state: StateId, pos: Pos) -> Option<Pos> {
    match level.data.reg.block_of(state).name.as_str() {
        "minecraft:brown_mushroom" | "minecraft:red_mushroom" => Some(pos),
        "minecraft:soul_sand" | "minecraft:magma_block" => Some((pos.0, pos.1 + 1, pos.2)),
        _ => None,
    }
}

/// `WorldGenRegion.setBlock`: запись и пометка позиции для постобработки.
pub fn set_block(level: &mut FeatureLevel, pos: Pos, state: StateId, flags: i32) -> bool {
    let old = level.get(pos.0, pos.1, pos.2);
    if !level.set(pos.0, pos.1, pos.2, state) {
        return false;
    }
    // `WorldGenRegion.setBlock`: блок без блок-сущности стирает прежнюю.
    if level.data.has(old, flag::BLOCK_ENTITY) && !level.data.has(state, flag::BLOCK_ENTITY) {
        level.remove_block_entity(pos);
    }
    if flags & 16 == 0
        && let Some(p) = post_process_pos(level, state, pos)
    {
        level.mark_for_post_processing(p.0, p.1, p.2);
    }
    true
}

/// Состояние жидкости блока: `(вода, источник)` или `None`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fluid {
    water: bool,
    source: bool,
}

fn fluid_at(level: &FeatureLevel, pos: Pos) -> Option<Fluid> {
    let f = level.data.flags(level.get(pos.0, pos.1, pos.2));
    (f & flag::FLUID != 0).then_some(Fluid {
        water: f & flag::WATER != 0,
        source: f & flag::SOURCE != 0,
    })
}

/// Блок `LiquidBlockContainer`: с водой внутри (`waterlogged`), келп и морская трава.
fn is_liquid_container(data: &BlockData, state: StateId) -> bool {
    let info = data.reg.block_of(state);
    info.properties.iter().any(|p| p.name == "waterlogged")
        || matches!(
            info.name.as_str(),
            "minecraft:kelp"
                | "minecraft:kelp_plant"
                | "minecraft:seagrass"
                | "minecraft:tall_seagrass"
        )
}

/// `LiquidBlockContainer.placeLiquid`: вода-источник заполняет блок с `waterlogged`.
fn place_liquid(level: &mut FeatureLevel, pos: Pos, state: StateId, fluid: Fluid) {
    let data = level.data;
    let reg = &data.reg;
    if fluid.water
        && fluid.source
        && reg.property(state, "waterlogged") == Some("false")
        && let Some(wet) = reg.with_property(state, "waterlogged", "true")
    {
        set_block(level, pos, wet, 3);
    }
}

/// Блок-сущность хранит таблицу добычи (`RandomizableContainer`): при размещении из шаблона
/// ГСЧ расходуется на `LootTableSeed`.
pub fn is_randomizable_container(name: &str) -> bool {
    matches!(
        name,
        "minecraft:chest"
            | "minecraft:trapped_chest"
            | "minecraft:barrel"
            | "minecraft:crafter"
            | "minecraft:decorated_pot"
            | "minecraft:dispenser"
            | "minecraft:dropper"
            | "minecraft:hopper"
    ) || name.ends_with("shulker_box")
}

/// `Mirror.mirror(rotation, steps)` для числового вращения (знаки, головы, флаги).
fn mirror_steps(mirror: Mirror, rotation: i32, steps: i32) -> i32 {
    let half = steps / 2;
    let corrected = if rotation > half {
        rotation - steps
    } else {
        rotation
    };
    match mirror {
        Mirror::LeftRight => (half - corrected + steps) % steps,
        Mirror::FrontBack => (steps - corrected) % steps,
        Mirror::None => rotation,
    }
}

/// `Mirror.getRotation(direction)`: поворот на 180°, если ось направления отражается.
fn mirror_rotation(mirror: Mirror, direction: &str) -> Rotation {
    match (mirror, direction) {
        (Mirror::LeftRight, "north" | "south") | (Mirror::FrontBack, "east" | "west") => {
            Rotation::Clockwise180
        }
        _ => Rotation::None,
    }
}

/// `RailBlock.mirror(shape, mirror)`.
fn mirror_rail_shape(shape: &str, mirror: Mirror) -> &str {
    match mirror {
        Mirror::LeftRight => match shape {
            "ascending_north" => "ascending_south",
            "ascending_south" => "ascending_north",
            "south_east" => "north_east",
            "south_west" => "north_west",
            "north_west" => "south_west",
            "north_east" => "south_east",
            other => other,
        },
        Mirror::FrontBack => match shape {
            "ascending_east" => "ascending_west",
            "ascending_west" => "ascending_east",
            "south_east" => "south_west",
            "south_west" => "south_east",
            "north_west" => "north_east",
            "north_east" => "north_west",
            other => other,
        },
        Mirror::None => shape,
    }
}

/// `BlockState.mirror(mirror)`: отражение свойств направления, вращения и соединений.
/// Правила повторяют переопределения `BlockBehaviour.mirror` ванили (у лестниц, дверей, рельсов
/// и «ветвящихся» блоков свои; блоки без переопределения остаются как есть).
pub fn mirror_state(data: &BlockData, state: StateId, mirror: Mirror) -> StateId {
    if mirror == Mirror::None {
        return state;
    }
    let reg = &data.reg;
    let info = reg.block_of(state);
    let name = reg.name(state);
    let has = |n: &str| info.properties.iter().any(|p| p.name == n);
    let mut out = state;
    if name.ends_with("_stairs") && has("shape") {
        let facing = reg.property(state, "facing").unwrap_or("north");
        let shape = reg.property(state, "shape").unwrap_or("straight");
        let flipped = |sh: &str, both: bool| -> &'static str {
            match sh {
                "outer_left" => "outer_right",
                "outer_right" => "outer_left",
                "inner_left" if both => "inner_right",
                "inner_right" if both => "inner_left",
                "inner_left" => "inner_left",
                "inner_right" => "inner_right",
                _ => "straight",
            }
        };
        let rotated = rotate_state(data, state, Rotation::Clockwise180);
        return match mirror {
            Mirror::LeftRight if matches!(facing, "north" | "south") => reg
                .with_property(rotated, "shape", flipped(shape, true))
                .unwrap_or(rotated),
            Mirror::FrontBack if matches!(facing, "east" | "west") => reg
                .with_property(rotated, "shape", flipped(shape, false))
                .unwrap_or(rotated),
            _ => state,
        };
    }
    if name.ends_with("_door") && has("hinge") {
        let facing = reg.property(state, "facing").unwrap_or("north");
        out = rotate_state(data, state, mirror_rotation(mirror, facing));
        let hinge = if reg.property(out, "hinge") == Some("left") {
            "right"
        } else {
            "left"
        };
        return reg.with_property(out, "hinge", hinge).unwrap_or(out);
    }
    if has("shape") && name.ends_with("rail") {
        let shape = reg.property(state, "shape").unwrap_or("north_south");
        return reg
            .with_property(state, "shape", mirror_rail_shape(shape, mirror))
            .unwrap_or(state);
    }
    if has("rotation")
        && let Some(v) = reg
            .property(state, "rotation")
            .and_then(|v| v.parse::<i32>().ok())
    {
        let r = mirror_steps(mirror, v, 16).to_string();
        return reg.with_property(state, "rotation", &r).unwrap_or(state);
    }
    if has("facing")
        && let Some(f) = reg.property(state, "facing")
    {
        // `RodBlock` отражает направление целиком, остальные — поворотом на 180°.
        out = rotate_state(data, state, mirror_rotation(mirror, f));
    }
    if HORIZONTAL_NAMES.iter().all(|n| has(n))
        && !matches!(name, "minecraft:fire" | "minecraft:chorus_plant")
    {
        let (a, b) = match mirror {
            Mirror::LeftRight => ("north", "south"),
            _ => ("east", "west"),
        };
        let (va, vb) = (
            reg.property(out, a).unwrap_or("").to_string(),
            reg.property(out, b).unwrap_or("").to_string(),
        );
        out = reg.with_property(out, a, &vb).unwrap_or(out);
        out = reg.with_property(out, b, &va).unwrap_or(out);
    }
    out
}

impl Template {
    /// `StructureTemplate.placeInWorld` для фич: поворот, ограничивающий объём, процессоры и
    /// общий ГСЧ (им же выбирается палитра).
    #[allow(clippy::too_many_arguments)]
    pub fn place_in_world(
        &self,
        level: &mut FeatureLevel,
        position: Pos,
        rotation: Rotation,
        bounding_box: Option<&Bounds>,
        processors: &[Processor],
        random: &mut FRandom,
        flags: i32,
    ) -> bool {
        let mut settings = PlaceSettings::new(rotation);
        settings.bounding_box = bounding_box.copied();
        settings.processors = processors;
        settings.shared_random = true;
        self.place_with(level, position, position, &settings, random, flags)
    }

    /// `StructureTemplate.placeInWorld(level, position, referencePos, settings, random, flags)`.
    pub fn place_with(
        &self,
        level: &mut FeatureLevel,
        position: Pos,
        reference: Pos,
        settings: &PlaceSettings,
        random: &mut FRandom,
        flags: i32,
    ) -> bool {
        if self.palettes.is_empty() {
            return false;
        }
        let palette_index = if settings.shared_random {
            random.next_int_bounded(self.palettes.len() as i32)
        } else {
            LegacyRandom::new(get_seed(position.0, position.1, position.2))
                .next_int_bounded(self.palettes.len() as i32)
        } as usize;
        let palette = &self.palettes[palette_index];
        if (palette.is_empty() && (settings.ignore_entities || !self.has_entities))
            || self.size.0 < 1
            || self.size.1 < 1
            || self.size.2 < 1
        {
            return false;
        }
        let bounding_box = settings.bounding_box;
        let rotation = settings.rotation;
        let mirror = settings.mirror;

        // `processBlockInfos`.
        let only_current_chunk = !settings
            .processors
            .iter()
            .any(Processor::evaluates_entire_piece);
        let mut originals: Vec<&BlockInfo> = Vec::with_capacity(palette.len());
        let mut processed: Vec<BlockInfo> = Vec::with_capacity(palette.len());
        let mut shared = settings.shared_random.then_some(&mut *random);
        for original in palette {
            let t = transform_pos(original.pos, mirror, rotation, settings.pivot);
            let pos = (t.0 + position.0, t.1 + position.1, t.2 + position.2);
            if only_current_chunk && bounding_box.as_ref().is_some_and(|b| !b.contains(pos)) {
                continue;
            }
            let ctx = ProcCtx {
                position,
                reference,
                template_pos: original.pos,
            };
            let mut cur = Some(BlockInfo {
                pos,
                state: original.state,
                nbt: original.nbt.clone(),
            });
            for p in settings.processors {
                cur = cur.and_then(|c| p.process(level, &ctx, &mut shared, c));
                if cur.is_none() {
                    break;
                }
            }
            if let Some(c) = cur {
                originals.push(original);
                processed.push(c);
            }
        }
        let ctx = ProcCtx {
            position,
            reference,
            template_pos: position,
        };
        for p in settings.processors {
            processed = p.finalize(level, &ctx, &originals, processed, &mut shared);
        }
        drop(shared);

        let mut to_fill: Vec<Pos> = Vec::new();
        let mut locked: Vec<Pos> = Vec::new();
        let mut placed: Vec<Pos> = Vec::new();
        let (mut min, mut max) = (
            (i32::MAX, i32::MAX, i32::MAX),
            (i32::MIN, i32::MIN, i32::MIN),
        );
        let data = level.data;
        for info in &processed {
            let pos = info.pos;
            if bounding_box.as_ref().is_some_and(|b| !b.contains(pos)) {
                continue;
            }
            let previous = if settings.apply_waterlogging {
                fluid_at(level, pos)
            } else {
                None
            };
            let state = rotate_state(data, mirror_state(data, info.state, mirror), rotation);
            if info.nbt.is_some()
                && let Some(barrier) = data.reg.default_state("minecraft:barrier")
            {
                set_block(level, pos, barrier, 820);
            }
            if !set_block(level, pos, state, flags) {
                continue;
            }
            min = (min.0.min(pos.0), min.1.min(pos.1), min.2.min(pos.2));
            max = (max.0.max(pos.0), max.1.max(pos.1), max.2.max(pos.2));
            placed.push(pos);
            if let Some(nbt) = &info.nbt {
                if is_randomizable_container(data.reg.name(state)) {
                    // `blockInfo.nbt.putLong("LootTableSeed", random.nextLong())`.
                    let seed = random.next_long();
                    if let Some(table) = nbt.get("LootTable").and_then(Tag::as_str) {
                        level.set_loot_table(pos, table, seed);
                    }
                } else if let (Some(table), Some(Tag::Long(seed))) = (
                    nbt.get("LootTable").and_then(Tag::as_str),
                    nbt.get("LootTableSeed"),
                ) {
                    // `BrushableBlockEntity`: таблица и зерно читаются из данных блока.
                    level.set_loot_raw(pos, table, *seed);
                }
                level.set_block_entity_nbt(pos, nbt.clone());
            }
            if settings.apply_waterlogging {
                let new_fluid = data.flags(state);
                if new_fluid & flag::FLUID != 0 && new_fluid & flag::SOURCE != 0 {
                    locked.push(pos);
                } else if is_liquid_container(data, state) {
                    if let Some(prev) = previous {
                        place_liquid(level, pos, state, prev);
                        if !prev.source {
                            to_fill.push(pos);
                        }
                    } else {
                        // Пустая жидкость не источник: позиция ждёт заполнения соседями.
                        to_fill.push(pos);
                    }
                }
            }
        }

        const DIRECTIONS: [(i32, i32, i32); 5] =
            [(0, 1, 0), (0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];
        let mut filled = true;
        while filled && !to_fill.is_empty() {
            filled = false;
            let mut i = 0;
            while i < to_fill.len() {
                let pos = to_fill[i];
                let mut to_place = fluid_at(level, pos);
                for d in DIRECTIONS {
                    if to_place.is_some_and(|f| f.source) {
                        break;
                    }
                    let n = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
                    if let Some(f) = fluid_at(level, n)
                        && f.source
                        && !locked.contains(&n)
                    {
                        to_place = Some(f);
                    }
                }
                if let Some(f) = to_place.filter(|f| f.source) {
                    let state = level.get(pos.0, pos.1, pos.2);
                    if is_liquid_container(data, state) {
                        place_liquid(level, pos, state, f);
                        filled = true;
                        to_fill.remove(i);
                        continue;
                    }
                }
                i += 1;
            }
        }

        if min.0 <= max.0 && !settings.known_shape {
            let bounds = Bounds { min, max };
            let (sx, sy, sz) = bounds.span();
            let mut shape = vec![false; (sx * sy * sz) as usize];
            for p in &placed {
                let (x, y, z) = (p.0 - min.0, p.1 - min.1, p.2 - min.2);
                shape[(((x * sy) + y) * sz + z) as usize] = true;
            }
            update_shape_at_edge(level, &shape, &bounds);
            for p in &placed {
                let state = level.get(p.0, p.1, p.2);
                let new_state = update_from_neighbour_shapes(level, state, *p);
                if state != new_state {
                    set_block(level, *p, new_state, (flags & -2) | 16);
                }
            }
        }
        true
    }

    /// `StructureTemplate.filterBlocks`: блоки данного вида из палитры, выбранной для `position`
    /// (позиционный выбор, как у настроек без общего ГСЧ), с преобразованными положениями.
    pub fn filter_blocks(
        &self,
        data: &BlockData,
        position: Pos,
        settings: &PlaceSettings,
        block_name: &str,
    ) -> Vec<BlockInfo> {
        if self.palettes.is_empty() {
            return Vec::new();
        }
        let index = LegacyRandom::new(get_seed(position.0, position.1, position.2))
            .next_int_bounded(self.palettes.len() as i32) as usize;
        self.palettes[index]
            .iter()
            .filter(|b| data.reg.name(b.state) == block_name)
            .filter_map(|b| {
                let p = transform_pos(b.pos, settings.mirror, settings.rotation, settings.pivot);
                let pos = (p.0 + position.0, p.1 + position.1, p.2 + position.2);
                // `boundingBox == null || boundingBox.isInside(blockPos)`.
                if settings.bounding_box.is_some_and(|bb| !bb.contains(pos)) {
                    return None;
                }
                Some(BlockInfo {
                    pos,
                    state: b.state,
                    nbt: b.nbt.clone(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_transform_matches_vanilla() {
        // StructureTemplate.transform с нулевым пивотом.
        assert_eq!(Rotation::Clockwise90.transform((3, 5, 7)), (-7, 5, 3));
        assert_eq!(
            Rotation::Counterclockwise90.transform((3, 5, 7)),
            (7, 5, -3)
        );
        assert_eq!(Rotation::Clockwise180.transform((3, 5, 7)), (-3, 5, -7));
    }

    #[test]
    fn rail_shapes_rotate() {
        assert_eq!(
            rotate_rail_shape("ascending_east", Rotation::Clockwise90),
            Some("ascending_south")
        );
        assert_eq!(
            rotate_rail_shape("south_east", Rotation::Clockwise90),
            Some("south_west")
        );
        assert_eq!(
            rotate_rail_shape("north_east", Rotation::Clockwise180),
            Some("south_west")
        );
        assert_eq!(rotate_rail_shape("straight", Rotation::Clockwise90), None);
    }
}
