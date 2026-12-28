//! Структуры: размещение (`structure_set`), старты и части.

pub mod bbox;
pub mod beardifier;
pub mod end_city;
pub mod fortress;
pub mod fortress_place;
pub mod generate;
pub mod jigsaw;
pub mod mansion;
pub mod mansion_place;
pub mod mineshaft;
pub mod mineshaft_place;
pub mod monument;
pub mod monument_place;
pub mod piece;
pub mod place;
pub mod placement;
pub mod scattered;
pub mod stronghold;
pub mod stronghold_place;
pub mod toolkit;
pub mod world;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Прочитанное с диска, общее для всех генераторов измерения: у потоков нет нужды читать одно и то
/// же каждому.
#[derive(Default)]
pub(crate) struct Parts {
    pub(super) templates: Mutex<HashMap<String, Arc<crate::features::template::Template>>>,
    pub(super) pools: Mutex<HashMap<String, Option<Arc<jigsaw::Pool>>>>,
}
