//! Папка мира: замок `session.lock`, `level.dat`, настройки генерации и часы в `data/minecraft`.
//! Чужие поля этих файлов при записи сохраняются.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use column_nbt::Tag;
use column_worldgen::dimension::{Dimension, WorldType};
use column_worldgen::flat::FlatSettings;
use flate2::Compression;
use flate2::write::GzEncoder;

use crate::{DATA_VERSION, Result};

const SETTINGS: &str = "data/minecraft/world_gen_settings.dat";
const CLOCKS: &str = "data/minecraft/world_clocks.dat";
const WEATHER: &str = "data/minecraft/weather.dat";
const GAME_RULES: &str = "data/minecraft/game_rules.dat";
const LEVEL: &str = "level.dat";

/// Что сервер помнит о мире между запусками.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelInfo {
    pub seed: i64,
    pub spawn: Option<(i32, i32, i32)>,
    /// Куда смотрит появившийся: `yaw`, `pitch`.
    pub spawn_angle: (f32, f32),
    pub game_time: i64,
    /// Часы в порядке [`CLOCK_NAMES`].
    pub clocks: [ClockData; 2],
    pub weather: WeatherData,
    /// Сложность номером, как в пакете. При запуске берется из настроек сервера.
    pub difficulty: u8,
}

const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];

/// Часы мира, какие есть у ванили.
pub const CLOCK_NAMES: [&str; 2] = ["minecraft:overworld", "minecraft:the_end"];

/// Состояние часов, как его хранит ваниль (`ClockState`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockData {
    pub total_ticks: i64,
    /// Накопленная доля тика при скорости не в один тик за тик.
    pub partial_tick: f32,
    pub rate: f32,
    pub paused: bool,
}

impl ClockData {
    /// Идущие часы, показывающие `total_ticks`.
    pub fn at(total_ticks: i64) -> Self {
        Self {
            total_ticks,
            partial_tick: 0.0,
            rate: 1.0,
            paused: false,
        }
    }

    fn from_nbt(tag: Option<&Tag>) -> Self {
        let number = |name: &str, default: f32| match tag.and_then(|t| t.get(name)) {
            Some(&Tag::Float(v)) => v,
            _ => default,
        };
        Self {
            total_ticks: tag
                .and_then(|t| t.get("total_ticks"))
                .and_then(Tag::as_long)
                .unwrap_or(0),
            partial_tick: number("partial_tick", 0.0),
            rate: number("rate", 1.0),
            paused: tag
                .and_then(|t| t.get("paused"))
                .and_then(Tag::as_int)
                .unwrap_or(0)
                != 0,
        }
    }
}

/// Погода, как ее хранит ваниль (`WeatherData`): счетчики тиков до перемен.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WeatherData {
    pub clear_weather_time: i32,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub raining: bool,
    pub thundering: bool,
}

impl WeatherData {
    fn from_nbt(tag: Option<&Tag>) -> Self {
        let number = |name: &str| {
            tag.and_then(|t| t.get(name))
                .and_then(Tag::as_int)
                .unwrap_or(0)
        };
        Self {
            clear_weather_time: number("clear_weather_time"),
            rain_time: number("rain_time"),
            thunder_time: number("thunder_time"),
            raining: number("raining") != 0,
            thundering: number("thundering") != 0,
        }
    }

    fn to_nbt(self) -> Tag {
        compound(vec![
            ("clear_weather_time", Tag::Int(self.clear_weather_time)),
            ("rain_time", Tag::Int(self.rain_time)),
            ("thunder_time", Tag::Int(self.thunder_time)),
            ("raining", Tag::Byte(i8::from(self.raining))),
            ("thundering", Tag::Byte(i8::from(self.thundering))),
        ])
    }
}

/// Открытая папка мира; пока значение живо, другой сервер ее не откроет.
/// Значение правила игры, как оно лежит в `game_rules.dat`: байт у да/нет, число у остальных.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleValue {
    Flag(bool),
    Number(i32),
}

