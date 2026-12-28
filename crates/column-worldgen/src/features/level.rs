//! Область генерации фич: чанки вокруг центрального и доступ к блокам, высотам и биомам.
//!
//! Повторяет поведение `WorldGenRegion` на стадии FEATURES: запись разрешена в радиусе одного
//! чанка от центра, карты высот `*_WG` замораживаются после карверов, "живые" карты
//! (`OCEAN_FLOOR`, `WORLD_SURFACE`, `MOTION_BLOCKING*`) всегда соответствуют текущим блокам.

use super::climate::{BiomeClimates, Precipitation};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::FRandom;
use super::providers::Vertical;
use super::tree::shape::update_shape;
use crate::biome_source::BiomeLookup;
use crate::blocks::{BlockRegistry, StateId};
use crate::collision::Collision;
use crate::data::{DataDir, Result};
use crate::day::{DayCycle, Daytime};
use crate::dimension::Dimension;
use crate::light::ChunkLight;
use crate::nbt::Tag;
use crate::noise_chunk::{AnyRandom, Factory};
use crate::paged::Paged;
use crate::ticks::{self, SavedTick};

/// Флаги состояния блока из `derived/block_flags.txt` (считаются кодом ванили).
pub mod flag {
    pub const AIR: u64 = 1;
    pub const BLOCKS_MOTION: u64 = 1 << 1;
    pub const FLUID: u64 = 1 << 2;
    pub const SOLID: u64 = 1 << 3;
    pub const REPLACEABLE: u64 = 1 << 4;
    pub const CAN_OCCLUDE: u64 = 1 << 5;
    pub const WATER: u64 = 1 << 6;
    pub const LAVA: u64 = 1 << 7;
    pub const SOURCE: u64 = 1 << 8;
    pub const STURDY_UP: u64 = 1 << 9;
    pub const STURDY_DOWN: u64 = 1 << 10;
    pub const SOLID_RENDER: u64 = 1 << 11;
    pub const FULL_COLLISION: u64 = 1 << 12;
    pub const BLOCK_ENTITY: u64 = 1 << 13;
    pub const COLLISION_UP: u64 = 1 << 14;
    pub const STURDY_NORTH: u64 = 1 << 20;
    pub const STURDY_SOUTH: u64 = 1 << 21;
    pub const STURDY_WEST: u64 = 1 << 22;
    pub const STURDY_EAST: u64 = 1 << 23;
    pub const FLUID_FULL: u64 = 1 << 24;
    /// Коллизия имеет полную верхнюю грань (`isFaceFull(collisionShape, UP)`).
    pub const COLLISION_FULL_UP: u64 = 1 << 31;
    /// Грань блока полная (опорная форма или коллизия): вниз, вверх, север, юг, запад, восток.
    pub const FACE_FULL: [u64; 6] = [1 << 25, 1 << 26, 1 << 27, 1 << 28, 1 << 29, 1 << 30];
    /// `isFaceSturdy(UP, CENTER)` и `isFaceSturdy(DOWN, CENTER)`.
    pub const STURDY_UP_CENTER: u64 = 1 << 32;
    pub const STURDY_DOWN_CENTER: u64 = 1 << 33;
    /// Состояние получает случайные тики (`isRandomlyTicking`).
    pub const RANDOM_TICKS: u64 = 1 << 53;
    /// Коллизия не пропускает каплю сталактита (пересекает столбик 4x4 посреди клетки).
    pub const BLOCKS_DRIP: u64 = 1 << 54;
    /// Проводит сигнал редстоуна (`isRedstoneConductor`).
    pub const CONDUCTOR: u64 = 1 << 55;
    /// Пропускает небесный свет вниз (`propagatesSkylightDown`).
    pub const PROPAGATES_SKYLIGHT: u64 = 1 << 56;
    /// Лава может поджечь блок (`ignitedByLava`).
    pub const IGNITED_BY_LAVA: u64 = 1 << 57;
    /// Душит голову внутри (`isSuffocating`).
    pub const SUFFOCATING: u64 = 1 << 58;
    /// Два бита реакции на поршень: 0 двигается, 1 ломается, 2 не двигается, 3 только толкается.
    pub const PUSH_SHIFT: u32 = 59;
    pub const UNBREAKABLE: u64 = 1 << 62;
    /// Блок, который ищут жители (`PoiType`): рабочее место, изголовье кровати или колокол.
    /// В файле флагов такого бита нет, он ставится при загрузке.
    pub const POI: u64 = 1 << 63;
    /// Опорная (`SupportType.FULL`) грань блока в направлении `d`.
    pub fn sturdy_face(d: (i32, i32, i32)) -> u64 {
        match d {
            (0, 1, 0) => STURDY_UP,
            (0, -1, 0) => STURDY_DOWN,
            (0, 0, -1) => STURDY_NORTH,
            (0, 0, 1) => STURDY_SOUTH,
            (-1, 0, 0) => STURDY_WEST,
            _ => STURDY_EAST,
        }
    }
    /// Окклюзионная форма грани занимает весь блок (`isShapeFullBlock(getFaceOcclusionShape(dir))`):
    /// вниз, вверх, север, юг, запад, восток.
    pub const OCCLUDES: [u64; 6] = [1 << 34, 1 << 35, 1 << 36, 1 << 37, 1 << 38, 1 << 39];
    /// Нижняя грань коллизии закрывает тестовую форму стены (`WallBlock.isCovered`): столб, север, восток, юг, запад.
    pub const COVERS_WALL_TEST: [u64; 5] = [1 << 40, 1 << 41, 1 << 42, 1 << 43, 1 << 44];
    /// Огонь может гореть на блоке соседа (`FireBlock.canBurn`: шанс возгорания больше нуля).
    pub const FLAMMABLE: u64 = 1 << 45;
    /// `isFaceSturdy(UP, RIGID)`: края верхней грани (рельсы, повторители, плиты нажима).
    pub const STURDY_UP_RIGID: u64 = 1 << 46;
    /// Номер инструмента нотного блока в порядке `NoteBlockInstrument` (пять бит).
    pub const INSTRUMENT_SHIFT: u32 = 47;
    /// Инструмент слышен, когда блок стоит над нотным (`worksAboveNoteBlock`).
    pub const ABOVE_NOTE: u64 = 1 << 52;
}

/// Окисление меди (`ChangeOverTimeBlock`).
#[derive(Clone, Copy)]
pub struct Weathering {
    /// Стадия: от нетронутой 0 до окисленной 3.
    pub age: u8,
    /// Множитель шанса (`getChanceModifier`).
    pub chance: f32,
    /// Номер блока следующей стадии.
    pub next: Option<u32>,
}

/// Строки `derived/fire.txt`: `block имя воспламенение выгорание` и `burnout биом`.
type FireTables = (HashMap<u32, (i32, i32)>, Vec<String>);

fn parse_fire(text: &str, reg: &BlockRegistry) -> Result<FireTables> {
    let (mut blocks, mut burnout) = (HashMap::new(), Vec::new());
    for line in text.lines() {
        let bad = || format!("fire: {line}");
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            ["block", name, ignite, burn] => {
                let odds = (
                    ignite.parse().map_err(|_| bad())?,
                    burn.parse().map_err(|_| bad())?,
                );
                blocks.insert(reg.block_index(name).ok_or_else(bad)?, odds);
            }
            // биомы в чанках называются без пространства имен
            ["burnout", biome] => {
                let name = biome.strip_prefix("minecraft:").ok_or_else(bad)?;
                burnout.push(name.to_string());
            }
            _ => return Err(bad()),
        }
    }
    Ok((blocks, burnout))
}

/// Четвертый столбец `mining.txt`: стойкость блока к взрыву.
fn parse_resistance(text: &str, reg: &BlockRegistry) -> Result<HashMap<u32, f32>> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let bad = || format!("mining: {line}");
        let mut parts = line.split_whitespace();
        let name = parts.next().ok_or_else(bad)?;
        let value = parts.nth(2).and_then(|v| v.parse().ok()).ok_or_else(bad)?;
        if let Some(block) = reg.block_index(name) {
            out.insert(block, value);
        }
    }
    Ok(out)
}

/// Звук постановки блока (`SoundType.getPlaceSound`).
pub struct PlaceSound {
    pub name: String,
    pub volume: f32,
    pub pitch: f32,
}

/// Строки `derived/sounds.txt`: `блок звук громкость высота`.
fn parse_sounds(text: &str, reg: &BlockRegistry) -> Result<HashMap<u32, PlaceSound>> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let bad = || format!("sounds: {line}");
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [block, name, volume, pitch] = fields[..] else {
            return Err(bad());
        };
        let sound = PlaceSound {
            name: name.to_string(),
            volume: volume.parse().map_err(|_| bad())?,
            pitch: pitch.parse().map_err(|_| bad())?,
        };
        if let Some(block) = reg.block_index(block) {
            out.insert(block, sound);
        }
    }
    Ok(out)
}

