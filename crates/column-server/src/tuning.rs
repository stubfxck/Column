//! Настройки самого ядра (`customisation/core.properties`): режим и то, чем он может отступить
//! от ванили. Файл перечитывается на ходу.

use std::path::PathBuf;
use std::time::SystemTime;

use crate::properties;

/// Что пишется в новый файл настроек.
pub const TEMPLATE: &str = "\
# Настройки ядра Column. Сервер замечает изменения сам, перезапуск не нужен.
#
# mode:
#   vanilla      все как в оригинале, остальные строки не действуют;
#   performance  быстрее ценой точности, значения готовые;
#   custom       значения берутся из строк ниже, чего нет, то как в ванили.
mode=vanilla

# Предел чудовищ и животных вокруг игроков.
#monster-limit=70
#creature-limit=10
# Раз во сколько тиков появляются чудовища.
#monster-spawn-period=1
# Мобы дальше этого числа блоков от всех игроков думают реже (0: все каждый тик).
#mob-ai-range=0
#distant-mob-period=4
# Сколько тиков лежит предмет и торчит стрела.
#item-lifetime=6000
#arrow-lifetime=1200
# На каком расстоянии одинаковые предметы сливаются.
#item-merge-radius=0.5
# Поиски (/locate): как далеко искать и сколько ядер им отдавать (0: половина).
# Радиус биомов и мест в блоках, структур в ячейках их решетки.
#locate-biome-radius=6400
#locate-structure-radius=100
#locate-poi-radius=256
#locate-threads=0
# Выключатели отдельных механик.
#hoppers=true
#fluid-flow=true
#falling-blocks=true
#leaf-decay=true
";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Vanilla,
    Performance,
    Custom,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
            Self::Performance => "performance",
            Self::Custom => "custom",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tuning {
    pub mode: Mode,
    pub monster_limit: usize,
    pub creature_limit: usize,
    pub monster_spawn_period: i64,
    /// 0 значит, что все мобы живут каждый тик.
    pub mob_ai_range: f64,
    pub distant_mob_period: i64,
    pub item_lifetime: i32,
    pub arrow_lifetime: i32,
    pub item_merge_radius: f64,
    pub hoppers: bool,
    pub fluid_flow: bool,
    pub falling_blocks: bool,
    pub leaf_decay: bool,
    pub locate_biome_radius: i32,
    pub locate_structure_radius: i32,
    pub locate_poi_radius: i32,
    /// 0 значит половину ядер.
    pub locate_threads: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self::VANILLA
    }
}

impl Tuning {
    pub const VANILLA: Self = Self {
        mode: Mode::Vanilla,
        monster_limit: 70,
        creature_limit: 10,
        monster_spawn_period: 1,
        mob_ai_range: 0.0,
        distant_mob_period: 4,
        item_lifetime: 6000,
        arrow_lifetime: 1200,
        item_merge_radius: 0.5,
        hoppers: true,
        fluid_flow: true,
        falling_blocks: true,
        leaf_decay: true,
        locate_biome_radius: 6400,
        locate_structure_radius: 100,
        locate_poi_radius: 256,
        locate_threads: 0,
    };

    pub const PERFORMANCE: Self = Self {
        mode: Mode::Performance,
        monster_limit: 50,
        monster_spawn_period: 2,
        mob_ai_range: 32.0,
        arrow_lifetime: 300,
        item_merge_radius: 2.0,
        ..Self::VANILLA
    };

