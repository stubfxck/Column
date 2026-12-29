//! Украшения: рамки, картины и стойки для брони (`ItemFrame`, `Painting`, `ArmorStand`).

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_protocol::item::ItemStack;
use column_worldgen::data::DataDir;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::flag;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::actions::{HOTBAR, OFFHAND};
use super::grid::Placed;
use super::health::Cause;
use super::stored::Common;
use super::survival::{ADVENTURE, SPECTATOR};
use super::tnt::Boom;
use super::{Game, chunk_of, ticking};
use crate::items::{Items, Stack};
use crate::placement::{self, Pos};
use crate::maps::Frame;
use crate::registries::Registries;
use crate::rules::Rule;

const FRAME: &str = "minecraft:item_frame";
const GLOW: &str = "minecraft:glow_item_frame";
const PAINTING: &str = "minecraft:painting";
const STAND: &str = "minecraft:armor_stand";
const CRYSTAL: &str = "minecraft:end_crystal";
/// Сила взрыва разбитого кристалла.
const CRYSTAL_BLAST: f32 = 6.0;

/// Шаги шести сторон в порядке `Direction.get3DDataValue`.
const STEPS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];
/// Сколько тиков между проверками опоры рамки и картины.
const CHECK: i64 = 100;
/// Ячейки стойки в порядке `EquipmentSlot`: в этом же порядке они уходят в пакет.
const GEAR: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];
/// Номер ячейки в битах `DisabledSlots`.
const LOCK: [u32; 6] = [0, 5, 1, 2, 3, 4];
const MAINHAND: usize = 0;
/// Части позы стойки в порядке полей 16-21.
const PARTS: [&str; 6] = ["Head", "Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"];
const POSE: [[f32; 3]; 6] = [
    [0.0, 0.0, 0.0],
    [0.0, 0.0, 0.0],
    [-10.0, 0.0, -10.0],
    [-15.0, 0.0, 10.0],
    [-1.0, 0.0, -1.0],
    [1.0, 0.0, 1.0],
];
const SMALL: u8 = 1;
const ARMS: u8 = 4;
const NO_PLATE: u8 = 8;
const MARKER: u8 = 16;
/// Событие сущности: стойка дрогнула от удара.
const SHAKE: u8 = 32;
/// Бит невидимости в общих флагах сущности.
const HIDDEN: u8 = 0x20;

/// Поля записи, которые сервер читает сам.
const OWN: [&str; 20] = [
    "block_pos",
    "Facing",
    "facing",
    "variant",
    "Item",
    "ItemRotation",
    "ItemDropChance",
    "Invisible",
    "Fixed",
    "Small",
    "ShowArms",
    "DisabledSlots",
    "NoBasePlate",
    "Marker",
    "Pose",
    "equipment",
    "Health",
    "NoGravity",
    "beam_target",
    "ShowBottom",
];

/// Картина, которую можно повесить.
pub(crate) struct Canvas {
    name: String,
    id: i32,
    width: i32,
    height: i32,
}

/// Все картины из реестра и метка тех, что выпадают при развешивании.
pub(crate) struct Paintings {
    all: Vec<Canvas>,
    placeable: Vec<i32>,
}

impl Paintings {
    pub(crate) fn load(data: &DataDir, registries: &Registries) -> Self {
        let size = |name: &str| {
            let (space, path) = name.split_once(':')?;
            let file = data
                .root()
                .join("data")
                .join(space)
                .join("painting_variant")
                .join(format!("{path}.json"));
            let json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
            let side = |key: &str| i32::try_from(json[key].as_i64()?).ok();
            Some((side("width")?, side("height")?))
        };
        let all = registries
            .entries("painting_variant")
            .filter_map(|(name, id)| {
                let (width, height) = size(name)?;
                Some(Canvas {
                    name: name.to_string(),
                    id,
                    width,
                    height,
                })
            })
            .collect();
        let placeable = registries
            .tag("painting_variant", "minecraft:placeable")
            .map_or_else(Vec::new, <[i32]>::to_vec);
        Self { all, placeable }
    }

    fn find(&self, name: &str) -> Option<&Canvas> {
        self.all.iter().find(|c| c.name == name)
    }
}

#[derive(Clone)]
pub(super) struct Stand {
    flags: u8,
    disabled: i32,
    pose: [[f32; 3]; 6],
    gear: [Option<Stack>; 6],
    health: f32,
    weightless: bool,
    fall: f64,
    hit_at: i64,
}

impl Default for Stand {
    fn default() -> Self {
        Self {
            flags: 0,
            disabled: 0,
            pose: POSE,
            gear: Default::default(),
            health: 20.0,
            weightless: false,
            fall: 0.0,
            hit_at: i64::MIN / 2,
        }
    }
}

#[derive(Clone)]
pub(super) enum Form {
    Frame {
        glow: bool,
        item: Option<Stack>,
        rotation: u8,
        chance: f32,
        fixed: bool,
    },
    Painting {
        variant: String,
        width: i32,
        height: i32,
    },
    Stand(Box<Stand>),
    /// Кристалл Края: луч, подставка и неуязвимость.
    Crystal {
        beam: Option<Pos>,
        bottom: bool,
        guarded: bool,
    },
}

impl Form {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Frame { glow: false, .. } => FRAME,
            Self::Frame { glow: true, .. } => GLOW,
            Self::Painting { .. } => PAINTING,
            Self::Stand(_) => STAND,
            Self::Crystal { .. } => CRYSTAL,
        }
    }
}

#[derive(Clone)]
pub(super) struct Decor {
    uuid: u128,
    form: Form,
    /// Клетка, которую занимает рамка или картина (`block_pos`).
    block: Pos,
    /// Сторона, куда они смотрят (`Direction.get3DDataValue`).
    facing: u8,
    /// Середина рамки и картины, ноги стойки.
    position: [f64; 3],
    yaw: f32,
    invisible: bool,
    record: Vec<(String, Tag)>,
    pub(super) watchers: BTreeSet<u64>,
    /// Видимое изменилось: разослать тем, кто уже смотрит.
    changed: bool,
}

impl Placed for Decor {
    fn position(&self) -> [f64; 3] {
        self.position
    }
}

/// Поворот висящего по стороне: пол и потолок без поворота.
fn yaw_of(facing: u8) -> f32 {
    match facing {
        4 => 90.0,
        2 => 180.0,
        5 => 270.0,
        _ => 0.0,
    }
}

fn pitch_of(facing: u8) -> f32 {
    match facing {
        0 => 90.0,
        1 => -90.0,
        _ => 0.0,
    }
}