/// Строки `derived/weathering.txt`: `блок возраст множитель следующий`.
fn parse_weathering(text: &str, reg: &BlockRegistry) -> Result<HashMap<u32, Weathering>> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let bad = || format!("weathering: {line}");
        let f: Vec<&str> = line.split_whitespace().collect();
        let [name, age, chance, next] = f[..] else {
            return Err(bad());
        };
        let next = match next {
            "-" => None,
            other => Some(reg.block_index(other).ok_or_else(bad)?),
        };
        let entry = Weathering {
            age: age.parse().map_err(|_| bad())?,
            chance: chance.parse().map_err(|_| bad())?,
            next,
        };
        out.insert(reg.block_index(name).ok_or_else(bad)?, entry);
    }
    Ok(out)
}

/// Блоки `PoiTypes`, что нужны жителям.
fn wanted(reg: &BlockRegistry, state: StateId) -> bool {
    match reg.name(state) {
        "minecraft:barrel"
        | "minecraft:bell"
        | "minecraft:blast_furnace"
        | "minecraft:brewing_stand"
        | "minecraft:cartography_table"
        | "minecraft:cauldron"
        | "minecraft:composter"
        | "minecraft:fletching_table"
        | "minecraft:grindstone"
        | "minecraft:lava_cauldron"
        | "minecraft:lectern"
        | "minecraft:loom"
        | "minecraft:powder_snow_cauldron"
        | "minecraft:smithing_table"
        | "minecraft:smoker"
        | "minecraft:stonecutter"
        | "minecraft:water_cauldron"
        | "minecraft:bee_nest"
        | "minecraft:beehive"
        | "minecraft:lodestone"
        | "minecraft:nether_portal"
        | "minecraft:test_instance_block" => true,
        name if name.ends_with("lightning_rod") => true,
        name => name.ends_with("_bed") && reg.property(state, "part") == Some("head"),
    }
}

/// Общие данные блоков для фич: реестр, флаги и кэш тегов.
pub struct BlockData {
    pub reg: Arc<BlockRegistry>,
    flags: Vec<u64>,
    /// Для каждого состояния: отражения (лево-право, перед-зад) и повороты (90, 180, 270) ванили.
    transforms: Vec<[StateId; 5]>,
    /// Затухание света и формы граней окклюзии.
    light: crate::light::LightTables,
    /// Коробки коллизии.
    pub collision: Collision,
    /// Коробки контура: по ним попадает луч взгляда.
    pub outline: Collision,
    data: DataDir,
    tags: Mutex<HashMap<String, Arc<Vec<bool>>>>,
    leaves: Vec<bool>,
    /// Расстояние до ствола, известное соседним листьям; [`NO_DISTANCE`] у прочих блоков.
    leaf_distance: Vec<u8>,
    weathering: HashMap<u32, Weathering>,
    /// Горючесть по номеру блока: охотно ли вспыхивает рядом и быстро ли сгорает.
    fire: HashMap<u32, (i32, i32)>,
    /// Стойкость к взрыву по номеру блока.
    resistance: HashMap<u32, f32>,
    /// Звуки постановки по номеру блока.
    place_sounds: HashMap<u32, PlaceSound>,
    /// Биомы, где огонь выгорает быстрее.
    burnout: Vec<String>,
    /// Климат биомов: что и где идет с неба.
    pub climates: BiomeClimates,
    day: DayCycle,
    water_block: u32,
    lava_block: u32,
    /// Блоки, что ждут постобработки после генерации, и сдвиг пометки по высоте.
    post_process: [(u32, i32); 4],
    pub air: StateId,
    pub bedrock: StateId,
    /// Наибольшая стопка по имени предмета: по ней компаратор считает заполненность. Таблицу
    /// предметов кладет сервер.
    pub stack_limits: std::sync::OnceLock<HashMap<String, i32>>,
    /// Сигнал компаратора проигрывателя по имени пластинки; заполняет сервер.
    pub record_signals: std::sync::OnceLock<HashMap<String, u8>>,
}

impl BlockData {
    pub fn load(data: &DataDir) -> Result<Self> {
        let reg = BlockRegistry::vanilla(data)?;
        let text = data.derived("block_flags")?;
        let flags: Vec<u64> = text
            .lines()
            .map(|l| u64::from_str_radix(l.trim(), 16).map_err(|e| e.to_string()))
            .collect::<Result<_>>()?;
        if flags.len() != reg.state_count() {
            return Err(format!(
                "block_flags: {} строк, состояний {}",
                flags.len(),
                reg.state_count()
            ));
        }
        let mut flags = flags;
        for (state, bits) in flags.iter_mut().enumerate() {
            if wanted(&reg, state as StateId) {
                *bits |= flag::POI;
            }
        }
        let transforms: Vec<[StateId; 5]> = data
            .derived("state_transforms")?
            .lines()
            .map(|l| {
                let mut it = l
                    .split_whitespace()
                    .map(|v| v.parse::<StateId>().map_err(|e| e.to_string()));
                let mut next = || {
                    it.next()
                        .ok_or_else(|| "state_transforms: короткая строка".to_string())
                        .and_then(|r| r)
                };
                Ok([next()?, next()?, next()?, next()?, next()?])
            })
            .collect::<Result<_>>()?;
        if transforms.len() != reg.state_count() {
            return Err(format!(
                "state_transforms: {} строк, состояний {}",
                transforms.len(),
                reg.state_count()
            ));
        }
        let light = crate::light::LightTables::parse(
            &data.derived("light_data")?,
            &data.derived("light_shapes")?,
            &flags,
        )?;
        let collision = Collision::parse(&data.derived("collision")?, reg.state_count())?;
        let outline = Collision::parse(&data.derived("outline")?, reg.state_count())?;
        let leaves = (0..reg.state_count())
            .map(|s| reg.block_of(s as StateId).kind.ends_with("leaves"))
            .collect();
        let weathering = parse_weathering(&data.derived("weathering")?, &reg)?;
        let day = DayCycle::parse(&data.derived("day_cycle")?)?;
        let (fire, burnout) = parse_fire(&data.derived("fire")?, &reg)?;
        let resistance = parse_resistance(&data.derived("mining")?, &reg)?;
        let place_sounds = parse_sounds(&data.derived("sounds")?, &reg)?;
        // `postProcess` в `Blocks`: у грибов это сам блок, у песка душ и магмы блок над ним
        let marked = |name: &str, up: i32| -> Result<(u32, i32)> {
            Ok((
                reg.block_index(name).ok_or_else(|| format!("нет {name}"))?,
                up,
            ))
        };
        let post_process = [
            marked("minecraft:brown_mushroom", 0)?,
            marked("minecraft:red_mushroom", 0)?,
            marked("minecraft:soul_sand", 1)?,
            marked("minecraft:magma_block", 1)?,
        ];
        let mut loaded = Self {
            leaf_distance: Vec::new(),
            weathering,
            fire,
            burnout,
            resistance,
            place_sounds,
            climates: BiomeClimates::load(data)?,
            day,
            post_process,
            stack_limits: Default::default(),
            record_signals: Default::default(),
            water_block: reg.block_index("minecraft:water").ok_or("нет water")?,
            lava_block: reg.block_index("minecraft:lava").ok_or("нет lava")?,
            bedrock: reg
                .default_state("minecraft:bedrock")
                .ok_or("нет bedrock")?,
            leaves,
            air: reg.default_state("minecraft:air").ok_or("нет air")?,
            reg,
            flags,
            transforms,
            light,
            collision,
            outline,
            data: data.clone(),
            tags: Mutex::new(HashMap::new()),
        };
        let logs = loaded.tag("minecraft:prevents_nearby_leaf_decay")?;
        loaded.leaf_distance = (0..loaded.reg.state_count())
            .map(|s| {
                if logs[s] {
                    return 0;
                }
                let distance = loaded.reg.property(s as StateId, "distance");
                distance
                    .filter(|_| loaded.leaves[s])
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(NO_DISTANCE)
            })
            .collect();
        Ok(loaded)
    }

    /// `LeavesBlock.getOptionalDistanceAt`: бревна дают ноль, листья свое расстояние.
    #[inline]
    pub fn leaf_distance(&self, state: StateId) -> Option<u8> {
        Some(self.leaf_distance[state as usize]).filter(|&d| d != NO_DISTANCE)
    }

