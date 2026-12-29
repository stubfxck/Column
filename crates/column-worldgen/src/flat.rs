//! Плоский мир (`FlatLevelSource`): слои блоков снизу вверх и один биом. Шума, поверхности и
//! карверов нет, особенности биома и постройки включаются настройками.

/// Настройки плоского мира (`FlatLevelGeneratorSettings`).
#[derive(Debug, PartialEq)]
pub struct FlatSettings {
    /// Слои снизу вверх: блок и толщина.
    pub layers: Vec<(String, u32)>,
    pub biome: String,
    /// Растительность, руды и прочие особенности биома (`features`).
    pub features: bool,
    /// Лавовые озера (`lakes`).
    pub lakes: bool,
    /// Наборы построек (`structure_overrides`); `None` это все наборы.
    pub structures: Option<Vec<String>>,
}

impl Default for FlatSettings {
    /// `FlatLevelGeneratorSettings.getDefault`.
    fn default() -> Self {
        let layer = |name: &str, height| (name.to_string(), height);
        Self {
            layers: vec![
                layer("minecraft:bedrock", 1),
                layer("minecraft:dirt", 2),
                layer("minecraft:grass_block", 1),
            ],
            biome: "plains".into(),
            features: false,
            lakes: false,
            structures: Some(vec![
                "minecraft:strongholds".into(),
                "minecraft:villages".into(),
            ]),
        }
    }
}

impl FlatSettings {
    /// Берется ли шаг особенностей биома (`adjustGenerationSettings`): шаги построек (3 и 4) не
    /// берутся никогда, озера (1) добавляет и `lakes`.
    pub fn has_step(&self, step: usize) -> bool {
        match step {
            1 => self.features || self.lakes,
            3 | 4 => false,
            _ => self.features,
        }
    }
}
