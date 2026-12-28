//! Виды существ: коробка, атрибуты и повадки. Числа коробок и атрибутов берутся из самой ванили
//! (`derived/entities.txt`, `tools/oracle/EntityOracle.java`), повадки описаны здесь.

use column_protocol::text::Text;
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use serde_json::Value;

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
    /// Нападает из лука.
    Shooting,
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

    /// Слизень или магмовый куб: прыгает, растет в размерах и делится.
    pub fn cube(&self) -> bool {
        matches!(
            self.name.as_str(),
            "minecraft:slime" | "minecraft:magma_cube"
        )
    }

    pub fn enderman(&self) -> bool {
        self.name == "minecraft:enderman"
    }

    pub fn witch(&self) -> bool {
        self.name == "minecraft:witch"
    }

    pub fn blaze(&self) -> bool {
        self.name == "minecraft:blaze"
    }

    pub fn ghast(&self) -> bool {
        self.name == "minecraft:ghast"
    }

    pub fn magma(&self) -> bool {
        self.name == "minecraft:magma_cube"
    }

    /// Тег `fall_damage_immune` среди существ, что есть у сервера.
    pub fn light_footed(&self) -> bool {
        matches!(
            self.name.as_str(),
            "minecraft:blaze"
                | "minecraft:breeze"
                | "minecraft:ghast"
                | "minecraft:happy_ghast"
                | "minecraft:phantom"
                | "minecraft:magma_cube"
                | "minecraft:shulker"
                | "minecraft:chicken"
                | "minecraft:bat"
                | "minecraft:bee"
                | "minecraft:allay"
                | "minecraft:cat"
                | "minecraft:ocelot"
                | "minecraft:parrot"
                | "minecraft:wither"
                | "minecraft:iron_golem"
                | "minecraft:snow_golem"
                | "minecraft:copper_golem"
        )
    }

    /// Держится на месте: шалкер прирос к блоку, а стражи плавать пока не умеют.
    pub fn anchored(&self) -> bool {
        matches!(
            self.name.as_str(),
            "minecraft:shulker" | "minecraft:guardian" | "minecraft:elder_guardian"
        )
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
        "skeleton" | "stray" | "bogged" | "parched" => Temper::Shooting,
        "enderman" | "zombified_piglin" | "iron_golem" | "snow_golem" | "wolf" | "bee"
        | "polar_bear" | "llama" | "trader_llama" | "dolphin" => Temper::Neutral,
        _ if monster => Temper::Hostile,
        _ => Temper::Passive(1.25),
    }
}

/// Кто может появиться в биоме.
pub(crate) struct Spawn {
    /// Нет, если такой вид сервер пока не умеет: его доля в весах все равно занята.
    pub kind: Option<usize>,
    pub weight: i32,
    pub min: i32,
    pub max: i32,
}

/// Два сорта, что появляются на суше: чудовища и животные.
#[derive(Default)]
pub(crate) struct Spawners {
    pub monster: Vec<Spawn>,
    pub creature: Vec<Spawn>,
    /// Водные: кальмары и дельфины, рыбы, светящиеся кальмары.
    pub water: Vec<Spawn>,
    pub ambient: Vec<Spawn>,
    pub deep: Vec<Spawn>,
}

/// Виды, чье движение сервер пока не умеет: прыгуны, летуны и водные.
const UNABLE: [&str; 4] = ["happy_ghast", "strider", "phantom", "shulker"];

#[derive(Default)]
pub(crate) struct Kinds {
    list: Vec<Kind>,
    by_name: FxHashMap<String, usize>,
    spawners: FxHashMap<String, Spawners>,
    /// Окрасы животных по условиям появления.
    pub variants: crate::variants::Variants,
}

impl Kinds {
    /// Только живые виды: у остальных нет здоровья. Без выгрузки из ванили существ нет.
    pub fn load(data: &DataDir, registries: &Registries) -> Self {
        let path = data.root().join("derived/entities.txt");
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut kinds = Self {
            variants: crate::variants::Variants::load(data),
            ..Self::default()
        };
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
        kinds.load_spawners(data, registries);
        kinds
    }

    /// Номер вида по имени с `minecraft:`.
    /// Списки появления из файлов биомов.
    fn load_spawners(&mut self, data: &DataDir, registries: &Registries) {
        let root = data.root().join("data/minecraft/worldgen/biome");
        for (biome, _) in registries.entries("worldgen/biome") {
            let path = biome.strip_prefix("minecraft:").unwrap_or(biome);
            let Ok(text) = std::fs::read_to_string(root.join(format!("{path}.json"))) else {
                continue;
            };
            let Ok(json) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let list = |category: &str| {
                let entries = json["spawners"][category].as_array();
                entries
                    .into_iter()
                    .flatten()
                    .filter_map(|e| {
                        let name = e["type"].as_str()?;
                        let number = |key: &str| e[key].as_i64().map(|v| v as i32);
                        let short = name.trim_start_matches("minecraft:");
                        Some(Spawn {
                            kind: self.find(name).filter(|_| !UNABLE.contains(&short)),
                            weight: number("weight")?,
                            min: number("minCount")?,
                            max: number("maxCount")?,
                        })
                    })
                    .collect()
            };
            let found = Spawners {
                monster: list("monster"),
                creature: list("creature"),
                water: list("water_creature"),
                ambient: list("water_ambient"),
                deep: list("underground_water_creature"),
            };
            // в чанке биомы названы без пространства имен
            self.spawners.insert(path.to_string(), found);
        }
    }

    pub fn spawners(&self, biome: &str) -> Option<&Spawners> {
        self.spawners.get(biome)
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub fn get(&self, index: usize) -> &Kind {
        &self.list[index]
    }
}