/// Шаг влево от висящего на стене (`Direction.getCounterClockWise`).
fn left_of(facing: u8) -> [i32; 3] {
    match facing {
        2 => STEPS[4],
        3 => STEPS[5],
        4 => STEPS[3],
        _ => STEPS[2],
    }
}

/// Коробка рамки или картины: пластина толщиной в пиксель у стены.
fn plate(block: Pos, facing: u8, width: i32, height: i32, frame: bool) -> ([f64; 3], [f64; 3]) {
    let step = STEPS[usize::from(facing)];
    let corner = [block.0, block.1, block.2].map(f64::from);
    let mut center: [f64; 3] =
        std::array::from_fn(|a| corner[a] + 0.5 - 0.46875 * f64::from(step[a]));
    let size = if frame {
        let mut size = [0.75; 3];
        size[usize::from(step[1] == 0) * if step[0] != 0 { 0 } else { 2 }] = 0.0625;
        if step[1] != 0 {
            size = [0.75, 0.0625, 0.75];
        }
        size
    } else {
        // четная сторона сдвигает картину на полблока
        let shift = |side: i32| if side % 2 == 0 { 0.5 } else { 0.0 };
        let left = left_of(facing);
        for a in 0..3 {
            center[a] += f64::from(left[a]) * shift(width);
        }
        center[1] += shift(height);
        let (width, height) = (f64::from(width), f64::from(height));
        if step[0] != 0 {
            [0.0625, height, width]
        } else {
            [width, height, 0.0625]
        }
    };
    (
        std::array::from_fn(|a| center[a] - size[a] / 2.0),
        std::array::from_fn(|a| center[a] + size[a] / 2.0),
    )
}

fn overlap(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|i| a.0[i] < b.1[i] && a.1[i] > b.0[i])
}

/// Клетки, которые задевает коробка.
fn cells(low: [f64; 3], high: [f64; 3]) -> impl Iterator<Item = Pos> {
    let range = move |a: usize| low[a].floor() as i32..=high[a].floor() as i32;
    range(0).flat_map(move |x| range(1).flat_map(move |y| range(2).map(move |z| (x, y, z))))
}

impl Decor {
    fn new(uuid: u128, form: Form) -> Self {
        Self {
            uuid,
            form,
            block: (0, 0, 0),
            facing: 3,
            position: [0.0; 3],
            yaw: 0.0,
            invisible: false,
            record: Vec::new(),
            watchers: BTreeSet::new(),
            changed: false,
        }
    }