    /// Окисление блока с номером `block`, если это медь без воска.
    pub fn weathering(&self, block: u32) -> Option<Weathering> {
        self.weathering.get(&block).copied()
    }

    /// `(igniteOdds, burnOdds)` из `FireBlock`; залитое водой не горит.
    pub fn fire_odds(&self, state: StateId) -> (i32, i32) {
        match self.fire.get(&self.reg.block_index_of(state)) {
            Some(&odds) if self.reg.property(state, "waterlogged") != Some("true") => odds,
            _ => (0, 0),
        }
    }

    /// `INCREASED_FIRE_BURNOUT` биома.
    pub fn fire_burns_faster(&self, biome: &str) -> bool {
        self.burnout.iter().any(|b| b == biome)
    }

    /// Значения по времени суток.
    pub fn daytime(&self, day_time: i64) -> Daytime {
        self.day.at(day_time)
    }

    #[inline]
    pub fn has(&self, state: StateId, mask: u64) -> bool {
        self.flags[state as usize] & mask != 0
    }

    /// Результат `mirror`/`rotate` ванили для состояния (индекс вида преобразования см. `transforms`).
    #[inline]
    pub fn transform(&self, state: StateId, kind: usize) -> StateId {
        self.transforms[state as usize][kind]
    }

    pub fn light(&self) -> &crate::light::LightTables {
        &self.light
    }

    pub fn place_sound(&self, state: StateId) -> Option<&PlaceSound> {
        self.place_sounds.get(&self.reg.block_index_of(state))
    }

    #[inline]
    /// `getExplosionResistance` блока; у жидкости свое значение.
    pub fn resistance(&self, state: StateId) -> f32 {
        let block = self.reg.block_index_of(state);
        self.resistance.get(&block).copied().unwrap_or(0.0)
    }

    pub fn flags(&self, state: StateId) -> u64 {
        self.flags[state as usize]
    }

    pub fn light_emission(&self, state: StateId) -> u32 {
        (self.flags[state as usize] >> 16 & 15) as u32
    }

    /// Таблица принадлежности состояний тегу блоков (`#ns:имя` или `ns:имя`).
    pub fn tag(&self, name: &str) -> Result<Arc<Vec<bool>>> {
        let name = name.trim_start_matches('#').to_string();
        if let Some(t) = self.tags.lock().unwrap().get(&name) {
            return Ok(t.clone());
        }
        let blocks = self.data.block_tag(&name)?;
        let set: BTreeSet<u32> = blocks
            .iter()
            .filter_map(|b| self.reg.block_index(b))
            .collect();
        let table: Vec<bool> = (0..self.reg.state_count())
            .map(|s| set.contains(&self.reg.block_index_of(s as StateId)))
            .collect();
        let table = Arc::new(table);
        self.tags.lock().unwrap().insert(name, table.clone());
        Ok(table)
    }

    pub fn state(&self, text: &str) -> Result<StateId> {
        self.reg.parse_state(text)
    }

    pub fn state_json(&self, v: &Value) -> Result<StateId> {
        self.reg.state_from_json(v)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Heightmap {
    WorldSurfaceWg,
    WorldSurface,
    OceanFloorWg,
    OceanFloor,
    MotionBlocking,
    MotionBlockingNoLeaves,
}

impl Heightmap {
    /// Подходит ли блок под карту.
    pub fn matches(self, state: StateId, data: &BlockData) -> bool {
        let f = data.flags(state);
        match self {
            Self::WorldSurfaceWg | Self::WorldSurface => f & flag::AIR == 0,
            Self::OceanFloorWg | Self::OceanFloor => f & flag::BLOCKS_MOTION != 0,
            Self::MotionBlocking => f & (flag::BLOCKS_MOTION | flag::FLUID) != 0,
            Self::MotionBlockingNoLeaves => {
                f & (flag::BLOCKS_MOTION | flag::FLUID) != 0 && !data.is_leaves(state)
            }
        }
    }

    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "WORLD_SURFACE_WG" => Self::WorldSurfaceWg,
            "WORLD_SURFACE" => Self::WorldSurface,
            "OCEAN_FLOOR_WG" => Self::OceanFloorWg,
            "OCEAN_FLOOR" => Self::OceanFloor,
            "MOTION_BLOCKING" => Self::MotionBlocking,
            "MOTION_BLOCKING_NO_LEAVES" => Self::MotionBlockingNoLeaves,
            other => return Err(format!("неизвестная карта высот {other}")),
        })
    }

    fn index(self) -> usize {
        match self {
            Self::WorldSurfaceWg => 0,
            Self::WorldSurface => 1,
            Self::OceanFloorWg => 2,
            Self::OceanFloor => 3,
            Self::MotionBlocking => 4,
            Self::MotionBlockingNoLeaves => 5,
        }
    }

    fn is_wg(self) -> bool {
        matches!(self, Self::WorldSurfaceWg | Self::OceanFloorWg)
    }
}

fn has_tick(ticks: &[SavedTick], pos: (i32, i32, i32), block: u32) -> bool {
    ticks.iter().any(|t| t.pos == pos && t.block == block)
}

const UNKNOWN: i16 = i16::MIN;
const NO_DISTANCE: u8 = u8::MAX;

/// Чанк области: блоки и карты высот (первое свободное `y` в колонке).
#[derive(Clone)]
pub struct ChunkData {
    pub x: i32,
    pub z: i32,
    /// Индекс `((y - min_y) << 8) | (z << 4) | x`.
    pub blocks: Paged<StateId>,
    /// Биомы по четвертям, индекс `(qy << 4) | (qz << 2) | qx` от низа мира (стадия BIOMES). Пусто,
    /// пока не заполнено.
    pub biomes: Arc<Vec<&'static str>>,
    heights: [[i16; 256]; 6],
    /// Число не-воздушных блоков в каждой секции (`LevelChunkSection.nonEmptyBlockCount`):
    /// в секции без них любое чтение дает воздух, даже если там лежит `cave_air`.
    non_air: Vec<u16>,
    /// Число блоков со случайными тиками в каждой секции (`tickingBlockCount`).
    random: Vec<u16>,
    /// Число блоков с жидкостью в каждой секции (пакет чанка называет его клиенту).
    fluid: Vec<u16>,
    /// Клетки с блоками, у которых есть блок-сущность: чтобы их не искать перебором чанка.
    entities: std::collections::BTreeSet<u32>,
    /// Клетки с рабочими местами, изголовьями кроватей и колоколами.
    poi: std::collections::BTreeSet<u32>,
    /// Позиции для постобработки по секциям (`markPosForPostProcessing`).
    pub post_process: Vec<Vec<u16>>,
    /// Отложенные тики блоков (`ProtoChunk.getBlockTicks`) в порядке постановки. У готового чанка
    /// в службе они живут в ее очереди и попадают сюда при сохранении.
    pub block_ticks: Vec<SavedTick>,
    /// Тики жидкостей: то же самое, но вместо блока номер типа из [`crate::fluid`].
    pub fluid_ticks: Vec<SavedTick>,
    /// Таблицы добычи блоков-сущностей: позиция -> (таблица, зерно).
    pub loot: std::collections::HashMap<(i32, i32, i32), (String, i64)>,
    /// Данные блоков-сущностей из шаблонов построек: позиция -> NBT.
    pub block_entity_nbt:
        std::collections::HashMap<(i32, i32, i32), std::sync::Arc<crate::nbt::Tag>>,
    /// Сущности, поставленные постройками и еще не оживленные сервером (записи как на диске).
    pub spawned: Vec<crate::nbt::Tag>,
    /// Свет чанка: появляется, когда все блоки области 3x3 окончательны (стадия LIGHT).
    pub light: Option<Box<crate::light::ChunkLight>>,
}

impl ChunkData {
    /// Чанк после карверов: карты `*_WG` вычисляются сейчас и больше не меняются.
    pub fn new(x: i32, z: i32, blocks: Vec<StateId>, data: &BlockData, min_y: i32) -> Self {
        let mut c = Self::from_paged(x, z, Paged::from_slice(&blocks), data);
        for col in 0..256 {
            c.heights[0][col] = c.scan(Heightmap::WorldSurfaceWg, col, data, min_y);
            c.heights[2][col] = c.scan(Heightmap::OceanFloorWg, col, data, min_y);
        }
        c
    }

