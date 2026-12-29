//! Измерения ванильного набора данных (`data/minecraft/dimension_type`): то, от чего зависят
//! генерация, свет и правила блоков.

use crate::features::providers::Vertical;
use crate::flat::FlatSettings;

/// Вид мира (`world_preset`): что меняется в обычном измерении.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum WorldType {
    #[default]
    Normal,
    LargeBiomes,
    Amplified,
    /// `single_biome_surface` с этим биомом.
    SingleBiome(&'static str),
    /// Плоский мир (`flat`).
    Flat(&'static FlatSettings),
}

impl WorldType {
    /// Настройки шума обычного измерения.
    pub fn noise_settings(self) -> &'static str {
        match self {
            Self::LargeBiomes => "minecraft:large_biomes",
            Self::Amplified => "minecraft:amplified",
            Self::Normal | Self::SingleBiome(_) | Self::Flat(_) => "minecraft:overworld",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Dimension {
    /// Имя измерения, им же называется его тип.
    pub id: &'static str,
    /// Настройки шума (`worldgen/noise_settings`).
    pub noise_settings: &'static str,
    pub vert: Vertical,
    /// `logical_height`: выше этого порталы и растения хоруса не появляются.
    pub logical_height: i32,
    /// `has_skylight`.
    pub sky_light: bool,
    /// `Level.canHaveWeather`: небо открыто и это не Край.
    pub weather: bool,
    /// `gameplay/fast_lava`: лава течет быстрее и дальше.
    pub fast_lava: bool,
    /// `gameplay/water_evaporates`: вода из ведра испаряется.
    pub water_evaporates: bool,
    /// `infiniburn`: на этих блоках огонь не гаснет.
    pub infiniburn: &'static str,
    /// `coordinate_scale`: во сколько раз шаг здесь длиннее шага в Верхнем мире.
    pub coordinate_scale: f64,
}

impl Dimension {
    pub const OVERWORLD: Dimension = Dimension {
        id: "minecraft:overworld",
        noise_settings: "minecraft:overworld",
        vert: Vertical {
            min_y: -64,
            height: 384,
        },
        logical_height: 384,
        sky_light: true,
        weather: true,
        fast_lava: false,
        water_evaporates: false,
        infiniburn: "minecraft:infiniburn_overworld",
        coordinate_scale: 1.0,
    };

    pub const NETHER: Dimension = Dimension {
        id: "minecraft:the_nether",
        noise_settings: "minecraft:nether",
        vert: Vertical {
            min_y: 0,
            height: 256,
        },
        logical_height: 128,
        sky_light: false,
        weather: false,
        fast_lava: true,
        water_evaporates: true,
        infiniburn: "minecraft:infiniburn_nether",
        coordinate_scale: 8.0,
    };

    pub const END: Dimension = Dimension {
        id: "minecraft:the_end",
        noise_settings: "minecraft:end",
        vert: Vertical {
            min_y: 0,
            height: 256,
        },
        logical_height: 256,
        sky_light: true,
        weather: false,
        fast_lava: false,
        water_evaporates: false,
        infiniburn: "minecraft:infiniburn_end",
        coordinate_scale: 1.0,
    };

    /// В порядке, в котором измерения перечисляет ваниль.
    pub const ALL: [&'static Dimension; 3] = [&Self::OVERWORLD, &Self::NETHER, &Self::END];

    /// Номер в [`Dimension::ALL`].
    pub fn index(&self) -> usize {
        match self.id {
            "minecraft:the_nether" => 1,
            "minecraft:the_end" => 2,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::DataDir;

    /// Константы сверяются с данными ванили.
    #[test]
    fn matches_dimension_types() {
        let Some(data) = DataDir::vanilla() else {
            return;
        };
        for d in Dimension::ALL {
            let name = d.id.trim_start_matches("minecraft:");
            let file = data
                .root()
                .join(format!("data/minecraft/dimension_type/{name}.json"));
            let text = std::fs::read_to_string(file).unwrap();
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            let int = |key: &str| v.get(key).and_then(|v| v.as_i64()).unwrap() as i32;
            let flag = |key: &str| v.get(key).and_then(|v| v.as_bool()).unwrap();
            assert_eq!(int("min_y"), d.vert.min_y, "{}", d.id);
            assert_eq!(int("height"), d.vert.height, "{}", d.id);
            assert_eq!(int("logical_height"), d.logical_height, "{}", d.id);
            assert_eq!(flag("has_skylight"), d.sky_light, "{}", d.id);
            let sky = d.sky_light && !flag("has_ceiling") && d.id != Dimension::END.id;
            assert_eq!(sky, d.weather, "{}", d.id);
            let attribute = |key: &str| {
                let attributes = v.get("attributes").unwrap();
                attributes.get(key).and_then(|v| v.as_bool()) == Some(true)
            };
            assert_eq!(attribute("minecraft:gameplay/fast_lava"), d.fast_lava);
            assert_eq!(
                attribute("minecraft:gameplay/water_evaporates"),
                d.water_evaporates
            );
            let infiniburn = v.get("infiniburn").and_then(|v| v.as_str()).unwrap();
            assert_eq!(infiniburn.trim_start_matches('#'), d.infiniburn);
            let scale = v.get("coordinate_scale").and_then(|v| v.as_f64()).unwrap();
            assert_eq!(scale, d.coordinate_scale);
        }
    }
}