pub struct WorldDir {
    root: PathBuf,
    _lock: File,
}

type Fields = Vec<(String, Tag)>;

fn set(fields: &mut Fields, name: &str, value: Tag) {
    match fields.iter_mut().find(|(n, _)| n == name) {
        Some(field) => field.1 = value,
        None => fields.push((name.to_string(), value)),
    }
}

fn set_default(fields: &mut Fields, name: &str, value: Tag) {
    if !fields.iter().any(|(n, _)| n == name) {
        fields.push((name.to_string(), value));
    }
}

fn fields(tag: Option<&Tag>) -> Fields {
    match tag {
        Some(Tag::Compound(fields)) => fields.clone(),
        _ => Vec::new(),
    }
}

fn compound(entries: Vec<(&str, Tag)>) -> Tag {
    Tag::Compound(
        entries
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

/// Текстовый файл целиком; `None`, если его нет.
fn read_text(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Пишет рядом и переименовывает, чтобы не оставить файл наполовину.
fn write_text(path: &Path, text: &str) -> Result<()> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text).map_err(fail)?;
    std::fs::rename(&temp, path).map_err(fail)
}

/// UUID с черточками, как его пишет Java.
fn hyphenated(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    let part = |from, to| &hex[from..to];
    format!(
        "{}-{}-{}-{}-{}",
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32)
    )
}

fn text(s: &str) -> Tag {
    Tag::String(s.to_string())
}

/// Генератор плоского мира (`FlatLevelSource.CODEC`).
fn flat_generator(flat: &FlatSettings) -> Tag {
    let layers = flat.layers.iter().map(|(block, height)| {
        compound(vec![
            ("block", text(block)),
            ("height", Tag::Int(*height as i32)),
        ])
    });
    let mut settings = vec![
        ("layers", Tag::List(layers.collect())),
        ("biome", text(&format!("minecraft:{}", flat.biome))),
        ("features", Tag::Byte(i8::from(flat.features))),
        ("lakes", Tag::Byte(i8::from(flat.lakes))),
    ];
    if let Some(sets) = &flat.structures {
        let sets = sets.iter().map(|set| text(set)).collect();
        settings.push(("structure_overrides", Tag::List(sets)));
    }
    compound(vec![
        ("type", text("minecraft:flat")),
        ("settings", compound(settings)),
    ])
}

fn read_flat(settings: &Tag) -> FlatSettings {
    let list = |name: &str| match settings.get(name) {
        Some(Tag::List(items)) => Some(items.as_slice()),
        _ => None,
    };
    let flag = |name: &str| matches!(settings.get(name), Some(Tag::Byte(b)) if *b != 0);
    let layers = list("layers").unwrap_or_default().iter().filter_map(|layer| {
        let block = layer.get("block")?.as_str()?.to_string();
        let height = match layer.get("height")? {
            Tag::Int(height) => *height,
            _ => return None,
        };
        Some((block, height.max(0) as u32))
    });
    let biome = settings.get("biome").and_then(Tag::as_str);
    let structures = list("structure_overrides").map(|sets| {
        let names = sets.iter().filter_map(Tag::as_str);
        names.map(str::to_string).collect()
    });
    FlatSettings {
        layers: layers.collect(),
        biome: biome
            .unwrap_or("plains")
            .trim_start_matches("minecraft:")
            .to_string(),
        features: flag("features"),
        lakes: flag("lakes"),
        structures,
    }
}