    /// Чанк из готовых секций без карт высот: непосчитанные карты считаются по блокам.
    pub fn from_paged(x: i32, z: i32, blocks: Paged<StateId>, data: &BlockData) -> Self {
        let sections = blocks.len() >> 12;
        let mut chunk = Self {
            x,
            z,
            blocks,
            biomes: Arc::default(),
            heights: [[UNKNOWN; 256]; 6],
            non_air: vec![0; sections],
            random: vec![0; sections],
            fluid: vec![0; sections],
            entities: Default::default(),
            poi: Default::default(),
            post_process: vec![Vec::new(); sections],
            block_ticks: Vec::new(),
            fluid_ticks: Vec::new(),
            loot: std::collections::HashMap::new(),
            block_entity_nbt: std::collections::HashMap::new(),
            spawned: Vec::new(),
            light: None,
        };
        for section in 0..sections {
            chunk.count(section, data);
        }
        chunk
    }

    /// Счетчики секции и клетки с блок-сущностями: один проход, а секция из одного значения за
    /// один шаг.
    fn count(&mut self, section: usize, data: &BlockData) {
        let base = (section << 12) as u32;
        if let Some(state) = self.blocks.uniform(section) {
            let flags = data.flags(state);
            let all = |set: bool| if set { 4096 } else { 0 };
            self.non_air[section] = all(flags & flag::AIR == 0);
            self.random[section] = all(flags & flag::RANDOM_TICKS != 0);
            self.fluid[section] = all(flags & flag::FLUID != 0);
            if flags & flag::BLOCK_ENTITY != 0 {
                self.entities.extend(base..base + 4096);
            }
            if flags & flag::POI != 0 {
                self.poi.extend(base..base + 4096);
            }
            return;
        }
        let (mut non_air, mut random, mut fluid) = (0, 0, 0);
        for (i, &state) in self.blocks.page(section).iter().enumerate() {
            let flags = data.flags(state);
            non_air += u16::from(flags & flag::AIR == 0);
            random += u16::from(flags & flag::RANDOM_TICKS != 0);
            fluid += u16::from(flags & flag::FLUID != 0);
            if flags & (flag::BLOCK_ENTITY | flag::POI) != 0 {
                if flags & flag::BLOCK_ENTITY != 0 {
                    self.entities.insert(base + i as u32);
                }
                if flags & flag::POI != 0 {
                    self.poi.insert(base + i as u32);
                }
            }
        }
        self.non_air[section] = non_air;
        self.random[section] = random;
        self.fluid[section] = fluid;
    }

    /// Не-воздушные блоки и блоки с жидкостью в секции.
    pub fn section_counts(&self, section: usize) -> (u16, u16) {
        (self.non_air[section], self.fluid[section])
    }

    /// Номера клеток в [`ChunkData::blocks`], где стоят блоки с блок-сущностями, по возрастанию.
    pub fn entity_cells(&self) -> impl Iterator<Item = usize> + '_ {
        self.entities.iter().map(|&cell| cell as usize)
    }

    /// Клетки с рабочими местами, кроватями и колоколами, по возрастанию.
    pub fn poi_cells(&self) -> impl Iterator<Item = usize> + '_ {
        self.poi.iter().map(|&cell| cell as usize)
    }

    /// Высота (от низа мира), выше которой только воздух.
    /// В чанке один воздух (`getHighestFilledSectionIndex() == -1`).
    pub fn blank(&self) -> bool {
        self.filled_height() == 0
    }

    fn filled_height(&self) -> usize {
        let top = self.non_air.iter().rposition(|&count| count > 0);
        top.map_or(0, |section| (section + 1) * 16)
    }

    /// Высота колонки по карте `map`: первое свободное место над верхним подходящим блоком.
    pub fn top(&self, map: Heightmap, x: i32, z: i32, data: &BlockData, min_y: i32) -> i32 {
        let col = (((z & 15) << 4) | (x & 15)) as usize;
        match self.heights[map.index()][col] {
            UNKNOWN => i32::from(self.scan(map, col, data, min_y)),
            known => i32::from(known),
        }
    }

    /// Карты высот как есть, в порядке [`Heightmap`]: часть еще не посчитана, часть намеренно
    /// отстает от блоков. Без них загруженный чанк вел бы себя не так, как не выгружавшийся.
    pub fn saved_heights(&self) -> &[[i16; 256]; 6] {
        &self.heights
    }

    pub fn restore_heights(&mut self, heights: [[i16; 256]; 6]) {
        self.heights = heights;
    }

    /// Карта высот для сохранения (`x + z * 16`, от низа мира): посчитанные значения как есть,
    /// остальные по блокам.
    pub fn packed_heights(&self, map: Heightmap, data: &BlockData, min_y: i32) -> [u16; 256] {
        std::array::from_fn(|col| {
            let mut h = self.heights[map.index()][col];
            if h == UNKNOWN {
                h = self.scan(map, col, data, min_y);
            }
            (i32::from(h) - min_y) as u16
        })
    }

    /// Обратное к [`ChunkData::packed_heights`].
    pub fn set_packed_heights(&mut self, map: Heightmap, heights: &[u16; 256], min_y: i32) {
        for (saved, &h) in self.heights[map.index()].iter_mut().zip(heights) {
            *saved = (min_y + i32::from(h)) as i16;
        }
    }

    /// Меняет блок готового чанка, `(x, y, z)` мировые координаты внутри него. Карты высот колонки
    /// пересчитаются при обращении, данные прежнего блока (добыча, NBT, отложенный тик) уходят.
    pub fn replace(
        &mut self,
        data: &BlockData,
        min_y: i32,
        x: i32,
        y: i32,
        z: i32,
        state: StateId,
    ) -> StateId {
        let col = (((z & 15) << 4) | (x & 15)) as usize;
        let at = (((y - min_y) as usize) << 8) | col;
        let old = self.swap(at, state, data);
        for m in [1, 3, 4, 5] {
            self.heights[m][col] = UNKNOWN;
        }
        if data.reg.block_index_of(old) != data.reg.block_index_of(state)
            && !keeps_block_entity(data.reg.name(old), data.reg.name(state))
        {
            self.loot.remove(&(x, y, z));
            self.block_entity_nbt.remove(&(x, y, z));
        }
        old
    }

    pub fn has_saved_tick(&self, pos: (i32, i32, i32), block: u32) -> bool {
        has_tick(&self.block_ticks, pos, block)
    }

    /// Добавляет тик, если для этого блока в этой позиции его еще нет.
    pub fn save_tick(&mut self, tick: SavedTick) {
        if !self.has_saved_tick(tick.pos, tick.block) {
            self.block_ticks.push(tick);
        }
    }

    /// То же для тика жидкости.
    pub fn save_fluid_tick(&mut self, tick: SavedTick) {
        if !has_tick(&self.fluid_ticks, tick.pos, tick.block) {
            self.fluid_ticks.push(tick);
        }
    }

    /// Отметки стадий шума, поверхности и карверов: номера клеток в массиве блоков чанка.
    pub fn mark_cells(&mut self, cells: &[u32]) {
        for &i in cells {
            let packed = (i & 15) | ((i >> 8 & 15) << 4) | ((i >> 4 & 15) << 8);
            self.post_process[(i >> 12) as usize].push(packed as u16);
        }
    }

    /// Секции (от низа мира), где есть блоки со случайным тиком.
    pub fn ticking_sections(&self) -> impl Iterator<Item = usize> + '_ {
        self.random
            .iter()
            .enumerate()
            .filter_map(|(section, &count)| (count > 0).then_some(section))
    }

    /// Записывает блок и ведет счетчики секции.
    fn swap(&mut self, at: usize, state: StateId, data: &BlockData) -> StateId {
        let old = std::mem::replace(&mut self.blocks[at], state);
        let section = at >> 12;
        if !data.has(old, flag::AIR) {
            self.non_air[section] -= 1;
        }
        if !data.has(state, flag::AIR) {
            self.non_air[section] += 1;
        }
        if data.has(old, flag::RANDOM_TICKS) {
            self.random[section] -= 1;
        }
        if data.has(state, flag::RANDOM_TICKS) {
            self.random[section] += 1;
        }
        if data.has(old, flag::FLUID) {
            self.fluid[section] -= 1;
        }
        if data.has(state, flag::FLUID) {
            self.fluid[section] += 1;
        }
        if data.has(state, flag::BLOCK_ENTITY) {
            self.entities.insert(at as u32);
        } else if data.has(old, flag::BLOCK_ENTITY) {
            self.entities.remove(&(at as u32));
        }
        if data.has(state, flag::POI) {
            self.poi.insert(at as u32);
        } else if data.has(old, flag::POI) {
            self.poi.remove(&(at as u32));
        }
        old
    }

    /// Высоты колонок (`x + z * 16`) по окончательным блокам: первое свободное место над верхним
    /// подходящим блоком, считая от низа мира. Так карты высот передаются клиенту.
    pub fn surface_heights(&self, map: Heightmap, data: &BlockData) -> [u16; 256] {
        // ни одна карта не считает воздух, так что пустые верхние секции пропускаются
        let height = self.filled_height();
        std::array::from_fn(|col| {
            (0..height)
                .rev()
                .find(|&y| map.matches(self.blocks[(y << 8) | col], data))
                .map_or(0, |y| y as u16 + 1)
        })
    }

    fn scan(&self, map: Heightmap, col: usize, data: &BlockData, min_y: i32) -> i16 {
        let height = self.filled_height();
        for y in (0..height).rev() {
            if map.matches(self.blocks[(y << 8) | col], data) {
                return (min_y + y as i32 + 1) as i16;
            }
        }
        min_y as i16
    }
}

