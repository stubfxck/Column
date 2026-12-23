//! Мир на диске в формате ванили 26.2: region-файлы Anvil с чанками в NBT, `level.dat` и
//! настройки генерации.

mod chunk;
mod entities;
mod level;
mod poi;
mod region;
mod store;

pub use chunk::ChunkFormat;
pub use entities::EntityFiles;
pub use level::{CLOCK_NAMES, ClockData, LevelInfo, RuleValue, WeatherData, WorldDir};
pub use poi::{load_portals, save_portals};
pub use store::WorldStore;

pub type Result<T> = std::result::Result<T, String>;

/// `DataVersion` поддерживаемой версии игры (26.2).
pub const DATA_VERSION: i32 = 4903;