    /// Разбирает файл. Непонятные строки не мешают остальным: о них возвращаются замечания.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let pairs = properties::parse(text);
        let mut warnings = Vec::new();
        let mode = pairs.iter().rev().find(|(key, _)| key == "mode");
        let mode = match mode.map(|(_, value)| value.trim().to_ascii_lowercase()) {
            None => Mode::Vanilla,
            Some(name) => match name.as_str() {
                "vanilla" => Mode::Vanilla,
                "performance" => Mode::Performance,
                "custom" => Mode::Custom,
                _ => {
                    warnings.push(format!("mode={name}: такого режима нет, взят vanilla"));
                    Mode::Vanilla
                }
            },
        };
        let mut tuning = match mode {
            Mode::Performance => Self::PERFORMANCE,
            Mode::Vanilla | Mode::Custom => Self::VANILLA,
        };
        tuning.mode = mode;
        for (key, value) in pairs.iter().filter(|(key, _)| key != "mode") {
            if mode != Mode::Custom {
                warnings.push(format!("{key}: действует только при mode=custom"));
            } else if let Err(e) = tuning.set(key, value.trim()) {
                warnings.push(format!("{key}={value}: {e}"));
            }
        }
        (tuning, warnings)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let whole = |min: i64, max: i64| {
            let number = value.parse::<i64>().ok();
            number
                .filter(|n| (min..=max).contains(n))
                .ok_or(format!("нужно число от {min} до {max}"))
        };
        let real = |max: f64| {
            let number = value.parse::<f64>().ok();
            number
                .filter(|n| (0.0..=max).contains(n))
                .ok_or(format!("нужно число от 0 до {max}"))
        };
        let flag = || {
            value
                .parse::<bool>()
                .map_err(|_| "нужно true или false".to_string())
        };
        match key {
            "monster-limit" => self.monster_limit = whole(0, 10_000)? as usize,
            "creature-limit" => self.creature_limit = whole(0, 10_000)? as usize,
            "monster-spawn-period" => self.monster_spawn_period = whole(1, 72_000)?,
            "mob-ai-range" => self.mob_ai_range = real(1024.0)?,
            "distant-mob-period" => self.distant_mob_period = whole(1, 1200)?,
            "item-lifetime" => self.item_lifetime = whole(1, i64::from(i32::MAX))? as i32,
            "arrow-lifetime" => self.arrow_lifetime = whole(1, i64::from(i32::MAX))? as i32,
            "item-merge-radius" => self.item_merge_radius = real(8.0)?,
            "hoppers" => self.hoppers = flag()?,
            "fluid-flow" => self.fluid_flow = flag()?,
            "falling-blocks" => self.falling_blocks = flag()?,
            "leaf-decay" => self.leaf_decay = flag()?,
            "locate-biome-radius" => self.locate_biome_radius = whole(32, 200_000)? as i32,
            "locate-structure-radius" => self.locate_structure_radius = whole(1, 1000)? as i32,
            "locate-poi-radius" => self.locate_poi_radius = whole(1, 4096)? as i32,
            "locate-threads" => self.locate_threads = whole(0, 256)? as usize,
            _ => return Err("такой настройки нет".into()),
        }
        Ok(())
    }
}

/// Файл настроек, за переменами которого следят.
pub struct Watched {
    path: Option<PathBuf>,
    stamp: Option<SystemTime>,
}

impl Watched {
    /// Открывает файл, а если его еще нет, заводит по шаблону.
    pub fn open(path: Option<PathBuf>) -> (Self, Tuning) {
        if let Some(path) = path.as_ref().filter(|p| !p.exists()) {
            let folder = path.parent().filter(|f| !f.as_os_str().is_empty());
            let written = folder
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(path, TEMPLATE));
            if let Err(e) = written {
                eprintln!("{}: не записан: {e}", path.display());
            }
        }
        let mut watched = Self { path, stamp: None };
        let tuning = watched.changed().unwrap_or_default();
        (watched, tuning)
    }

    /// Новые настройки, если файл изменился с прошлого раза. Пропавший файл ничего не меняет.
    pub fn changed(&mut self) -> Option<Tuning> {
        let path = self.path.as_ref()?;
        let stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
        if self.stamp == Some(stamp) {
            return None;
        }
        self.stamp = Some(stamp);
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                return None;
            }
        };
        let (tuning, warnings) = Tuning::parse(&text);
        for warning in warnings {
            eprintln!("{}: {warning}", path.display());
        }
        Some(tuning)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_is_plain_vanilla() {
        assert_eq!(Tuning::parse(TEMPLATE), (Tuning::VANILLA, Vec::new()));
        // раскомментированные строки шаблона дают те же значения
        let open: String = TEMPLATE
            .lines()
            .map(|line| match line.strip_prefix('#') {
                Some(rest) if rest.contains('=') && !rest.starts_with(' ') => rest,
                _ => line,
            })
            .map(|line| line.replace("mode=vanilla", "mode=custom") + "\n")
            .collect();
        let (tuning, warnings) = Tuning::parse(&open);
        assert_eq!(warnings, Vec::<String>::new());
        let vanilla = Tuning {
            mode: Mode::Custom,
            ..Tuning::VANILLA
        };
        assert_eq!(tuning, vanilla);
    }

    #[test]
    fn a_missing_file_is_written_and_watched() {
        let folder = std::env::temp_dir().join(format!("column-watch-{}", std::process::id()));
        let file = folder.join("customisation/core.properties");
        let (mut watched, tuning) = Watched::open(Some(file.clone()));
        assert_eq!(tuning, Tuning::VANILLA);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), TEMPLATE);
        assert_eq!(watched.changed(), None);
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::write(&file, "mode=performance\n").unwrap();
        let handle = std::fs::File::options().write(true).open(&file).unwrap();
        handle.set_modified(later).unwrap();
        assert_eq!(watched.changed(), Some(Tuning::PERFORMANCE));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn modes_choose_the_values() {
        let (tuning, warnings) = Tuning::parse("mode=performance\nhoppers=false\n");
        assert_eq!(tuning, Tuning::PERFORMANCE);
        assert_eq!(warnings.len(), 1);
        let text = "mode=custom\nhoppers=false\nmonster-limit=many\nshiny=1\n";
        let (tuning, warnings) = Tuning::parse(text);
        assert!(!tuning.hoppers);
        assert_eq!(tuning.monster_limit, 70);
        assert_eq!(warnings.len(), 2);
    }
}