/// Настройки измерений, как в пресетах ванили.
fn dimensions(kind: WorldType) -> Tag {
    let dimension = |kind: &str, settings: &str, biomes: Tag| {
        let generator = compound(vec![
            ("type", text("minecraft:noise")),
            ("settings", text(settings)),
            ("biome_source", biomes),
        ]);
        compound(vec![("type", text(kind)), ("generator", generator)])
    };
    let preset = |name: &str| {
        compound(vec![
            ("type", text("minecraft:multi_noise")),
            ("preset", text(name)),
        ])
    };
    let mut all = compound(vec![
        (
            "minecraft:overworld",
            dimension(
                "minecraft:overworld",
                kind.noise_settings(),
                match kind {
                    WorldType::SingleBiome(biome) => compound(vec![
                        ("type", text("minecraft:fixed")),
                        ("biome", text(&format!("minecraft:{biome}"))),
                    ]),
                    _ => preset("minecraft:overworld"),
                },
            ),
        ),
        (
            "minecraft:the_nether",
            dimension(
                "minecraft:the_nether",
                "minecraft:nether",
                preset("minecraft:nether"),
            ),
        ),
        (
            "minecraft:the_end",
            dimension(
                "minecraft:the_end",
                "minecraft:end",
                compound(vec![("type", text("minecraft:the_end"))]),
            ),
        ),
    ]);
    if let (WorldType::Flat(flat), Tag::Compound(dimensions)) = (kind, &mut all) {
        for (name, dimension) in dimensions.iter_mut() {
            if name == "minecraft:overworld" {
                *dimension = compound(vec![
                    ("type", text("minecraft:overworld")),
                    ("generator", flat_generator(flat)),
                ]);
            }
        }
    }
    all
}