impl BlockData {
    /// Состояние воздуха любого вида (`BlockState.isAir`).
    #[inline]
    pub fn is_air_state(&self, state: StateId) -> bool {
        self.has(state, flag::AIR)
    }

    /// Блок-лист (`LeavesBlock` и наследники).
    #[inline]
    pub fn is_leaves(&self, state: StateId) -> bool {
        self.leaves[state as usize]
    }

    /// Индекс блока воды.
    pub fn water_block(&self) -> u32 {
        self.water_block
    }

    /// Состояние блока воды или лавы с уровнем 0.
    pub fn liquid_block(&self, lava: bool) -> StateId {
        let block = if lava {
            self.lava_block
        } else {
            self.water_block
        };
        self.reg.block(block).default_state
    }

    /// Инструмент нотного блока рядом с этим состоянием: номер в порядке `NoteBlockInstrument` и
    /// слышен ли он сверху.
    pub fn instrument(&self, state: StateId) -> (usize, bool) {
        let flags = self.flags[state as usize];
        let index = (flags >> flag::INSTRUMENT_SHIFT) & 31;
        (index as usize, flags & flag::ABOVE_NOTE != 0)
    }
}

/// Отложенное обновление соседей (`CollectingNeighborUpdater`).
#[derive(Clone, Copy, Debug)]
pub enum Update {
    /// `neighborChanged` одной клетки; `source` состояние блока, от которого пришла весть.
    Neighbor {
        pos: (i32, i32, i32),
        source: StateId,
    },
    /// `updateNeighborsAt`: соседи `pos` по очереди, кроме стороны `except`; `next` номер следующего.
    Around {
        pos: (i32, i32, i32),
        source: StateId,
        except: Option<(i32, i32, i32)>,
        next: u8,
    },
    /// `updateShape` клетки `pos`: в стороне `toward` теперь стоит `neighbour`.
    Shape {
        pos: (i32, i32, i32),
        toward: (i32, i32, i32),
        neighbour: StateId,
        flags: u16,
        limit: u16,
    },
}

/// Движущийся блок поршня (`PistonMovingBlockEntity`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moving {
    /// Что едет.
    pub state: StateId,
    /// Направление поршня (`Direction.get3DDataValue`).
    pub facing: u8,
    pub progress: f32,
    /// Прогресс на прошлом шаге.
    pub previous: f32,
    pub extending: bool,
    /// Едет сам поршень: его головка или основание.
    pub source: bool,
    /// Игровой тик последнего шага.
    pub ticked: i64,
    /// Порядковый номер записи: по нему шаг отличает замененный блок от прежнего.
    pub number: u64,
}

/// Движущиеся блоки в порядке появления: в нем они и шагают.
pub type MovingList = Vec<((i32, i32, i32), Moving)>;

/// Событие блока, ждущее своей очереди (`BlockEventData`).
/// Опорные грани едущего блока (`PistonMovingBlockEntity.getCollisionShape`). Доехавший держит
/// как поставленный блок; в пути держит только грань, что отстает по ходу, а у втягивающегося
/// поршня его неподвижная задняя.
fn moving_support(data: &BlockData, moving: &Moving) -> u64 {
    // номера граней `Direction`: соседние в паре противоположны
    let face = |index: u8| {
        let d = crate::features::survival::DIRECTIONS[usize::from(index.min(5))];
        let extra = match d {
            (0, 1, 0) => flag::STURDY_UP_CENTER | flag::STURDY_UP_RIGID,
            (0, -1, 0) => flag::STURDY_DOWN_CENTER,
            _ => 0,
        };
        flag::sturdy_face(d) | extra
    };
    let all = (0..6).fold(0, |bits, i| bits | face(i));
    let own = data.flags(moving.state);
    let name = data.reg.name(moving.state);
    let retracting = moving.source
        && !moving.extending
        && matches!(name, "minecraft:piston" | "minecraft:sticky_piston");
    let back = moving.facing ^ 1;
    if retracting {
        return if moving.progress >= 1.0 {
            all
        } else {
            face(back)
        };
    }
    if moving.progress >= 1.0 {
        return own & all;
    }
    let trailing = if moving.extending {
        back
    } else {
        moving.facing
    };
    let whole = !moving.source && moving.progress > 0.0 && own & flag::FULL_COLLISION != 0;
    if whole { own & face(trailing) } else { 0 }
}

/// Взведенный динамит: где и с какой скоростью он появляется.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Primed {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub fuse: i32,
    /// Слышно ли шипение: динамит, задетый взрывом, взводится молча.
    pub hiss: bool,
}

/// Звук в середине клетки. `source` это номер `SoundSource`.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub pos: (i32, i32, i32),
    pub source: u8,
    pub name: String,
    pub volume: f32,
    pub pitch: f32,
    /// Щелкнувший игрок уже услышал это у себя (`playSound` с исключенным игроком).
    pub own: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockEvent {
    pub pos: (i32, i32, i32),
    /// Номер блока: событие пропадает, если на месте уже другой.
    pub block: u32,
    pub action: u8,
    pub value: u8,
}

/// Выключения красных факелов: позиция и время игры.
pub type Toggles = VecDeque<((i32, i32, i32), i64)>;

/// Очередь обновлений мира: поставленные во время другого выполняются после него.
#[derive(Default)]
pub struct Updates {
    pub stack: Vec<Update>,
    /// Поставленные текущим обновлением, в порядке постановки.
    pub added: Vec<Update>,
    /// Сколько поставлено с начала цепочки; ноль, когда она не идет.
    pub count: u32,
}

/// Блоки вокруг позиции для правил блоков (`updateShape`, `canSurvive`): область генерации или
/// готовые чанки сервера.
/// То из правил игры, что меняет поведение самих блоков.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockRules {
    /// `fire_spread_radius_around_player`; -1 значит без ограничения.
    pub fire_radius: i32,
    pub water_conversion: bool,
    pub lava_conversion: bool,
    pub vines_spread: bool,
    /// `max_snow_accumulation_height`.
    pub snow_layers: i32,
    pub tnt_explodes: bool,
}

impl Default for BlockRules {
    fn default() -> Self {
        Self {
            fire_radius: 128,
            water_conversion: true,
            lava_conversion: false,
            vines_spread: true,
            snow_layers: 1,
            tnt_explodes: true,
        }
    }
}