    /// Вешает на сторону клетки и ставит в середину своей коробки.
    fn hang(&mut self, block: Pos, facing: u8) {
        self.block = block;
        self.facing = facing;
        self.yaw = yaw_of(facing);
        let (low, high) = self.bounds();
        self.position = std::array::from_fn(|a| (low[a] + high[a]) / 2.0);
    }

    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        match &self.form {
            Form::Frame { .. } => plate(self.block, self.facing, 1, 1, true),
            Form::Painting { width, height, .. } => {
                plate(self.block, self.facing, *width, *height, false)
            }
            Form::Stand(stand) => {
                let scale = if stand.flags & SMALL != 0 { 0.5 } else { 1.0 };
                let (half, height) = if stand.flags & MARKER != 0 {
                    (0.0, 0.0)
                } else {
                    (0.25 * scale, 1.975 * scale)
                };
                let [x, y, z] = self.position;
                ([x - half, y, z - half], [x + half, y + height, z + half])
            }
            Form::Crystal { .. } => {
                let [x, y, z] = self.position;
                ([x - 1.0, y, z - 1.0], [x + 1.0, y + 2.0, z + 1.0])
            }
        }
    }

    /// Игрок заново входит в мир: его клиент эту сущность уже не видит.
    pub(super) fn forget(&mut self, viewer: u64) {
        self.watchers.remove(&viewer);
    }

    pub(super) fn watchers(&self) -> &BTreeSet<u64> {
        &self.watchers
    }

    fn hanging(&self) -> bool {
        matches!(self.form, Form::Frame { .. } | Form::Painting { .. })
    }

    pub(super) fn save(&self, table: &Items) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: [0.0; 3],
            on_ground: !self.hanging(),
        };
        let flag = |on: bool| Tag::Byte(i8::from(on));
        let block = Tag::IntArray(vec![self.block.0, self.block.1, self.block.2]);
        let mut own = vec![("Invisible", flag(self.invisible))];
        match &self.form {
            Form::Frame {
                item,
                rotation,
                chance,
                fixed,
                ..
            } => {
                own.push(("block_pos", block));
                own.push(("Facing", Tag::Byte(self.facing as i8)));
                own.push(("ItemRotation", Tag::Byte(*rotation as i8)));
                own.push(("ItemDropChance", Tag::Float(*chance)));
                own.push(("Fixed", flag(*fixed)));
                if let Some(item) = item {
                    own.push(("Item", table.write_item(item)));
                }
            }
            Form::Painting { variant, .. } => {
                // у картин стороны по горизонтали: юг, запад, север, восток
                let around = match self.facing {
                    4 => 1,
                    2 => 2,
                    5 => 3,
                    _ => 0,
                };
                own.push(("block_pos", block));
                own.push(("facing", Tag::Byte(around)));
                own.push(("variant", Tag::String(variant.clone())));
            }
            Form::Stand(stand) => {
                own.push(("Health", Tag::Float(stand.health)));
                own.push(("Small", flag(stand.flags & SMALL != 0)));
                own.push(("ShowArms", flag(stand.flags & ARMS != 0)));
                own.push(("NoBasePlate", flag(stand.flags & NO_PLATE != 0)));
                own.push(("DisabledSlots", Tag::Int(stand.disabled)));
                if stand.flags & MARKER != 0 {
                    own.push(("Marker", flag(true)));
                }
                if stand.weightless {
                    own.push(("NoGravity", flag(true)));
                }
                let pose: Vec<(String, Tag)> = (0..PARTS.len())
                    .filter(|&i| stand.pose[i] != POSE[i])
                    .map(|i| {
                        let angles = stand.pose[i].map(Tag::Float).to_vec();
                        (PARTS[i].to_string(), Tag::List(angles))
                    })
                    .collect();
                own.push(("Pose", Tag::Compound(pose)));
                let gear: Vec<(String, Tag)> = (0..GEAR.len())
                    .filter_map(|i| {
                        let item = stand.gear[i].as_ref()?;
                        Some((GEAR[i].to_string(), table.write_item(item)))
                    })
                    .collect();
                if !gear.is_empty() {
                    own.push(("equipment", Tag::Compound(gear)));
                }
            }
            Form::Crystal { beam, bottom, .. } => {
                own.push(("ShowBottom", flag(*bottom)));
                if let Some((x, y, z)) = *beam {
                    own.push(("beam_target", Tag::IntArray(vec![x, y, z])));
                }
            }
        }
        let mut tag = common.write(self.form.name(), own);
        if let Tag::Compound(fields) = &mut tag {
            let guarded = matches!(self.form, Form::Crystal { guarded: true, .. });
            for (name, value) in fields.iter_mut() {
                if name == "Invulnerable" {
                    *value = flag(guarded);
                }
                if name == "Rotation" {
                    let pitch = pitch_of(self.facing);
                    let pitch = if self.hanging() { pitch } else { 0.0 };
                    *value = Tag::List(vec![Tag::Float(self.yaw), Tag::Float(pitch)]);
                }
            }
            fields.extend(self.record.iter().cloned());
        }
        tag
    }

    /// Запись из файла или от `/summon`.
    pub(super) fn load(
        record: &Tag,
        uuid: u128,
        table: &Items,
        paintings: &Paintings,
    ) -> Option<Self> {
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        let flag = |name: &str| number(name) == Some(1);
        let vector = match record.get("Pos").and_then(Tag::as_list) {
            Some([Tag::Double(x), Tag::Double(y), Tag::Double(z)]) => [*x, *y, *z],
            _ => return None,
        };
        if !vector.iter().all(|v| v.is_finite()) {
            return None;
        }
        let block = match record.get("block_pos") {
            Some(Tag::IntArray(at)) if at.len() == 3 => (at[0], at[1], at[2]),
            _ => {
                let [x, y, z] = vector.map(|v| v.floor() as i32);
                (x, y, z)
            }
        };
        let id = record.get("id").and_then(Tag::as_str)?;
        let (form, facing) = match id {
            FRAME | GLOW => {
                let item = record.get("Item").and_then(|t| table.read(t));
                let chance = match record.get("ItemDropChance") {
                    Some(Tag::Float(chance)) => *chance,
                    _ => 1.0,
                };
                let form = Form::Frame {
                    glow: id == GLOW,
                    item: item.map(|(_, stack)| stack),
                    rotation: number("ItemRotation").unwrap_or(0).rem_euclid(8) as u8,
                    chance,
                    fixed: flag("Fixed"),
                };
                (form, number("Facing").unwrap_or(0).clamp(0, 5) as u8)
            }
            PAINTING => {
                let name = record.get("variant").and_then(Tag::as_str);
                let canvas = paintings.find(name.unwrap_or("minecraft:kebab"))?;
                let form = Form::Painting {
                    variant: canvas.name.clone(),
                    width: canvas.width,
                    height: canvas.height,
                };
                let facing = match number("facing") {
                    Some(1) => 4,
                    Some(2) => 2,
                    Some(3) => 5,
                    _ => 3,
                };
                (form, facing)
            }
            STAND => {
                let mut stand = Stand::default();
                for (name, bit) in [("Small", SMALL), ("ShowArms", ARMS), ("Marker", MARKER)] {
                    if flag(name) {
                        stand.flags |= bit;
                    }
                }
                if flag("NoBasePlate") {
                    stand.flags |= NO_PLATE;
                }
                stand.disabled = number("DisabledSlots").unwrap_or(0);
                stand.weightless = flag("NoGravity");
                if let Some(Tag::Float(health)) = record.get("Health") {
                    stand.health = *health;
                }
                if let Some(pose) = record.get("Pose") {
                    for (i, part) in PARTS.iter().enumerate() {
                        let angles = pose.get(part).and_then(Tag::as_list);
                        if let Some([Tag::Float(x), Tag::Float(y), Tag::Float(z)]) = angles {
                            stand.pose[i] = [*x, *y, *z];
                        }
                    }
                }
                if let Some(gear) = record.get("equipment") {
                    for (i, slot) in GEAR.iter().enumerate() {
                        let item = gear.get(slot).and_then(|t| table.read(t));
                        stand.gear[i] = item.map(|(_, stack)| stack);
                    }
                }
                (Form::Stand(Box::new(stand)), 3)
            }
            CRYSTAL => {
                let beam = match record.get("beam_target") {
                    Some(Tag::IntArray(at)) if at.len() == 3 => Some((at[0], at[1], at[2])),
                    _ => None,
                };
                let form = Form::Crystal {
                    beam,
                    bottom: number("ShowBottom") != Some(0),
                    guarded: flag("Invulnerable"),
                };
                (form, 3)
            }
            _ => return None,
        };
        let mut decor = Self::new(uuid, form);
        decor.invisible = flag("Invisible");
        decor.record = Common::foreign(record, &OWN);
        if decor.hanging() {
            decor.hang(block, facing);
        } else {
            decor.position = vector;
            if let Some([Tag::Float(yaw), _]) = record.get("Rotation").and_then(Tag::as_list) {
                decor.yaw = *yaw;
            }
        }
        Some(decor)
    }

    /// Поля для клиента.
    fn data(&self, paintings: &Paintings) -> Vec<EntityData> {
        let mut data = Vec::new();
        if self.invisible {
            data.push(EntityData::SharedFlags(HIDDEN));
        }
        match &self.form {
            Form::Frame { item, rotation, .. } => {
                data.push(EntityData::HangingDirection(i32::from(self.facing)));
                data.push(EntityData::Framed(item.as_ref().map(Stack::wire)));
                data.push(EntityData::FrameRotation(i32::from(*rotation)));
            }
            Form::Painting { variant, .. } => {
                data.push(EntityData::HangingDirection(i32::from(self.facing)));
                if let Some(canvas) = paintings.find(variant) {
                    data.push(EntityData::Painting(canvas.id));
                }
            }
            Form::Stand(stand) => {
                data.push(EntityData::StandFlags(stand.flags));
                for (part, angles) in stand.pose.iter().enumerate() {
                    data.push(EntityData::StandPose(part as u8, *angles));
                }
            }
            Form::Crystal { beam, bottom, .. } => {
                data.push(EntityData::CrystalBeam(*beam));
                data.push(EntityData::CrystalBottom(*bottom));
            }
        }
        data
    }

    /// Что стойка держит и носит.
    fn gear(&self) -> Vec<(u8, Option<ItemStack>)> {
        match &self.form {
            Form::Stand(stand) => (0..GEAR.len())
                .map(|i| (i as u8, stand.gear[i].as_ref().map(Stack::wire)))
                .collect(),
            _ => Vec::new(),
        }
    }
}