impl WorldDir {
    /// Открывает (при необходимости создает) папку мира.
    pub fn open(path: &Path) -> Result<Self> {
        let fail = |e: std::io::Error| format!("{}: {e}", path.display());
        std::fs::create_dir_all(path).map_err(fail)?;
        let lock = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path.join("session.lock"))
            .map_err(fail)?;
        lock.try_lock()
            .map_err(|_| format!("мир {} уже открыт другим сервером", path.display()))?;
        Ok(Self {
            root: path.to_path_buf(),
            _lock: lock,
        })
    }

    /// Каталог region-файлов измерения.
    pub fn region_dir(&self, dimension: &Dimension) -> PathBuf {
        self.dimension_dir(dimension).join("region")
    }

    /// Каталог сущностей измерения.
    pub fn entity_dir(&self, dimension: &Dimension) -> PathBuf {
        self.dimension_dir(dimension).join("entities")
    }

    /// Каталог точек интереса измерения.
    pub fn poi_dir(&self, dimension: &Dimension) -> PathBuf {
        self.dimension_dir(dimension).join("poi")
    }

    fn dimension_dir(&self, dimension: &Dimension) -> PathBuf {
        let name = dimension.id.trim_start_matches("minecraft:");
        self.root.join("dimensions/minecraft").join(name)
    }

    /// Корень NBT-файла мира; `None`, если файла нет.
    fn read(&self, name: &str) -> Result<Option<Tag>> {
        let path = self.root.join(name);
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        column_nbt::parse_gzip(&data)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Пишет файл целиком рядом и подменяет им старый, чтобы обрыв не оставил половину.
    fn write(&self, name: &str, root: &Tag) -> Result<()> {
        let path = self.root.join(name);
        let fail = |e: std::io::Error| format!("{}: {e}", path.display());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(fail)?;
        }
        let mut plain = Vec::new();
        column_nbt::write_named(root, &mut plain);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        let data = gzip
            .write_all(&plain)
            .and_then(|()| gzip.finish())
            .map_err(fail)?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, data).map_err(fail)?;
        std::fs::rename(&temp, &path).map_err(fail)
    }

    /// Сохраняемые данные измерения (`SavedData`): то, что лежит под `data`.
    pub fn dimension_data(&self, dimension: &Dimension, name: &str) -> Result<Option<Tag>> {
        let root = self.read(&Self::data_file(dimension, name))?;
        Ok(root.and_then(|root| root.get("data").cloned()))
    }

    pub fn save_dimension_data(&self, dimension: &Dimension, name: &str, data: Tag) -> Result<()> {
        let root = compound(vec![
            ("data", data),
            ("DataVersion", Tag::Int(DATA_VERSION)),
        ]);
        self.write(&Self::data_file(dimension, name), &root)
    }

    /// Сохраняемые данные всего мира (`SavedData` сервера): то, что лежит под `data`.
    /// Включенные и выключенные наборы данных из `level.dat`.
    pub fn data_packs(&self) -> Result<(Vec<String>, Vec<String>)> {
        let level = self.read(LEVEL)?;
        let packs = level
            .as_ref()
            .and_then(|root| root.get("Data")?.get("DataPacks"));
        let list = |key: &str| -> Vec<String> {
            let found = packs.and_then(|p| p.get(key)).and_then(Tag::as_list);
            let names = found.unwrap_or_default().iter().filter_map(Tag::as_str);
            names.map(str::to_string).collect()
        };
        Ok((list("Enabled"), list("Disabled")))
    }

    pub fn save_data_packs(&self, enabled: &[String], disabled: &[String]) -> Result<()> {
        let level = self.read(LEVEL)?;
        let mut data = fields(level.as_ref().and_then(|root| root.get("Data")));
        let list = |names: &[String]| Tag::List(names.iter().map(|n| text(n)).collect());
        let packs = compound(vec![("Enabled", list(enabled)), ("Disabled", list(disabled))]);
        set(&mut data, "DataPacks", packs);
        self.write(LEVEL, &compound(vec![("Data", Tag::Compound(data))]))
    }

    pub fn world_data(&self, name: &str) -> Result<Option<Tag>> {
        self.namespace_data("minecraft", name)
    }

    pub fn save_world_data(&self, name: &str, data: Tag) -> Result<()> {
        self.save_namespace_data("minecraft", name, data)
    }

    /// Файл `data/<пространство имен>/<имя>.dat`.
    pub fn namespace_data(&self, space: &str, name: &str) -> Result<Option<Tag>> {
        let root = self.read(&format!("data/{space}/{name}.dat"))?;
        Ok(root.and_then(|root| root.get("data").cloned()))
    }

    pub fn save_namespace_data(&self, space: &str, name: &str, data: Tag) -> Result<()> {
        let root = compound(vec![
            ("data", data),
            ("DataVersion", Tag::Int(DATA_VERSION)),
        ]);
        self.write(&format!("data/{space}/{name}.dat"), &root)
    }

    fn data_file(dimension: &Dimension, name: &str) -> String {
        let id = dimension.id.trim_start_matches("minecraft:");
        format!("dimensions/minecraft/{id}/data/minecraft/{name}.dat")
    }

    /// Данные игрока из `players/data`; если файл испорчен, берется прежняя копия.
    /// `None` для того, кто еще не заходил.
    pub fn player(&self, uuid: u128) -> Result<Option<Tag>> {
        let name = format!("players/data/{}.dat", hyphenated(uuid));
        match self.read(&name) {
            Ok(Some(tag)) => Ok(Some(tag)),
            Ok(None) => self.read(&format!("{name}_old")),
            Err(broken) => {
                // испорченный файл перепишется при выходе игрока: откладываем его копию
                let kept = self
                    .root
                    .join(format!("players/data/{}_corrupted.dat", hyphenated(uuid)));
                let _ = std::fs::copy(self.root.join(&name), kept);
                match self.read(&format!("{name}_old")) {
                    Ok(Some(tag)) => Ok(Some(tag)),
                    _ => Err(broken),
                }
            }
        }
    }

    /// Пишет данные игрока, оставляя прежний файл копией `.dat_old`.
    pub fn save_player(&self, uuid: u128, data: &Tag) -> Result<()> {
        let name = format!("players/data/{}.dat", hyphenated(uuid));
        let path = self.root.join(&name);
        if path.exists() {
            let old = self.root.join(format!("{name}_old"));
            std::fs::copy(&path, &old).map_err(|e| format!("{}: {e}", old.display()))?;
        }
        self.write(&name, data)
    }

    /// Достижения игрока как они лежат в файле (`players/advancements/<uuid>.json`).
    pub fn advancements(&self, uuid: u128) -> Result<Option<String>> {
        read_text(&self.advancements_file(uuid))
    }

    pub fn save_advancements(&self, uuid: u128, text: &str) -> Result<()> {
        write_text(&self.advancements_file(uuid), text)
    }

    /// Статистика игрока (`players/stats/<uuid>.json`).
    pub fn stats(&self, uuid: u128) -> Result<Option<String>> {
        read_text(&self.stats_file(uuid))
    }

    pub fn save_stats(&self, uuid: u128, text: &str) -> Result<()> {
        write_text(&self.stats_file(uuid), text)
    }

    fn stats_file(&self, uuid: u128) -> PathBuf {
        let name = format!("players/stats/{}.json", hyphenated(uuid));
        self.root.join(name)
    }

    fn advancements_file(&self, uuid: u128) -> PathBuf {
        let name = format!("players/advancements/{}.json", hyphenated(uuid));
        self.root.join(name)
    }

    /// `None` для нового мира.
    pub fn level(&self) -> Result<Option<LevelInfo>> {
        let Some(settings) = self.read(SETTINGS)? else {
            return Ok(None);
        };
        let seed = settings
            .get("data")
            .and_then(|d| d.get("seed"))
            .and_then(Tag::as_long)
            .ok_or_else(|| format!("{SETTINGS}: нет зерна"))?;
        let level = self.read(LEVEL)?;
        let data = level.as_ref().and_then(|l| l.get("Data"));
        let spawn = match data.and_then(|d| d.get("spawn")).and_then(|s| s.get("pos")) {
            Some(Tag::IntArray(p)) if p.len() == 3 => Some((p[0], p[1], p[2])),
            _ => None,
        };
        let angle = |name: &str| match data.and_then(|d| d.get("spawn")).and_then(|s| s.get(name)) {
            Some(&Tag::Float(v)) => v,
            _ => 0.0,
        };
        let spawn_angle = (angle("yaw"), angle("pitch"));
        let clocks = self.read(CLOCKS)?;
        let clocks = CLOCK_NAMES.map(|name| {
            let saved = clocks.as_ref().and_then(|c| c.get("data"));
            ClockData::from_nbt(saved.and_then(|d| d.get(name)))
        });
        Ok(Some(LevelInfo {
            seed,
            spawn,
            spawn_angle,
            game_time: data
                .and_then(|d| d.get("Time"))
                .and_then(Tag::as_long)
                .unwrap_or(0),
            clocks,
            weather: WeatherData::from_nbt(
                self.read(WEATHER)?.as_ref().and_then(|w| w.get("data")),
            ),
            difficulty: data
                .and_then(|d| d.get("difficulty_settings"))
                .and_then(|d| d.get("difficulty"))
                .and_then(|d| match d {
                    Tag::String(name) => DIFFICULTIES.iter().position(|&n| n == name),
                    _ => None,
                })
                .map_or(2, |at| at as u8),
        }))
    }

    /// Записывает сведения о мире. Настройки генерации пишутся только один раз.
    /// Правила игры, записанные в мире.
    pub fn game_rules(&self) -> Result<Vec<(String, RuleValue)>> {
        let saved = self.read(GAME_RULES)?;
        Ok(fields(saved.as_ref().and_then(|s| s.get("data")))
            .into_iter()
            .filter_map(|(name, tag)| match tag {
                Tag::Byte(v) => Some((name, RuleValue::Flag(v != 0))),
                Tag::Int(v) => Some((name, RuleValue::Number(v))),
                _ => None,
            })
            .collect())
    }

    /// Записывает правила; то, чего нет в списке, в файле остается.
    pub fn save_game_rules<'a>(
        &self,
        rules: impl IntoIterator<Item = (&'a str, RuleValue)>,
    ) -> Result<()> {
        let saved = self.read(GAME_RULES)?;
        let mut all = fields(saved.as_ref().and_then(|s| s.get("data")));
        for (name, value) in rules {
            let tag = match value {
                RuleValue::Flag(on) => Tag::Byte(i8::from(on)),
                RuleValue::Number(v) => Tag::Int(v),
            };
            set(&mut all, name, tag);
        }
        let file = compound(vec![
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("data", Tag::Compound(all)),
        ]);
        self.write(GAME_RULES, &file)
    }

    /// Вид мира по записанным настройкам генератора; `None`, если их еще нет.
    pub fn world_type(&self) -> Result<Option<WorldType>> {
        let Some(root) = self.read(SETTINGS)? else {
            return Ok(None);
        };
        let generator = root
            .get("data")
            .and_then(|d| d.get("dimensions")?.get("minecraft:overworld")?.get("generator"));
        if let Some(generator) = generator
            && generator.get("type").and_then(Tag::as_str) == Some("minecraft:flat")
            && let Some(settings) = generator.get("settings")
        {
            let flat = Box::leak(Box::new(read_flat(settings)));
            return Ok(Some(WorldType::Flat(flat)));
        }
        let source = generator.and_then(|g| g.get("biome_source"));
        let fixed = source
            .filter(|s| s.get("type").and_then(Tag::as_str) == Some("minecraft:fixed"))
            .and_then(|s| s.get("biome")?.as_str());
        if let Some(biome) = fixed {
            let biome = biome.trim_start_matches("minecraft:").to_string();
            // имя биома живет столько же, сколько генератор
            return Ok(Some(WorldType::SingleBiome(biome.leak())));
        }
        Ok(Some(
            match generator.and_then(|g| g.get("settings")?.as_str()) {
                Some("minecraft:large_biomes") => WorldType::LargeBiomes,
                Some("minecraft:amplified") => WorldType::Amplified,
                _ => WorldType::Normal,
            },
        ))
    }

    /// Строятся ли в мире структуры; `None`, если настройки еще не записаны.
    pub fn generate_structures(&self) -> Result<Option<bool>> {
        let Some(root) = self.read(SETTINGS)? else {
            return Ok(None);
        };
        let flag = root.get("data").and_then(|d| d.get("generate_structures"));
        Ok(Some(flag != Some(&Tag::Byte(0))))
    }

    /// Записывает настройки генератора нового мира; имеющиеся не трогает.
    pub fn save_generator(&self, seed: i64, kind: WorldType, structures: bool) -> Result<()> {
        if self.read(SETTINGS)?.is_some() {
            return Ok(());
        }
        let settings = compound(vec![
            ("seed", Tag::Long(seed)),
            ("generate_structures", Tag::Byte(i8::from(structures))),
            ("bonus_chest", Tag::Byte(0)),
            ("dimensions", dimensions(kind)),
        ]);
        let file = compound(vec![
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("data", settings),
        ]);
        self.write(SETTINGS, &file)
    }

    pub fn save_level(&self, info: &LevelInfo) -> Result<()> {
        let versioned = |data: Tag| {
            compound(vec![
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("data", data),
            ])
        };
        self.save_generator(info.seed, WorldType::Normal, true)?;

        let clocks = self.read(CLOCKS)?;
        let mut all = fields(clocks.as_ref().and_then(|c| c.get("data")));
        for (name, clock) in CLOCK_NAMES.into_iter().zip(info.clocks) {
            let saved = clocks.as_ref().and_then(|c| c.get("data"));
            let mut one = fields(saved.and_then(|d| d.get(name)));
            set(&mut one, "total_ticks", Tag::Long(clock.total_ticks));
            set(&mut one, "partial_tick", Tag::Float(clock.partial_tick));
            set(&mut one, "rate", Tag::Float(clock.rate));
            set(&mut one, "paused", Tag::Byte(i8::from(clock.paused)));
            set(&mut all, name, Tag::Compound(one));
        }
        self.write(CLOCKS, &versioned(Tag::Compound(all)))?;
        self.write(WEATHER, &versioned(info.weather.to_nbt()))?;

        let level = self.read(LEVEL)?;
        let mut data = fields(level.as_ref().and_then(|l| l.get("Data")));
        let name = self
            .root
            .file_name()
            .map_or("world".into(), |n| n.to_string_lossy());
        let version = compound(vec![
            ("Id", Tag::Int(DATA_VERSION)),
            ("Name", text("26.2")),
            ("Series", text("main")),
            ("Snapshot", Tag::Byte(0)),
        ]);
        set(&mut data, "DataVersion", Tag::Int(DATA_VERSION));
        set(&mut data, "version", Tag::Int(19133));
        set(&mut data, "Version", version);
        set(&mut data, "Time", Tag::Long(info.game_time));
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        set(&mut data, "LastPlayed", Tag::Long(now));
        if let Some((x, y, z)) = info.spawn {
            let spawn = compound(vec![
                ("dimension", text("minecraft:overworld")),
                ("pos", Tag::IntArray(vec![x, y, z])),
                ("yaw", Tag::Float(info.spawn_angle.0)),
                ("pitch", Tag::Float(info.spawn_angle.1)),
            ]);
            set(&mut data, "spawn", spawn);
        }
        set_default(&mut data, "LevelName", Tag::String(name.into_owned()));
        set_default(&mut data, "GameType", Tag::Int(1));
        set_default(&mut data, "allowCommands", Tag::Byte(1));
        set_default(&mut data, "initialized", Tag::Byte(1));
        set_default(&mut data, "WasModded", Tag::Byte(0));
        let saved = data
            .iter()
            .find(|(n, _)| n == "difficulty_settings")
            .map(|(_, tag)| tag);
        let mut difficulty = fields(saved);
        let name = DIFFICULTIES[usize::from(info.difficulty).min(3)];
        set(&mut difficulty, "difficulty", text(name));
        set_default(&mut difficulty, "hardcore", Tag::Byte(0));
        set_default(&mut difficulty, "locked", Tag::Byte(0));
        set(&mut data, "difficulty_settings", Tag::Compound(difficulty));
        let packs = compound(vec![
            ("Enabled", Tag::List(vec![text("vanilla")])),
            ("Disabled", Tag::List(Vec::new())),
        ]);
        set_default(&mut data, "DataPacks", packs);
        let features = Tag::List(vec![text("minecraft:vanilla")]);
        set_default(&mut data, "enabled_features", features);
        set_default(&mut data, "ServerBrands", Tag::List(vec![text("Column")]));
        self.write(LEVEL, &compound(vec![("Data", Tag::Compound(data))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_files_keep_a_backup_and_survive_damage() {
        let dir = std::env::temp_dir().join(format!("column-players-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let world = WorldDir::open(&dir).unwrap();
        let uuid = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        assert_eq!(world.player(uuid), Ok(None));

        let data = |health| compound(vec![("Health", Tag::Float(health))]);
        world.save_player(uuid, &data(20.0)).unwrap();
        world.save_player(uuid, &data(7.0)).unwrap();
        assert_eq!(world.player(uuid), Ok(Some(data(7.0))));
        let file = dir.join("players/data/01234567-89ab-cdef-0123-456789abcdef.dat");
        assert!(file.is_file());

        // испорченный файл: берется прежняя копия, а сам он откладывается в сторону
        std::fs::write(&file, b"not gzip").unwrap();
        assert_eq!(world.player(uuid), Ok(Some(data(20.0))));
        let kept = dir.join("players/data/01234567-89ab-cdef-0123-456789abcdef_corrupted.dat");
        assert_eq!(std::fs::read(kept).unwrap(), b"not gzip");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