pub trait BlockView {
    fn data(&self) -> &BlockData;
    fn updates(&mut self) -> &mut Updates;
    fn get(&self, x: i32, y: i32, z: i32) -> StateId;
    /// Пишет блок; `false`, если позиция вне области записи.
    fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool;
    /// Небесный и блочный свет клетки.
    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8);
    /// `getRawBrightness(pos, 0)`: освещенность клетки, от нее зависят грибы и посевы.
    fn brightness(&self, x: i32, y: i32, z: i32) -> u8 {
        let (sky, block) = self.light(x, y, z);
        sky.max(block)
    }
    /// `getBlockTicks().hasScheduledTick(pos, block)`.
    fn has_block_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool;
    /// `scheduleTick` блока через `delay` тиков.
    fn schedule_block_tick(&mut self, x: i32, y: i32, z: i32, block: u32, delay: i32);
    /// `scheduleTick` жидкости: тип из [`crate::fluid`], очередь своя.
    fn schedule_fluid_tick(&mut self, x: i32, y: i32, z: i32, fluid: u32, delay: i32);
    /// `scheduleTick` с приоритетом (`TickPriority`, от -3 до 3).
    fn schedule_priority_tick(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block: u32,
        delay: i32,
        _priority: i8,
    ) {
        self.schedule_block_tick(x, y, z, block, delay);
    }
    /// `getBlockTicks().willTickThisTick`: тик уже набран на этот шаг и еще не выполнен.
    fn will_tick(&self, _x: i32, _y: i32, _z: i32, _block: u32) -> bool {
        false
    }
    /// Время игры и недавние выключения красных факелов; без истории факел не перегорает.
    fn torch_history(&mut self) -> Option<(i64, &mut Toggles)> {
        None
    }
    /// Выход компаратора из его блок-сущности.
    fn comparator_output(&self, _x: i32, _y: i32, _z: i32) -> u8 {
        0
    }
    fn set_comparator_output(&mut self, _x: i32, _y: i32, _z: i32, _value: u8) {}
    /// Данные блока-сущности, если они есть.
    fn entity_data(&self, _x: i32, _y: i32, _z: i32) -> Option<Arc<Tag>> {
        None
    }
    /// `Level.blockEvent`: событие блока, выполняется после тиков (нота, поршень).
    fn block_event(&mut self, _pos: (i32, i32, i32), _action: u8, _value: u8) {}
    /// Движущийся блок в клетке.
    fn moving(&self, _x: i32, _y: i32, _z: i32) -> Option<Moving> {
        None
    }
    /// Ставит или убирает движущийся блок в клетке; номер записи выдает мир.
    fn set_moving(&mut self, _x: i32, _y: i32, _z: i32, _moving: Option<Moving>) {}
    /// Нижняя и верхняя клетки мира по высоте.
    fn height_range(&self) -> (i32, i32) {
        (-64, 319)
    }
    /// Время игры (`getGameTime`).
    fn game_time(&self) -> i64 {
        0
    }
    /// Идут ли сейчас тики мира (`ServerLevel.isHandlingTick`).
    fn handling_tick(&self) -> bool {
        false
    }
    /// `level.getRandom().nextInt(bound)` для правил блоков в генерации.
    fn level_random(&mut self, _bound: i32) -> i32 {
        0
    }
    /// `levelEvent`: звук и частицы у клетки. Вне сервера их некому показывать.
    fn level_event(&mut self, _pos: (i32, i32, i32), _event: i32, _data: i32) {}
    /// Флаги клетки с точки зрения опоры: у едущего блока грани зависят от того, где он сейчас.
    fn support(&self, x: i32, y: i32, z: i32) -> u64 {
        let data = self.data();
        let flags = data.flags(self.get(x, y, z));
        if flags & flag::BLOCK_ENTITY == 0 {
            return flags;
        }
        match self.moving(x, y, z) {
            Some(moving) => flags | moving_support(data, &moving),
            None => flags,
        }
    }
    /// Появляется взведенный динамит. Вне сервера сущностей нет.
    fn prime_tnt(&mut self, _primed: Primed) {}
    /// Сработал раздатчик или выбрасыватель. Вне сервера в них ничего нет.
    fn dispense(&mut self, _pos: (i32, i32, i32)) {}
    /// Командному блоку пора: `ticked` это его тик, иначе поменялся сосед. Вне сервера команд нет.
    fn command_block(&mut self, _pos: (i32, i32, i32), _ticked: bool) {}
    /// Звук мира в клетке (`playSound` без исключенного игрока). Вне сервера его некому слушать.
    fn sound(&mut self, _sound: Sound) {}
    /// `Block.dropResources`: блок разрушен миром, а не игроком, и должен оставить добычу. Вызывать,
    /// пока соседи блока еще на месте: от них зависит, что выпадет.
    fn drop_resources(&mut self, _pos: (i32, i32, i32), _state: StateId) {}
    /// Время суток по часам мира; по нему меняются скрипучие сердца.
    fn day_time(&self) -> i64 {
        0
    }
    /// Биом клетки (`getNoiseBiome`); пусто, если биомы неизвестны.
    fn biome(&self, _x: i32, _y: i32, _z: i32) -> &str {
        ""
    }
    /// `Level.getBiome`: биом с размытыми границами.
    fn block_biome(&self, x: i32, y: i32, z: i32) -> &str {
        self.biome(x, y, z)
    }
    /// Уровни дождя и грозы (`getRainLevel`, `getThunderLevel`).
    fn weather(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// `Level.isRaining`.
    fn raining(&self) -> bool {
        f64::from(self.weather().0) > 0.2
    }
    /// Уровень моря: от него зависит, как холодает с высотой.
    fn sea_level(&self) -> i32 {
        63
    }
    /// Измерение, в котором идут правила.
    fn dimension(&self) -> &'static Dimension {
        &Dimension::OVERWORLD
    }
    /// `Level.precipitationAt`: что падает прямо в клетку.
    fn precipitation_at(&self, x: i32, y: i32, z: i32) -> Precipitation {
        if !self.raining()
            || self.light(x, y, z).0 < 15
            || self.height(Heightmap::MotionBlocking, x, z) > y
        {
            return Precipitation::None;
        }
        let biome = self.block_biome(x, y, z);
        let climates = &self.data().climates;
        climates.precipitation(biome, (x, y, z), self.sea_level())
    }
    /// `Level.isRainingAt`.
    fn rain_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.precipitation_at(x, y, z) == Precipitation::Rain
    }
    /// Первое свободное место над верхним блоком карты `map` (`getHeightmapPos`).
    fn height(&self, map: Heightmap, x: i32, z: i32) -> i32 {
        let data = self.data();
        (-64..320)
            .rev()
            .find(|&y| map.matches(self.get(x, y, z), data))
            .map_or(-64, |y| y + 1)
    }
    fn rules(&self) -> BlockRules {
        BlockRules::default()
    }

    /// `canSpreadFireAround`: огонь расходится только вблизи игроков.
    fn fire_spreads(&self, _pos: (i32, i32, i32)) -> bool {
        true
    }
}

impl BlockView for FeatureLevel<'_> {
    fn updates(&mut self) -> &mut Updates {
        &mut self.updates
    }

    fn data(&self) -> &BlockData {
        self.data
    }

    fn dimension(&self) -> &'static Dimension {
        self.dimension
    }

    fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        FeatureLevel::get(self, x, y, z)
    }

    fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        FeatureLevel::set(self, x, y, z, state)
    }

    /// Свет чанка в стадии FEATURES еще не посчитан, у живого мира он взят из снимка.
    fn light(&self, x: i32, y: i32, z: i32) -> (u8, u8) {
        let Some(live) = &self.live else {
            return (0, 0);
        };
        let (dx, dz) = ((x >> 4) - self.center_x + 1, (z >> 4) - self.center_z + 1);
        let inside = (0..3).contains(&dx) && (0..3).contains(&dz);
        inside
            .then(|| live.light.get((dz * 3 + dx) as usize))
            .flatten()
            .and_then(|light| light.at(y - self.vert.min_y, x, z))
            .unwrap_or((15, 0))
    }

    fn day_time(&self) -> i64 {
        self.live.as_ref().map_or(0, |live| live.day_time)
    }

    fn level_random(&mut self, bound: i32) -> i32 {
        self.region_random.next_int_bounded(bound)
    }

    fn level_event(&mut self, pos: (i32, i32, i32), event: i32, data: i32) {
        if self.live.is_some() {
            self.live_events.push((pos, event, data));
        }
    }

    fn has_block_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        self.live_ticks
            .iter()
            .any(|&(pos, of, _)| pos == (x, y, z) && of == block)
            || FeatureLevel::has_block_tick(self, x, y, z, block)
    }

    /// Во время генерации задержка не запоминается (`ProtoChunkTicks.schedule`).
    fn schedule_block_tick(&mut self, x: i32, y: i32, z: i32, block: u32, delay: i32) {
        if self.live.is_none() {
            FeatureLevel::schedule_block_tick(self, x, y, z, block);
        } else if !BlockView::has_block_tick(self, x, y, z, block) {
            self.live_ticks.push(((x, y, z), block, delay));
        }
    }

    fn schedule_fluid_tick(&mut self, x: i32, y: i32, z: i32, fluid: u32, delay: i32) {
        if self.live.is_none() {
            FeatureLevel::schedule_fluid_tick(self, x, y, z, fluid);
        } else if !self
            .live_fluid_ticks
            .iter()
            .any(|&(pos, of, _)| pos == (x, y, z) && of == fluid)
        {
            self.live_fluid_ticks.push(((x, y, z), fluid, delay));
        }
    }
}

/// Правила блоков сервера для краев дерева в живом мире: там может оказаться любой блок, а
/// изменения расходятся по соседям (`StructureTemplate.updateShapeAtEdge`).
#[derive(Clone, Copy)]
pub struct ShapeRules {
    /// `BlockState.updateShape`: состояние, позиция, сторона соседа и его состояние.
    pub update: ShapeUpdate,
    /// `Level.setBlock` с флагом 2.
    pub set: fn(&mut FeatureLevel, &mut FRandom, (i32, i32, i32), StateId),
    /// `Level.updateNeighborsAt`: дерево пишет блоки с флагом 19, соседи об этом узнают.
    pub notify: fn(&mut FeatureLevel, &mut FRandom, (i32, i32, i32)),
}

