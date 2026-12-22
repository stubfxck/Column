//! Жидкость блока (`FluidState`) и номера ее типов: под ними тики жидкостей стоят в очереди.

use crate::blocks::StateId;
use crate::features::level::{BlockData, flag};

/// Типы жидкостей в порядке реестра.
pub const FLOWING_WATER: u32 = 1;
pub const WATER: u32 = 2;
pub const FLOWING_LAVA: u32 = 3;
pub const LAVA: u32 = 4;

const NAMES: [(u32, &str); 4] = [
    (FLOWING_WATER, "minecraft:flowing_water"),
    (WATER, "minecraft:water"),
    (FLOWING_LAVA, "minecraft:flowing_lava"),
    (LAVA, "minecraft:lava"),
];

/// Имя типа жидкости, как в NBT чанка.
pub fn name(kind: u32) -> &'static str {
    NAMES
        .iter()
        .find(|&&(id, _)| id == kind)
        .map_or("minecraft:empty", |&(_, name)| name)
}

pub fn from_name(name: &str) -> Option<u32> {
    NAMES
        .iter()
        .find(|&&(_, known)| known == name)
        .map(|&(id, _)| id)
}

/// Блок `LiquidBlockContainer`: с водой внутри (`waterlogged`), ламинария и морская трава.
pub fn is_container(data: &BlockData, state: StateId) -> bool {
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

/// Жидкость в клетке.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fluid {
    pub lava: bool,
    pub source: bool,
    /// Объем от 1 до 8, у источника 8.
    pub amount: u8,
    pub falling: bool,
}

impl Fluid {
    /// `BlockState.getFluidState`; `None` вместо пустой жидкости.
    pub fn of(data: &BlockData, state: StateId) -> Option<Self> {
        let flags = data.flags(state);
        if flags & flag::FLUID == 0 {
            return None;
        }
        let lava = flags & flag::LAVA != 0;
        if flags & flag::SOURCE != 0 {
            return Some(Self::source(lava));
        }
        // текучими бывают только сами блоки воды и лавы: уровень идет номером состояния
        let level = (state - data.reg.block_of(state).first_state) as u8;
        let falling = level >= 8;
        Some(Self {
            lava,
            source: false,
            amount: if falling { 8 } else { 8 - level },
            falling,
        })
    }

    pub fn source(lava: bool) -> Self {
        Self {
            lava,
            source: true,
            amount: 8,
            falling: false,
        }
    }

    pub fn flowing(lava: bool, amount: u8, falling: bool) -> Self {
        Self {
            lava,
            source: false,
            amount,
            falling,
        }
    }

    /// Тип для очереди тиков.
    pub fn kind(self) -> u32 {
        match (self.lava, self.source) {
            (false, false) => FLOWING_WATER,
            (false, true) => WATER,
            (true, false) => FLOWING_LAVA,
            (true, true) => LAVA,
        }
    }

    /// `createLegacyBlock`: блок воды или лавы с этой жидкостью.
    pub fn block(self, data: &BlockData) -> StateId {
        let level = if self.source {
            0
        } else {
            8 - self.amount.min(8) + if self.falling { 8 } else { 0 }
        };
        data.liquid_block(self.lava) + StateId::from(level)
    }
}
