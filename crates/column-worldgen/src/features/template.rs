//! Шаблоны построек (`StructureTemplate`): загрузка NBT, поворот, процессоры и размещение.
//!
//! Зеркало (`Mirror`), пивот поворота и сущности пока не нужны фичам и не поддержаны:
//! они понадобятся постройкам.

use std::sync::Arc;

use serde_json::{Map, Value};

use super::FRandom;
use super::jset::Pos;
use super::level::{BlockData, FeatureLevel, flag};
use super::predicate::block_table;
use super::tree::Bounds;
use super::tree::shape::{update_from_neighbour_shapes, update_shape_at_edge};
use crate::blocks::StateId;
use crate::data::{DataDir, Result, full_id};
use crate::nbt::{self, Tag};
use crate::random::{LegacyRandom, Random, get_seed};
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
    pub nbt: bool,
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
                nbt: b.get("nbt").is_some(),
            };
            if info.nbt {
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
#[derive(Debug)]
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

#[derive(Debug)]
pub struct Rule {
    input: RuleTest,
    location: RuleTest,
    output: StateId,
}

/// Процессор блоков шаблона (`StructureProcessor`).
#[derive(Debug)]
pub enum Processor {
    BlockRot {
        rottable: Option<Arc<Vec<bool>>>,
        integrity: f32,
    },
    Protected(Arc<Vec<bool>>),
    Rule(Vec<Rule>),
}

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
                    if let Some(p) = r.get("position_predicate")
                        && p.get("predicate_type").and_then(Value::as_str).map(full_id)
                            != Some("minecraft:always_true".into())
                    {
                        return Err("position_predicate не поддержан".into());
                    }
                    if let Some(m) = r.get("block_entity_modifier")
                        && m.get("type").and_then(Value::as_str).map(full_id)
                            != Some("minecraft:passthrough".into())
                    {
                        return Err("block_entity_modifier не поддержан".into());
                    }
                    rules.push(Rule {
                        input: RuleTest::parse(data, r.get("input_predicate").ok_or("input")?)?,
                        location: RuleTest::parse(
                            data,
                            r.get("location_predicate").ok_or("location")?,
                        )?,
                        output: data.state_json(r.get("output_state").ok_or("output_state")?)?,
                    });
                }
                Self::Rule(rules)
            }
            other => return Err(format!("процессор {other} не поддержан")),
        })
    }

    /// `StructureProcessor.processBlock`: `None` — блок отбрасывается.
    fn process(
        &self,
        level: &FeatureLevel,
        random: &mut FRandom,
        mut info: BlockInfo,
    ) -> Option<BlockInfo> {
        match self {
            Self::BlockRot {
                rottable,
                integrity,
            } => {
                let applies = rottable.as_ref().is_none_or(|t| t[info.state as usize]);
                // ГСЧ расходуется только для подходящих блоков.
                if applies && random.next_float() > *integrity {
                    None
                } else {
                    Some(info)
                }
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
                    {
                        info.state = rule.output;
                        return Some(info);
                    }
                }
                Some(info)
            }
        }
    }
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

/// `BlockState.getPostProcessPos`: у грибов — сам блок, у песка душ и магмы — блок над ним.
fn post_process_pos(level: &FeatureLevel, state: StateId, pos: Pos) -> Option<Pos> {
    match level.data.reg.block_of(state).name.as_str() {
        "minecraft:brown_mushroom" | "minecraft:red_mushroom" => Some(pos),
        "minecraft:soul_sand" | "minecraft:magma_block" => Some((pos.0, pos.1 + 1, pos.2)),
        _ => None,
    }
}

/// `WorldGenRegion.setBlock`: запись и пометка позиции для постобработки.
fn set_block(level: &mut FeatureLevel, pos: Pos, state: StateId, flags: i32) -> bool {
    if !level.set(pos.0, pos.1, pos.2, state) {
        return false;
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

impl Template {
    /// `StructureTemplate.placeInWorld` с `StructurePlaceSettings`: поворот, ограничивающий
    /// объём, процессоры и случайный источник (им же выбирается палитра). Знание формы и
    /// игнор жидкости остаются по умолчанию.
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
        if self.palettes.is_empty() {
            return false;
        }
        let palette = &self.palettes[random.next_int_bounded(self.palettes.len() as i32) as usize];
        if (palette.is_empty() && !self.has_entities)
            || self.size.0 < 1
            || self.size.1 < 1
            || self.size.2 < 1
        {
            return false;
        }
        // `processBlockInfos`: блоки вне ограничивающего объёма отбрасываются до процессоров.
        let mut processed = Vec::with_capacity(palette.len());
        for original in palette {
            let t = rotation.transform(original.pos);
            let pos = (t.0 + position.0, t.1 + position.1, t.2 + position.2);
            if bounding_box.is_some_and(|b| !b.contains(pos)) {
                continue;
            }
            let mut cur = Some(BlockInfo {
                pos,
                state: original.state,
                nbt: original.nbt,
            });
            for p in processors {
                cur = cur.and_then(|c| p.process(level, random, c));
                if cur.is_none() {
                    break;
                }
            }
            if let Some(c) = cur {
                processed.push(c);
            }
        }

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
            if bounding_box.is_some_and(|b| !b.contains(pos)) {
                continue;
            }
            let previous = fluid_at(level, pos);
            let state = rotate_state(data, info.state, rotation);
            if info.nbt {
                if let Some(barrier) = data.reg.default_state("minecraft:barrier") {
                    set_block(level, pos, barrier, 820);
                }
            }
            if !set_block(level, pos, state, flags) {
                continue;
            }
            min = (min.0.min(pos.0), min.1.min(pos.1), min.2.min(pos.2));
            max = (max.0.max(pos.0), max.1.max(pos.1), max.2.max(pos.2));
            placed.push(pos);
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

        if min.0 <= max.0 {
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