pub type ShapeUpdate = fn(
    &mut FeatureLevel,
    &mut FRandom,
    StateId,
    (i32, i32, i32),
    (i32, i32, i32),
    StateId,
) -> StateId;

/// Чем снимок готовых чанков отличается от области генерации.
pub struct Live {
    pub rules: ShapeRules,
    /// Свет тех же чанков, в том же порядке; пусто, если его не считают.
    pub light: Vec<Arc<ChunkLight>>,
    pub day_time: i64,
}

/// Область генерации: чанки `centre +- radius`, все записывается через нее.
pub struct FeatureLevel<'a> {
    pub data: &'a BlockData,
    /// Измерение для правил блоков в живом мире.
    pub dimension: &'static Dimension,
    pub vert: Vertical,
    pub seed: i64,
    pub sea_level: i32,
    center_x: i32,
    center_z: i32,
    radius: i32,
    chunks: Vec<ChunkData>,
    /// Нет у мира из готовых чанков: фичи, что ставятся там, биомы не спрашивают.
    biomes: Option<BiomeLookup<'a>>,
    /// `WorldGenRegion.getRandom()`: общий поток на область, не зависит от ГСЧ фичи.
    region_random: AnyRandom,
    live: Option<Live>,
    /// Тики, поставленные в живом мире, по порядку: позиция, блок, задержка.
    live_ticks: Vec<((i32, i32, i32), u32, i32)>,
    /// То же для жидкостей.
    live_fluid_ticks: Vec<((i32, i32, i32), u32, i32)>,
    /// Звуки и частицы живого мира по порядку: позиция, событие, данные.
    live_events: Vec<((i32, i32, i32), i32, i32)>,
    updates: Updates,
}

impl<'a> FeatureLevel<'a> {
    pub fn new(
        data: &'a BlockData,
        vert: Vertical,
        seed: i64,
        sea_level: i32,
        center: (i32, i32),
        chunks: Vec<ChunkData>,
        biomes: BiomeLookup<'a>,
    ) -> Self {
        Self {
            data,
            dimension: &Dimension::OVERWORLD,
            vert,
            seed,
            sea_level,
            center_x: center.0,
            center_z: center.1,
            radius: 1,
            chunks,
            biomes: Some(biomes),
            region_random: Factory::root(seed, false)
                .named("minecraft:worldgen_region_random")
                .fork_positional()
                .at(center.0 * 16, 0, center.1 * 16),
            live: None,
            live_ticks: Vec::new(),
            live_fluid_ticks: Vec::new(),
            live_events: Vec::new(),
            updates: Updates::default(),
        }
    }

    /// Снимок готовых чанков 3x3 для фич вне генерации (деревья из саженцев): без биомов и зерна.
    pub fn live(
        data: &'a BlockData,
        vert: Vertical,
        center: (i32, i32),
        chunks: Vec<ChunkData>,
        live: Live,
    ) -> Self {
        Self {
            data,
            dimension: &Dimension::OVERWORLD,
            vert,
            seed: 0,
            sea_level: 63,
            center_x: center.0,
            center_z: center.1,
            radius: 1,
            chunks,
            biomes: None,
            region_random: Factory::root(0, false)
                .named("minecraft:worldgen_region_random")
                .fork_positional()
                .at(center.0 * 16, 0, center.1 * 16),
            live: Some(live),
            live_ticks: Vec::new(),
            live_fluid_ticks: Vec::new(),
            live_events: Vec::new(),
            updates: Updates::default(),
        }
    }

    /// Тики, поставленные в живом мире.
    pub fn live_ticks(&self) -> &[((i32, i32, i32), u32, i32)] {
        &self.live_ticks
    }

    /// Тики жидкостей, поставленные в живом мире.
    pub fn live_fluid_ticks(&self) -> &[((i32, i32, i32), u32, i32)] {
        &self.live_fluid_ticks
    }

    /// Звуки и частицы, что должны услышать игроки.
    pub fn live_events(&self) -> &[((i32, i32, i32), i32, i32)] {
        &self.live_events
    }

    /// Запись блока дерева (`setBlock` с флагом 19).
    pub(crate) fn tree_write(
        &mut self,
        random: &mut FRandom,
        pos: (i32, i32, i32),
        state: StateId,
    ) -> bool {
        let changed = self.get(pos.0, pos.1, pos.2) != state;
        let ok = self.set_unmarked(pos.0, pos.1, pos.2, state);
        if ok
            && changed
            && let Some(live) = &self.live
        {
            (live.rules.notify)(self, random, pos);
        }
        ok
    }

    /// `updateShape` у края дерева или постройки. В живом мире случайность идет из потока того, кто
    /// ставит: у ванили это `level.getRandom()`.
    pub(crate) fn edge_shape(
        &mut self,
        random: &mut FRandom,
        state: StateId,
        pos: (i32, i32, i32),
        dir: (i32, i32, i32),
        next: (i32, i32, i32),
        neighbour: StateId,
    ) -> StateId {
        match &self.live {
            Some(live) => (live.rules.update)(self, random, state, pos, dir, neighbour),
            None => update_shape(self, state, pos, dir, next, neighbour),
        }
    }

    /// Запись изменения у края: в живом мире она обновляет соседей.
    pub(crate) fn edge_set(&mut self, random: &mut FRandom, pos: (i32, i32, i32), state: StateId) {
        match &self.live {
            Some(live) => (live.rules.set)(self, random, pos, state),
            None => {
                self.set(pos.0, pos.1, pos.2, state);
            }
        }
    }

    /// `WorldGenRegion.getRandom()`.
    pub(crate) fn region_random(&mut self) -> &mut AnyRandom {
        &mut self.region_random
    }

    pub fn center(&self) -> (i32, i32) {
        (self.center_x, self.center_z)
    }

    /// Чанки как их видит чтение: в секциях без не-воздушных блоков остается обычный воздух.
    pub fn into_chunks(mut self) -> Vec<ChunkData> {
        let air = self.data.air;
        for c in &mut self.chunks {
            for (section, count) in c.non_air.iter().enumerate() {
                // в таких секциях еще может лежать другой воздух
                if *count == 0
                    && c.blocks.uniform(section) != Some(air)
                    && c.blocks.page(section).iter().any(|&s| s != air)
                {
                    c.blocks.fill_page(section, air);
                }
            }
        }
        self.chunks
    }

    pub fn chunks(&self) -> &[ChunkData] {
        &self.chunks
    }

    #[inline]
    fn chunk_index(&self, cx: i32, cz: i32) -> usize {
        let side = self.radius * 2 + 1;
        let dx = cx - (self.center_x - self.radius);
        let dz = cz - (self.center_z - self.radius);
        assert!(
            dx >= 0 && dz >= 0 && dx < side && dz < side,
            "чанк ({cx},{cz}) вне области"
        );
        (dz * side + dx) as usize
    }

    #[inline]
    pub fn min_y(&self) -> i32 {
        self.vert.min_y
    }

    #[inline]
    pub fn max_y(&self) -> i32 {
        self.vert.min_y + self.vert.height - 1
    }

    #[inline]
    pub fn is_outside_build_height(&self, y: i32) -> bool {
        y < self.vert.min_y || y >= self.vert.min_y + self.vert.height
    }

    pub fn can_write(&self, x: i32, z: i32) -> bool {
        let (cx, cz) = (x >> 4, z >> 4);
        (cx - self.center_x).abs() <= 1 && (cz - self.center_z).abs() <= 1
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> StateId {
        if self.is_outside_build_height(y) {
            return self.data.air;
        }
        let c = &self.chunks[self.chunk_index(x >> 4, z >> 4)];
        let local = (y - self.vert.min_y) as usize;
        if c.non_air[local >> 4] == 0 {
            return self.data.air;
        }
        c.blocks[(local << 8) | ((z & 15) << 4) as usize | (x & 15) as usize]
    }

    /// `WorldGenRegion.setBlock` без флага 16: запись с пометкой постобработки. Живому миру
    /// пометки не нужны.
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        if !self.set_unmarked(x, y, z, state) {
            return false;
        }
        if self.live.is_none() {
            let block = self.data.reg.block_index_of(state);
            if let Some(&(_, up)) = self.data.post_process.iter().find(|&&(b, _)| b == block) {
                self.mark_for_post_processing(x, y + up, z);
            }
        }
        true
    }

