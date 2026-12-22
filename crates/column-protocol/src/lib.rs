//! Протокол Java-клиента 26.2: примитивы, кадры со сжатием, номера пакетов, разбор входящих и
//! сборка исходящих. Крейт не знает о мире: содержимое чанков задается номерами состояний.

pub mod chunk;
pub mod clientbound;
pub mod frame;
pub mod ids;
pub mod item;
pub mod serverbound;
pub mod text;
pub mod wire;

/// Номер версии протокола.
pub const PROTOCOL_VERSION: i32 = 776;
/// Название версии игры, какое видят клиенты.
pub const GAME_VERSION: &str = "26.2";

pub type Result<T> = std::result::Result<T, String>;