impl Game<'_> {
    /// Помещается ли висящее: не в блоке, есть опора и не лезет на соседей.
    fn hangs(&self, decor: &Decor, own: Option<i32>) -> bool {
        if matches!(decor.form, Form::Frame { fixed: true, .. }) {
            return true;
        }
        let (low, high) = decor.bounds();
        if self.stuck(low, high) {
            return false;
        }
        let data = &self.shared.world.blocks;
        let step = STEPS[usize::from(decor.facing)];
        let holds = |pos: Pos, diodes: bool| {
            let state = self.block(pos);
            data.has(state, flag::SOLID)
                || diodes
                    && matches!(
                        data.reg.block_of(state).name.as_str(),
                        "minecraft:repeater" | "minecraft:comparator"
                    )
        };
        let frame = matches!(decor.form, Form::Frame { .. });
        let supported = if frame {
            let behind = (
                decor.block.0 - step[0],
                decor.block.1 - step[1],
                decor.block.2 - step[2],
            );
            holds(behind, step[1] == 0)
        } else {
            let shift = |v: [f64; 3], inner: f64| {
                std::array::from_fn(|a| v[a] - 0.5 * f64::from(step[a]) + inner)
            };
            cells(shift(low, 1.0e-7), shift(high, -1.0e-7)).all(|pos| holds(pos, true))
        };
        if !supported {
            return false;
        }
        let around = (low.map(|v| v - 4.0), high.map(|v| v + 4.0));
        self.decor
            .around(around.0, around.1)
            .into_iter()
            .filter(|&id| Some(id) != own)
            .filter_map(|id| self.decor.get(&id))
            .filter(|other| other.hanging() && overlap(other.bounds(), (low, high)))
            .all(|other| {
                // рамки разных сторон уживаются, картины друг с другом никогда
                let same_kind = !frame && other.form.name() == decor.form.name();
                !same_kind && other.facing != decor.facing
            })
    }

    pub(super) fn add_decor(&mut self, decor: Decor) -> i32 {
        let id = self.shared.entity_id();
        self.decor.insert(id, decor);
        self.sync_decor(id);
        id
    }

    /// Правый щелчок по блоку предметом-украшением. `None`, если предмет не из них; `Some(false)`,
    /// если поставить тут нельзя.
    pub(super) fn place_decor(
        &mut self,
        id: u64,
        slot: usize,
        clicked: Pos,
        face: u8,
    ) -> Option<bool> {
        let player = self.players.get(&id)?;
        let item = player.inventory[slot].as_ref()?.item;
        let name = self.shared.item_table.name(item);
        let kind = [FRAME, GLOW, PAINTING, STAND, CRYSTAL]
            .into_iter()
            .find(|&k| k == name)?;
        if matches!(player.game_mode, ADVENTURE | SPECTATOR) || face > 5 {
            return Some(false);
        }
        if kind == CRYSTAL {
            return Some(self.place_crystal(id, slot, clicked));
        }
        let yaw = player.rotation.0;
        let step = STEPS[usize::from(face)];
        let next = (
            clicked.0 + step[0],
            clicked.1 + step[1],
            clicked.2 + step[2],
        );
        let data = &self.shared.world.blocks;
        let decor = if kind == STAND {
            if face == 0 {
                return Some(false);
            }
            // в траву и снег стойка встает на их место
            let into = data.has(self.block(clicked), flag::REPLACEABLE);
            let at = if into { clicked } else { next };
            let uuid = self.new_uuid();
            let mut decor = Decor::new(uuid, Form::Stand(Box::default()));
            decor.position = [
                f64::from(at.0) + 0.5,
                f64::from(at.1),
                f64::from(at.2) + 0.5,
            ];
            let turned =
                column_worldgen::jmath::floor((f64::from(wrap(yaw - 180.0)) + 22.5) / 45.0);
            decor.yaw = turned as f32 * 45.0;
            let (low, high) = decor.bounds();
            if self.stuck(low, high) || self.occupied_by_entity(low, high) {
                return Some(false);
            }
            decor
        } else {
            if kind == PAINTING && face < 2 {
                return Some(false);
            }
            let uuid = self.new_uuid();
            let form = if kind == PAINTING {
                self.pick_painting(uuid, next, face)?
            } else {
                Form::Frame {
                    glow: kind == GLOW,
                    item: None,
                    rotation: 0,
                    chance: 1.0,
                    fixed: false,
                }
            };
            let mut decor = Decor::new(uuid, form);
            decor.hang(next, face);
            if !self.hangs(&decor, None) {
                return Some(false);
            }
            decor
        };
        let at = decor.position;
        let (sound, volume, pitch) = match kind {
            STAND => ("minecraft:entity.armor_stand.place", 0.75, 0.8),
            FRAME => ("minecraft:entity.item_frame.place", 1.0, 1.0),
            GLOW => ("minecraft:entity.glow_item_frame.place", 1.0, 1.0),
            _ => ("minecraft:entity.painting.place", 1.0, 1.0),
        };
        self.add_decor(decor);
        self.sound_at(at, sound, volume, pitch, None);
        self.consume(id, slot);
        Some(true)
    }

    /// Стоит ли в коробке игрок, существо или стойка.
    fn occupied_by_entity(&self, low: [f64; 3], high: [f64; 3]) -> bool {
        let players = self.players.values().any(|p| {
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            let own = ([x - half, y, z - half], [x + half, y + height, z + half]);
            p.game_mode != SPECTATOR && overlap(own, (low, high))
        });
        let wide = (low.map(|v| v - 4.0), high.map(|v| v + 4.0));
        players
            || self.mobs.around(wide.0, wide.1).into_iter().any(|id| {
                self.mobs.get(&id).is_some_and(|mob| {
                    overlap(mob.bounds(self.shared.kinds.get(mob.kind)), (low, high))
                })
            })
            || self.decor.around(wide.0, wide.1).into_iter().any(|id| {
                self.decor
                    .get(&id)
                    .is_some_and(|other| overlap(other.bounds(), (low, high)))
            })
    }

    /// Стойка для брони, выставленная раздатчиком.
    pub(super) fn stand_up(&mut self, at: [f64; 3], yaw: f32) {
        let uuid = self.new_uuid();
        let mut decor = Decor::new(uuid, Form::Stand(Box::default()));
        decor.position = at;
        decor.yaw = yaw;
        self.add_decor(decor);
    }

    /// Надевает вещь на стойку в коробке, если ее ячейка свободна. `worn` это место в `GEAR`.
    pub(super) fn dress_stand(
        &mut self,
        (low, high): ([f64; 3], [f64; 3]),
        worn: usize,
        stack: &Stack,
    ) -> bool {
        let wide = (low.map(|v| v - 4.0), high.map(|v| v + 4.0));
        let found = self.decor.around(wide.0, wide.1).into_iter().find(|id| {
            self.decor.get(id).is_some_and(|d| {
                let empty = match &d.form {
                    Form::Stand(stand) => {
                        stand.gear[worn].is_none() && stand.disabled & (1 << LOCK[worn]) == 0
                    }
                    _ => false,
                };
                empty && overlap(d.bounds(), (low, high))
            })
        });
        let Some(entity) = found else {
            return false;
        };
        if let Some(decor) = self.decor.get_mut(&entity)
            && let Form::Stand(stand) = &mut decor.form
        {
            stand.gear[worn] = Some(stack.clone());
        }
        self.sync_decor(entity);
        true
    }

    /// `Painting.create`: из помещающихся берется случайная самая большая.
    fn pick_painting(&mut self, uuid: u128, block: Pos, face: u8) -> Option<Form> {
        let shared = self.shared;
        let mut fitting = Vec::new();
        let mut largest = 0;
        for canvas in &shared.paintings.all {
            if !shared.paintings.placeable.contains(&canvas.id) {
                continue;
            }
            let area = canvas.width * canvas.height;
            if area < largest {
                continue;
            }
            let form = Form::Painting {
                variant: canvas.name.clone(),
                width: canvas.width,
                height: canvas.height,
            };
            let mut decor = Decor::new(uuid, form.clone());
            decor.hang(block, face);
            if !self.hangs(&decor, None) {
                continue;
            }
            if area > largest {
                largest = area;
                fitting.clear();
            }
            fitting.push(form);
        }
        if fitting.is_empty() {
            return None;
        }
        let pick = self.random.next_int_bounded(fitting.len() as i32) as usize;
        Some(fitting.swap_remove(pick))
    }

    /// Правый щелчок по рамке или стойке; `at` точка щелчка от ног сущности.
    pub(super) fn use_decor(&mut self, id: u64, entity: i32, hand: i32, at: [f64; 3]) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if player.game_mode == SPECTATOR || !self.reaches(id, entity) {
            return;
        }
        let slot = match hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        let creative = player.creative();
        let held = player.inventory[slot].clone();
        let crowded = held.as_ref().is_some_and(|s| self.map_crowded(s));
        let Some(decor) = self.decor.get_mut(&entity) else {
            return;
        };
        let position = decor.position;
        match &mut decor.form {
            Form::Frame {
                glow,
                item,
                rotation,
                fixed: false,
                ..
            } => {
                let glow = if *glow { "glow_" } else { "" };
                let sound = if item.is_some() {
                    *rotation = (*rotation + 1) % 8;
                    format!("minecraft:entity.{glow}item_frame.rotate_item")
                } else {
                    let Some(mut one) = held.filter(|_| !crowded) else {
                        return;
                    };
                    one.count = 1;
                    *item = Some(one);
                    format!("minecraft:entity.{glow}item_frame.add_item")
                };
                let added = sound.ends_with("add_item");
                decor.changed = true;
                self.sound_at(position, &sound, 1.0, 1.0, None);
                if added {
                    self.consume(id, slot);
                }
                self.sync_decor(entity);
            }
            Form::Stand(stand) => {
                let copy = stand.clone();
                let Some((gear, left)) = self.swap_gear(&copy, held, at, creative) else {
                    return;
                };
                if let Some(Form::Stand(stand)) = self.decor.get_mut(&entity).map(|d| &mut d.form) {
                    stand.gear = gear;
                }
                if let Some(decor) = self.decor.get_mut(&entity) {
                    decor.changed = true;
                }
                if let Some(player) = self.players.get_mut(&id) {
                    player.inventory[slot] = left;
                }
                self.send_inventory(id);
                self.sync_decor(entity);
            }
            _ => {}
        }
    }

    /// `ArmorStand.interact` и `swapItem`: новое снаряжение и то, что осталось в руке.
    fn swap_gear(
        &self,
        stand: &Stand,
        held: Option<Stack>,
        at: [f64; 3],
        creative: bool,
    ) -> Option<([Option<Stack>; 6], Option<Stack>)> {
        if stand.flags & MARKER != 0 {
            return None;
        }
        let table = &self.shared.item_table;
        if held
            .as_ref()
            .is_some_and(|s| table.name(s.item) == "minecraft:name_tag")
        {
            return None;
        }
        // ячейки инвентаря: голова 5, грудь 6, ноги 7, ступни 8, вторая рука 45
        let own = match held.as_ref().and_then(|s| table.equip_slot(s.item)) {
            Some(5) => 5,
            Some(6) => 4,
            Some(7) => 3,
            Some(8) => 2,
            Some(45) => 1,
            _ => MAINHAND,
        };
        let arms = stand.flags & ARMS != 0;
        let locked = |part: usize| stand.disabled & 1 << LOCK[part] != 0 || part < 2 && !arms;
        let mut gear = stand.gear.clone();
        let part = match &held {
            None => {
                let small = stand.flags & SMALL != 0;
                let height = at[1] / if small { 0.5 } else { 1.0 };
                let within = |low: f64, size: f64| height >= low && height < low + size;
                let worn = |part: usize| gear[part].is_some();
                let pick = |a: f64, b: f64| if small { a } else { b };
                let clicked = if within(0.1, pick(0.8, 0.45)) && worn(2) {
                    2
                } else if within(0.9 + pick(0.3, 0.0), pick(1.0, 0.7)) && worn(4) {
                    4
                } else if within(0.4, pick(1.0, 0.8)) && worn(3) {
                    3
                } else if height >= 1.6 && worn(5) {
                    5
                } else if !worn(MAINHAND) && worn(1) {
                    1
                } else {
                    MAINHAND
                };
                let target = if locked(clicked) { own } else { clicked };
                gear[target].as_ref()?;
                target
            }
            Some(_) if locked(own) => return None,
            Some(_) => own,
        };
        let taken = gear[part].clone();
        let bit = |offset: u32| stand.disabled & 1 << (LOCK[part] + offset) != 0;
        if taken.is_some() && bit(8) || taken.is_none() && bit(16) {
            return None;
        }
        let left = match held {
            Some(one) if creative && taken.is_none() => {
                gear[part] = Some(Stack {
                    count: 1,
                    ..one.clone()
                });
                Some(one)
            }
            Some(mut many) if many.count > 1 => {
                if taken.is_some() {
                    return None;
                }
                gear[part] = Some(Stack {
                    count: 1,
                    ..many.clone()
                });
                many.count -= 1;
                Some(many)
            }
            held => {
                gear[part] = held;
                taken
            }
        };
        Some((gear, left))
    }

    /// Достает ли игрок до сущности.
    fn reaches(&self, id: u64, entity: i32) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(decor) = self.decor.get(&entity) else {
            return false;
        };
        let (low, high) = decor.bounds();
        let eyes = super::actions::eye_position(player);
        let gap: f64 = (0..3)
            .map(|a| (low[a] - eyes[a]).max(eyes[a] - high[a]).max(0.0).powi(2))
            .sum();
        let reach: f64 = if player.creative() { 8.0 } else { 6.0 };
        player.vitals.alive() && gap <= reach * reach
    }

    /// Кристалл Края предметом (`EndCrystalItem`): на обсидиан или коренную породу с пустым
    /// местом над ней.
    fn place_crystal(&mut self, id: u64, slot: usize, clicked: Pos) -> bool {
        let data = &self.shared.world.blocks;
        let base = data.reg.name(self.block(clicked));
        let above = (clicked.0, clicked.1 + 1, clicked.2);
        let holds = matches!(base, "minecraft:obsidian" | "minecraft:bedrock");
        if !holds || !data.is_air_state(self.block(above)) {
            return false;
        }
        let low = [above.0, above.1, above.2].map(f64::from);
        let high = [low[0] + 1.0, low[1] + 2.0, low[2] + 1.0];
        if self.occupied_by_entity(low, high) {
            return false;
        }
        let uuid = self.new_uuid();
        let mut decor = Decor::new(
            uuid,
            Form::Crystal {
                beam: None,
                bottom: false,
                guarded: false,
            },
        );
        decor.position = [low[0] + 0.5, low[1], low[2] + 0.5];
        self.add_decor(decor);
        self.consume(id, slot);
        self.crystal_placed();
        true
    }

    pub(super) fn decor_position(&self, id: i32) -> Option<[f64; 3]> {
        self.decor.get(&id).map(Placed::position)
    }

    /// Кристаллы на отрезке полета снаряда.
    pub(super) fn crystals_around(
        &self,
        low: [f64; 3],
        high: [f64; 3],
    ) -> Vec<(i32, [f64; 3], [f64; 3])> {
        self.decor
            .around(low, high)
            .into_iter()
            .filter_map(|id| {
                let decor = self.decor.get(&id)?;
                let crystal = matches!(decor.form, Form::Crystal { .. });
                let (min, max) = decor.bounds();
                crystal.then_some((id, min, max))
            })
            .collect()
    }

    /// Кристалл разбит игроком `by` или кем-то еще: пропадает и взрывается, если его разбил не
    /// взрыв. Бой с драконом узнает о потере.
    pub(super) fn burst_crystal(
        &mut self,
        entity: i32,
        explode: bool,
        by: Option<u64>,
        service: &ChunkService,
    ) {
        let guarded = |d: &Decor| matches!(d.form, Form::Crystal { guarded: true, .. });
        if self.decor.get(&entity).is_none_or(guarded) {
            return;
        }
        let Some(decor) = self.decor.remove(&entity) else {
            return;
        };
        self.send_to_all(&decor.watchers, &play::remove_entities(&[entity]));
        if explode {
            let boom = Boom {
                center: decor.position,
                radius: CRYSTAL_BLAST,
                fire: false,
                decay: self.shared.rules.on(Rule::BlockExplosionDropDecay),
                cause: Cause::Explosion,
                flooded: None,
                harmless: false,
                spare_rails: false,
                gust: None,
                skull: None,
            };
            self.explode(&boom, service);
        }
        self.crystal_destroyed(entity, decor.uuid, decor.position, by);
    }

    /// Кристаллы, задевающие коробку.
    pub(super) fn crystal_uuids(&self, low: [f64; 3], high: [f64; 3]) -> Vec<u128> {
        self.crystals_around(low, high)
            .into_iter()
            .filter(|&(_, min, max)| overlap((min, max), (low, high)))
            .filter_map(|(id, ..)| Some(self.decor.get(&id)?.uuid))
            .collect()
    }

    pub(super) fn crystal_by_uuid(&self, uuid: u128) -> Option<i32> {
        let mut all = self.decor.iter();
        all.find(|(_, d)| d.uuid == uuid && matches!(d.form, Form::Crystal { .. }))
            .map(|(&id, _)| id)
    }

    /// Наводит лучи кристаллов.
    pub(super) fn aim_crystals(&mut self, crystals: &[i32], target: Option<Pos>) {
        for &id in crystals {
            let Some(decor) = self.decor.get_mut(&id) else {
                continue;
            };
            if let Form::Crystal { beam, .. } = &mut decor.form
                && *beam != target
            {
                *beam = target;
                decor.changed = true;
                self.sync_decor(id);
            }
        }
    }

    /// Кристалл на перестроенном шипе: неразрушимый, с лучом.
    pub(super) fn add_spike_crystal(&mut self, position: [f64; 3], yaw: f32, beam: Pos) {
        let uuid = self.new_uuid();
        let form = Form::Crystal {
            beam: Some(beam),
            bottom: true,
            guarded: true,
        };
        let mut decor = Decor::new(uuid, form);
        decor.position = position;
        decor.yaw = yaw;
        self.add_decor(decor);
    }

    /// Снова уязвим и без луча.
    pub(super) fn release_crystal(&mut self, id: i32) {
        self.aim_crystals(&[id], None);
        if let Some(decor) = self.decor.get_mut(&id)
            && let Form::Crystal { guarded, .. } = &mut decor.form
        {
            *guarded = false;
        }
    }

    /// Убирает кристалл без взрыва и без вестей бою.
    pub(super) fn discard_crystal(&mut self, id: i32) {
        if let Some(decor) = self.decor.remove(&id) {
            self.send_to_all(&decor.watchers, &play::remove_entities(&[id]));
        }
    }

    /// Удар игрока по украшению. `false`, если это не оно.
    pub(super) fn hit_decor(&mut self, id: u64, entity: i32, service: &ChunkService) -> bool {
        if self.decor.get(&entity).is_none() {
            return false;
        }
        let Some(player) = self.players.get(&id) else {
            return true;
        };
        if matches!(player.game_mode, ADVENTURE | SPECTATOR)
            || player.won
            || !player.vitals.alive()
            || player.vitals.loading > 0
            || !self.reaches(id, entity)
        {
            return true;
        }
        let creative = player.creative();
        let now = self.game_time;
        let Some(decor) = self.decor.get_mut(&entity) else {
            return true;
        };
        let (position, block) = (decor.position, decor.block);
        match &mut decor.form {
            Form::Frame { fixed: true, .. } if !creative => {}
            Form::Frame {
                glow,
                item,
                chance,
                rotation,
                ..
            } if item.is_some() => {
                // первый удар только выбивает предмет
                let glow = if *glow { "glow_" } else { "" };
                let chance = *chance;
                *rotation = 0;
                let item = item.take();
                decor.changed = true;
                let sound = format!("minecraft:entity.{glow}item_frame.remove_item");
                self.sound_at(position, &sound, 1.0, 1.0, None);
                if let Some(item) = &item {
                    self.unframe_map(item, block, entity);
                }
                if let Some(item) = item.filter(|_| !creative)
                    && self.shared.rules.on(Rule::EntityDrops)
                    && self.random.next_float() < chance
                {
                    self.shed(entity, item);
                }
                self.sync_decor(entity);
            }
            Form::Crystal { .. } => self.burst_crystal(entity, true, Some(id), service),
            Form::Stand(stand) => {
                if decor.invisible || stand.flags & MARKER != 0 {
                    return true;
                }
                if !creative && now - stand.hit_at > 5 {
                    stand.hit_at = now;
                    let watchers = decor.watchers.clone();
                    self.send_to_all(&watchers, &play::entity_event(entity, SHAKE));
                } else {
                    self.shatter(entity, !creative);
                }
            }
            _ => self.shatter(entity, !creative),
        }
        true
    }

    /// Добыча висящего вываливается перед ним.
    fn shed(&mut self, entity: i32, stack: Stack) {
        let Some(decor) = self.decor.get(&entity) else {
            return;
        };
        let step = STEPS[usize::from(decor.facing)];
        let mut at = decor.position;
        if decor.hanging() {
            at[0] += f64::from(step[0]) * 0.15;
            at[2] += f64::from(step[2]) * 0.15;
        } else {
            at[1] += 1.0;
        }
        let mut side = || self.random.next_double() * 0.2 - 0.1;
        let velocity = [side(), 0.2, side()];
        self.drop_item(at, velocity, stack, 10);
    }

    /// Украшение сломано; `drops`, если оставляет после себя вещи.
    pub(super) fn shatter(&mut self, entity: i32, drops: bool) {
        let Some(decor) = self.decor.get(&entity).cloned() else {
            return;
        };
        let sound = match decor.form {
            Form::Frame { glow: false, .. } => "minecraft:entity.item_frame.break",
            Form::Frame { glow: true, .. } => "minecraft:entity.glow_item_frame.break",
            Form::Painting { .. } => "minecraft:entity.painting.break",
            Form::Stand(_) => "minecraft:entity.armor_stand.break",
            // кристалл не ломается, а взрывается: см. `burst_crystal`
            Form::Crystal { .. } => return,
        };
        self.sound_at(decor.position, sound, 1.0, 1.0, None);
        if let Form::Frame {
            item: Some(item), ..
        } = &decor.form
        {
            self.unframe_map(item, decor.block, entity);
        }
        if drops && self.shared.rules.on(Rule::EntityDrops) {
            let mut left = Vec::new();
            if let Ok(item) = self.shared.registries.id("item", decor.form.name()) {
                left.push(Stack::new(item, 1));
            }
            match &decor.form {
                Form::Frame { item, chance, .. } => {
                    if let Some(item) = item
                        && self.random.next_float() < *chance
                    {
                        left.push(item.clone());
                    }
                }
                Form::Stand(stand) => left.extend(stand.gear.iter().flatten().cloned()),
                Form::Painting { .. } | Form::Crystal { .. } => {}
            }
            for stack in left {
                self.shed(entity, stack);
            }
        }
        if let Some(decor) = self.decor.remove(&entity) {
            self.send_to_all(&decor.watchers, &play::remove_entities(&[entity]));
        }
    }

    /// Взрыв сметает все, что не защищено.
    pub(super) fn blast_decor(&mut self, center: [f64; 3], radius: f64, service: &ChunkService) {
        let low = center.map(|v| v - radius);
        let high = center.map(|v| v + radius);
        for entity in self.decor.around(low, high) {
            let Some(decor) = self.decor.get(&entity) else {
                continue;
            };
            let square: f64 = (0..3)
                .map(|a| (decor.position[a] - center[a]).powi(2))
                .sum();
            let guarded = match &decor.form {
                Form::Frame { fixed, .. } => *fixed,
                Form::Stand(stand) => decor.invisible || stand.flags & MARKER != 0,
                Form::Painting { .. } => false,
                Form::Crystal { guarded, .. } => *guarded,
            };
            if square <= radius * radius && !guarded {
                if matches!(decor.form, Form::Crystal { .. }) {
                    self.burst_crystal(entity, false, None, service);
                } else {
                    self.shatter(entity, true);
                }
            }
        }
    }

    /// Опора висящего, падение стоек и рассылка тем, кто подошел или отошел.
    pub(super) fn tick_decor(&mut self, service: &ChunkService) {
        if self.decor.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.decor.keys().copied().collect();
        for id in ids {
            let turn = self.ticks + i64::from(id);
            let Some(decor) = self.decor.get(&id) else {
                continue;
            };
            // без соседних чанков опору не видно: проверять нечем
            let live = self.running && ticking(&self.slots, chunk_of(decor.position));
            if live && decor.hanging() {
                if turn % CHECK == 0 && !self.hangs(decor, Some(id)) {
                    self.shatter(id, true);
                    continue;
                }
            } else if live && matches!(decor.form, Form::Stand(_)) {
                self.drop_stand(id);
            } else if live {
                self.light_under(id, service);
            }
            if turn % 10 == 0 {
                self.sync_decor(id);
                if live && let Some((item, frame)) = self.framed_map(id) {
                    self.show_framed_map(&item, frame);
                }
            }
        }
    }

    /// Карта в рамке и где она висит.
    fn framed_map(&self, id: i32) -> Option<(Stack, Frame)> {
        let decor = self.decor.get(&id)?;
        let Form::Frame {
            item: Some(item), ..
        } = &decor.form
        else {
            return None;
        };
        crate::maps::map_id(&self.shared.item_table, item)?;
        // `Direction.get2DDataValue` на 90: юг 0, запад 90, север 180, восток 270, пол и потолок -90
        let rotation = match decor.facing {
            3 => 0,
            4 => 90,
            2 => 180,
            5 => 270,
            _ => -90,
        };
        let frame = Frame {
            pos: decor.block,
            rotation,
            entity: id,
        };
        Some((item.clone(), frame))
    }

    /// В Крае под кристаллом всегда горит огонь.
    fn light_under(&mut self, id: i32, service: &ChunkService) {
        let Some(decor) = self.decor.get(&id) else {
            return;
        };
        let at = decor.position.map(|v| v.floor() as i32);
        let at = (at[0], at[1], at[2]);
        let data = &self.shared.world.blocks;
        if self.dimension.id != Dimension::END.id || !data.is_air_state(self.block(at)) {
            return;
        }
        let random = &mut self.random;
        let result = service.edit((at.0 >> 4, at.2 >> 4), |view| {
            placement::kindle(data, view, at, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Стойка без опоры падает.
    fn drop_stand(&mut self, id: i32) {
        let Some(decor) = self.decor.get(&id) else {
            return;
        };
        let Form::Stand(stand) = &decor.form else {
            return;
        };
        if stand.weightless || stand.flags & MARKER != 0 {
            return;
        }
        // стоящую проверяем изредка: опора пропадает не часто
        if stand.fall == 0.0 && (self.game_time + i64::from(id)) % 4 != 0 {
            return;
        }
        let fall = (stand.fall - 0.08) * 0.98;
        let (low, high) = decor.bounds();
        let moved = self.collide(low, high, [0.0, fall, 0.0])[1];
        let Some(mut decor) = self.decor.remove(&id) else {
            return;
        };
        if let Form::Stand(stand) = &mut decor.form {
            // на опоре скорость гаснет
            stand.fall = if moved > fall { 0.0 } else { fall };
        }
        if moved < -1.0e-4 {
            decor.position[1] += moved;
            let packet = play::entity_position_sync(
                id,
                decor.position,
                [0.0, fall, 0.0],
                (decor.yaw, 0.0),
                false,
            );
            self.send_to_all(&decor.watchers, &packet);
        }
        self.decor.insert(id, decor);
    }

    /// Кто видит украшение и что ему слать.
    pub(super) fn sync_decor(&mut self, id: i32) {
        let shared = self.shared;
        let limit = shared.config.view_distance.max(2);
        let Some(decor) = self.decor.get_mut(&id) else {
            return;
        };
        let chunk = chunk_of(decor.position);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let range = 160.0_f64.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - decor.position[0];
                let dz = p.position[2] - decor.position[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        for viewer in decor.watchers.difference(&now) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::remove_entities(&[id]));
            }
        }
        let Ok(kind) = shared.registries.id("entity_type", decor.form.name()) else {
            return;
        };
        let gear = decor.gear();
        let data = decor.data(&shared.paintings);
        for viewer in &now {
            let Some(other) = self.players.get(viewer) else {
                continue;
            };
            let known = decor.watchers.contains(viewer);
            if known && !decor.changed {
                continue;
            }
            other.out.packet(play::bundle_delimiter());
            if !known {
                // висящее клиент ставит по клетке и стороне
                let hanging = decor.hanging();
                let block = [decor.block.0, decor.block.1, decor.block.2].map(f64::from);
                let pitch = if hanging { pitch_of(decor.facing) } else { 0.0 };
                other.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: decor.uuid,
                    kind,
                    position: if hanging { block } else { decor.position },
                    velocity: [0.0; 3],
                    pitch: super::entities::angle(pitch),
                    yaw: super::entities::angle(decor.yaw),
                    head_yaw: super::entities::angle(decor.yaw),
                    data: if hanging { i32::from(decor.facing) } else { 0 },
                }));
            }
            other.out.packet(play::set_entity_data(id, &data));
            if !gear.is_empty() {
                other.out.packet(play::set_equipment(id, &gear));
            }
            other.out.packet(play::bundle_delimiter());
        }
        decor.watchers = now;
        decor.changed = false;
    }
}