    /// Запись через чанк без пометки (деревья пишут с флагом 16, руда мимо `setBlock`): карты
    /// высот "живых" типов пересчитаются при обращении.
    pub fn set_unmarked(&mut self, x: i32, y: i32, z: i32, state: StateId) -> bool {
        if !self.can_write(x, z) {
            return false;
        }
        if self.is_outside_build_height(y) {
            return true;
        }
        let min_y = self.vert.min_y;
        let idx = self.chunk_index(x >> 4, z >> 4);
        let c = &mut self.chunks[idx];
        let col = ((z & 15) << 4) | (x & 15);
        let at = (((y - min_y) as usize) << 8) | col as usize;
        c.swap(at, state, self.data);
        for m in [1usize, 3, 4, 5] {
            c.heights[m][col as usize] = UNKNOWN;
        }
        true
    }

    /// Запись прямо в секцию (`LevelChunkSection.setBlockState`): карты высот не обновляются.
    pub fn set_raw(&mut self, x: i32, y: i32, z: i32, state: StateId) {
        if self.is_outside_build_height(y) {
            return;
        }
        let min_y = self.vert.min_y;
        let idx = self.chunk_index(x >> 4, z >> 4);
        let c = &mut self.chunks[idx];
        let at = (((y - min_y) as usize) << 8) | (((z & 15) << 4) | (x & 15)) as usize;
        c.swap(at, state, self.data);
    }

    /// `WorldGenLevel.getHeight`: первое свободное `y` над верхним подходящим блоком.
    pub fn height(&mut self, map: Heightmap, x: i32, z: i32) -> i32 {
        let min_y = self.vert.min_y;
        let data = self.data;
        let idx = self.chunk_index(x >> 4, z >> 4);
        let col = (((z & 15) << 4) | (x & 15)) as usize;
        let c = &mut self.chunks[idx];
        let m = map.index();
        if c.heights[m][col] == UNKNOWN {
            debug_assert!(!map.is_wg());
            c.heights[m][col] = c.scan(map, col, data, min_y);
        }
        c.heights[m][col] as i32
    }

    pub fn biome(&mut self, x: i32, y: i32, z: i32) -> &'static str {
        self.lookup().biome_at(x, y, z)
    }

    fn lookup(&mut self) -> &mut BiomeLookup<'a> {
        self.biomes.as_mut().expect("у снимка чанков нет биомов")
    }

    pub fn is_air(&self, x: i32, y: i32, z: i32) -> bool {
        self.data.has(self.get(x, y, z), flag::AIR)
    }
}

impl BlockData {
    /// Сам блок воды или лавы; жидкость внутри другого блока не считается.
    pub fn is_water_or_lava_block(&self, state: StateId) -> bool {
        let b = self.reg.block_index_of(state);
        b == self.water_block || b == self.lava_block
    }
}

impl FeatureLevel<'_> {
    /// Биом квартовой ячейки без зума: именно его хранит чанк.
    pub fn noise_biome(&mut self, qx: i32, qy: i32, qz: i32) -> &'static str {
        self.lookup().noise_biome(qx, qy, qz)
    }
}

/// `shouldChangedStateKeepBlockEntity`: медный сундук и статуя голема сохраняют свои данные, когда
/// окисляются или натираются воском.
fn keeps_block_entity(old: &str, new: &str) -> bool {
    ["copper_chest", "copper_golem_statue"]
        .iter()
        .any(|end| old.ends_with(end) && new.ends_with(end))
}

impl FeatureLevel<'_> {
    /// В позиции стоит блок с `RandomizableContainer` (`getBlockEntity(pos) instanceof RandomizableContainer`).
    pub fn has_randomizable_container(&self, pos: (i32, i32, i32)) -> bool {
        let state = self.get(pos.0, pos.1, pos.2);
        crate::features::template::is_randomizable_container(self.data.reg.name(state))
    }

    /// Удаляет данные блока-сущности в позиции.
    pub fn remove_block_entity(&mut self, pos: (i32, i32, i32)) {
        let idx = self.chunk_index(pos.0 >> 4, pos.2 >> 4);
        self.chunks[idx].loot.remove(&pos);
        self.chunks[idx].block_entity_nbt.remove(&pos);
    }

    /// Таблица добычи блока-сущности, не являющегося контейнером (например, подозрительный песок).
    pub fn set_loot_raw(&mut self, pos: (i32, i32, i32), table: &str, seed: i64) {
        let idx = self.chunk_index(pos.0 >> 4, pos.2 >> 4);
        self.chunks[idx].loot.insert(pos, (table.to_string(), seed));
    }

    /// `addFreshEntity`: запись ложится в чанк, где стоит сущность; вне области не делает ничего.
    pub fn add_entity(&mut self, record: crate::nbt::Tag) {
        use crate::nbt::Tag;
        let Some([Tag::Double(x), _, Tag::Double(z)]) = record.get("Pos").and_then(Tag::as_list)
        else {
            return;
        };
        let (cx, cz) = (x.floor() as i32 >> 4, z.floor() as i32 >> 4);
        if (cx - self.center_x).abs().max((cz - self.center_z).abs()) > self.radius {
            return;
        }
        let idx = self.chunk_index(cx, cz);
        self.chunks[idx].spawned.push(record);
    }

    /// `RandomizableContainer.setLootTable(table, seed)` у блока-сущности в позиции.
    pub fn set_loot_table(&mut self, pos: (i32, i32, i32), table: &str, seed: i64) {
        if !self.has_randomizable_container(pos) {
            return;
        }
        let idx = self.chunk_index(pos.0 >> 4, pos.2 >> 4);
        self.chunks[idx].loot.insert(pos, (table.to_string(), seed));
    }

    /// `SpawnerBlockEntity.setEntityId`: спавнеру задается моб, остальное ваниль берет по умолчанию.
    pub fn set_spawner_mob(&mut self, pos: (i32, i32, i32), entity: &str) {
        use crate::nbt::Tag;
        let id = Tag::Compound(vec![("id".into(), Tag::String(entity.into()))]);
        let data = Tag::Compound(vec![("entity".into(), id)]);
        let nbt = Tag::Compound(vec![("SpawnData".into(), data)]);
        self.set_block_entity_nbt(pos, std::sync::Arc::new(nbt));
    }

    /// Данные блока-сущности, загруженные из шаблона (`loadWithComponents`).
    pub fn set_block_entity_nbt(
        &mut self,
        pos: (i32, i32, i32),
        nbt: std::sync::Arc<crate::nbt::Tag>,
    ) {
        let idx = self.chunk_index(pos.0 >> 4, pos.2 >> 4);
        self.chunks[idx].block_entity_nbt.insert(pos, nbt);
    }

    /// `scheduleTick(pos, block, delay)`: тик хранится в чанке, пока не будет обработан.
    pub fn schedule_block_tick(&mut self, x: i32, y: i32, z: i32, block: u32) {
        let idx = self.chunk_index(x >> 4, z >> 4);
        self.chunks[idx].save_tick(SavedTick {
            pos: (x, y, z),
            block,
            delay: 0,
            priority: ticks::NORMAL,
        });
    }

    /// `scheduleTick` жидкости во время генерации.
    pub fn schedule_fluid_tick(&mut self, x: i32, y: i32, z: i32, fluid: u32) {
        let idx = self.chunk_index(x >> 4, z >> 4);
        self.chunks[idx].save_fluid_tick(SavedTick {
            pos: (x, y, z),
            block: fluid,
            delay: 0,
            priority: ticks::NORMAL,
        });
    }

    /// `getBlockTicks().hasScheduledTick(pos, block)`.
    pub fn has_block_tick(&self, x: i32, y: i32, z: i32, block: u32) -> bool {
        let idx = self.chunk_index(x >> 4, z >> 4);
        self.chunks[idx].has_saved_tick((x, y, z), block)
    }

    /// `ProtoChunk.markPosForPostProcessing`.
    pub fn mark_for_post_processing(&mut self, x: i32, y: i32, z: i32) {
        if self.is_outside_build_height(y) {
            return;
        }
        let section = ((y - self.vert.min_y) >> 4) as usize;
        let idx = self.chunk_index(x >> 4, z >> 4);
        let packed = ((x & 15) | ((y & 15) << 4) | ((z & 15) << 8)) as u16;
        self.chunks[idx].post_process[section].push(packed);
    }

    /// `Feature.markAboveForPostProcessing`: два блока над позицией, пока они не воздух.
    pub fn mark_above_for_post_processing(&mut self, x: i32, y: i32, z: i32) {
        let mut py = y;
        for _ in 0..2 {
            py += 1;
            if self.is_air(x, py, z) {
                return;
            }
            self.mark_for_post_processing(x, py, z);
        }
    }
}
