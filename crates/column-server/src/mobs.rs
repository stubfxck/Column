//! Виды существ: коробка, атрибуты и повадки. Числа коробок и атрибутов берутся из самой ванили
//! (`derived/entities.txt`, `tools/oracle/EntityOracle.java`), повадки описаны здесь.

use column_protocol::text::Text;
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;

use crate::registries::Registries;

/// Один вид существа.
pub(crate) struct Kind {
    pub name: String,
    /// Номер в реестре типов сущностей.
    pub id: i32,
    pub monster: bool,
    pub width: f64,
    pub height: f64,
    pub eye: f64,
    /// Дальность, с которой клиент видит существо, в блоках.
    pub range: f64,
    /// Как часто передается движение, в тиках.
    pub interval: i32,
    pub fire_immune: bool,
    pub loot: Option<String>,
    pub health: f32,
    pub speed: f64,
    pub damage: f32,
    pub follow: f64,
    pub armor: f32,
    pub toughness: f32,
    pub sturdy: f64,
    pub step: f64,
    pub temper: Temper,
}

/// Как существо себя ведет.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Temper {
    /// Бродит и убегает, когда бьют: множитель скорости бегства.
    Passive(f64),
    /// Само нападает на игроков.
    Hostile,
    /// Взрывается рядом с игроком.
    Exploding,
    /// Дает сдачи, когда бьют.
    Neutral,
}

/// Множитель скорости прогулки и сколько опыта оставляет.
impl Kind {
    /// Название вида для сообщений.
    pub fn title(&self) -> Text {
        Text::translate(
            format!("entity.{}", self.name.replace(':', ".")),
            Vec::new(),
        )
    }

    pub fn stroll(&self) -> f64 {
        match self.name.as_str() {
            "minecraft:creeper" | "minecraft:spider" | "minecraft:cave_spider" => 0.8,
            _ => 1.0,
        }
    }

    /// Горит под солнцем.
    pub fn burns_in_sun(&self) -> bool {
        matches!(
            self.name.as_str(),
            "minecraft:zombie"
                | "minecraft:zombie_villager"
                | "minecraft:drowned"
                | "minecraft:skeleton"
                | "minecraft:stray"
                | "minecraft:bogged"
                | "minecraft:phantom"
        )
    }

    /// Звуки `entity.<имя>.<что>`.
    pub fn sound(&self, what: &str) -> String {
        let name = self.name.trim_start_matches("minecraft:");
        format!("minecraft:entity.{name}.{what}")
    }
}

fn temper(name: &str, monster: bool) -> Temper {
    match name {
        "cow" | "mooshroom" => Temper::Passive(2.0),
        "chicken" => Temper::Passive(1.4),
        "creeper" => Temper::Exploding,
        "enderman" | "zombified_piglin" | "iron_golem" | "wolf" | "bee" | "polar_bear"
        | "llama" | "trader_llama" | "dolphin" => Temper::Neutral,
        _ if monster => Temper::Hostile,
        _ => Temper::Passive(1.25),
    }
}

#[derive(Default)]
pub(crate) struct Kinds {
    list: Vec<Kind>,
    by_name: FxHashMap<String, usize>,
}

impl Kinds {
    /// Только живые виды: у остальных нет здоровья. Без выгрузки из ванили существ нет.
    pub fn load(data: &DataDir, registries: &Registries) -> Self {
        let path = data.root().join("derived/entities.txt");
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut kinds = Self::default();
        for line in text.lines() {
            let mut words = line.split(' ');
            let mut next = || words.next().unwrap_or("");
            let name = next().to_string();
            let category = next().to_string();
            let numbers: [f64; 6] = std::array::from_fn(|_| next().parse().unwrap_or(0.0));
            let loot = Some(next().to_string()).filter(|l| l != "-");
            let attributes: FxHashMap<&str, f64> = words
                .filter_map(|word| {
                    let (key, value) = word.split_once('=')?;
                    Some((key, value.parse().ok()?))
                })
                .collect();
            let (Some(&health), Ok(id)) = (
                attributes.get("health"),
                registries.id("entity_type", &name),
            ) else {
                continue;
            };
            if name == "minecraft:player" || name == "minecraft:armor_stand" {
                continue;
            }
            let get = |key: &str| attributes.get(key).copied().unwrap_or(0.0);
            let [width, height, eye, range, interval, fire] = numbers;
            let monster = category == "monster";
            let temper = temper(name.trim_start_matches("minecraft:"), monster);
            kinds.by_name.insert(name.clone(), kinds.list.len());
            kinds.list.push(Kind {
                name,
                id,
                monster,
                width,
                height,
                eye,
                range: range * 16.0,
                interval: interval as i32,
                fire_immune: fire != 0.0,
                loot,
                health: health as f32,
                speed: get("speed"),
                damage: get("damage") as f32,
                follow: get("follow"),
                armor: get("armor") as f32,
                toughness: get("toughness") as f32,
                sturdy: get("sturdy"),
                step: get("step"),
                temper,
            });
        }
        kinds
    }

    /// Номер вида по имени с `minecraft:`.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub fn get(&self, index: usize) -> &Kind {
        &self.list[index]
    }
}