/// `Mth.wrapDegrees`.
fn wrap(degrees: f32) -> f32 {
    let turned = degrees % 360.0;
    if turned >= 180.0 {
        turned - 360.0
    } else if turned < -180.0 {
        turned + 360.0
    } else {
        turned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Записанное читается обратно без потерь: висящее по клетке и стороне, стойка с позой и
    /// вещами.
    #[test]
    fn records_read_back_as_written() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let table = Items::load(&data, &registries).unwrap();
        let paintings = Paintings::load(&data, &registries);
        let item = |name: &str| Stack::new(registries.id("item", name).unwrap(), 1);

        let mut stand = Stand {
            flags: SMALL | ARMS | NO_PLATE,
            disabled: 3,
            health: 7.5,
            ..Stand::default()
        };
        stand.pose[0] = [10.0, -5.0, 0.5];
        stand.gear[5] = Some(item("minecraft:iron_helmet"));
        let mut standing = Decor::new(1, Form::Stand(Box::new(stand)));
        standing.position = [1.5, 64.0, -2.5];
        standing.yaw = 90.0;

        let mut framed = Decor::new(
            2,
            Form::Frame {
                glow: true,
                item: Some(item("minecraft:diamond")),
                rotation: 5,
                chance: 0.5,
                fixed: true,
            },
        );
        framed.hang((3, 70, -4), 4);
        framed.invisible = true;

        let canvas = paintings.find("minecraft:kebab").unwrap();
        let form = Form::Painting {
            variant: canvas.name.clone(),
            width: canvas.width,
            height: canvas.height,
        };
        let mut painted = Decor::new(3, form);
        painted.hang((-8, 80, 9), 2);

        for decor in [standing, framed, painted] {
            let record = decor.save(&table);
            let again = Decor::load(&record, decor.uuid, &table, &paintings).unwrap();
            assert_eq!(again.save(&table), record);
            assert_eq!(again.position, decor.position);
        }
        assert!(paintings.placeable.len() > 20);
    }

    #[test]
    fn a_frame_lies_flat_on_its_wall() {
        // на южной стороне стены: пластина у северной грани клетки
        let (low, high) = plate((0, 0, 0), 3, 1, 1, true);
        assert_eq!(low, [0.125, 0.125, 0.0]);
        assert_eq!(high, [0.875, 0.875, 0.0625]);
        let (low, high) = plate((0, 0, 0), 1, 1, 1, true);
        assert_eq!(low, [0.125, 0.0, 0.125]);
        assert_eq!(high, [0.875, 0.0625, 0.875]);
    }

    #[test]
    fn an_even_painting_shifts_left_and_up() {
        let (low, high) = plate((0, 0, 0), 3, 2, 2, false);
        assert_eq!(low, [0.0, 0.0, 0.0]);
        assert_eq!(high, [2.0, 2.0, 0.0625]);
    }
}
