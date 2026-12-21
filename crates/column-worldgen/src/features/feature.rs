//! Настроенные фичи (`ConfiguredFeature`): разбор конфигурации и размещение.

use serde_json::Value;

use super::FRandom;
use super::level::FeatureLevel;
use super::ore::{OreConfig, place_ore, place_scattered_ore};
use super::placement::ParseCtx;
use crate::data::Result;

#[derive(Debug, Clone)]
pub enum ConfiguredFeature {
    Ore(OreConfig),
    ScatteredOre(OreConfig),
}

/// Типы фич, которые умеет разбирать `ConfiguredFeature::parse`.
pub fn is_supported(feature_type: &str) -> bool {
    matches!(feature_type, "minecraft:ore" | "minecraft:scattered_ore")
}

impl ConfiguredFeature {
    pub fn parse(ctx: &ParseCtx, kind: &str, config: &Value) -> Result<Self> {
        Ok(match kind {
            "minecraft:ore" => Self::Ore(OreConfig::parse(ctx.data, config)?),
            "minecraft:scattered_ore" => Self::ScatteredOre(OreConfig::parse(ctx.data, config)?),
            other => return Err(format!("фича {other} не поддержана")),
        })
    }

    /// `Feature.place(config, level, generator, random, origin)`: сначала проверка записи в начале.
    pub fn place(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        origin: (i32, i32, i32),
    ) -> bool {
        if !level.can_write(origin.0, origin.2) {
            return false;
        }
        match self {
            Self::Ore(c) => place_ore(level, random, c, origin),
            Self::ScatteredOre(c) => place_scattered_ore(level, random, c, origin),
        }
    }
}
