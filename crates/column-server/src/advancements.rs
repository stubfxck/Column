//! Достижения из данных (`data/minecraft/advancement`): дерево, критерии, награды и расстановка
//! значков на экране (`TreeNodePosition`).

mod layout;

use column_protocol::wire::Writer;
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use serde_json::Value;

use crate::items::Items;
use crate::registries::{Registries, entry_names};

/// Предметы, любой из которых подходит условию; пустой набор значит "любой".
#[derive(Debug, Default)]
pub struct ItemMatch {
    ids: Vec<i32>,
}

impl ItemMatch {
    pub fn test(&self, item: i32) -> bool {
        self.ids.is_empty() || self.ids.binary_search(&item).is_ok()
    }
}

/// Условие на существо: вид, окрас и возраст; чего нет, то не проверяется.
#[derive(Debug, Default, PartialEq)]
pub struct EntityMatch {
    pub kind: Option<String>,
    /// Значение компонента вида `cat/variant`.
    pub variant: Option<String>,
    pub baby: Option<bool>,
}

/// Существо, о котором сообщает событие.
#[derive(Clone, Copy, Debug)]
pub struct Subject<'a> {
    pub kind: &'a str,
    pub variant: Option<&'a str>,
    pub baby: bool,
}

impl<'a> Subject<'a> {
    pub fn of(kind: &'a str) -> Self {
        Self {
            kind,
            variant: None,
            baby: false,
        }
    }
}

impl EntityMatch {
    fn test(&self, subject: Subject) -> bool {
        self.kind.as_deref().is_none_or(|k| k == subject.kind)
            && (self.variant.is_none() || self.variant.as_deref() == subject.variant)
            && self.baby.is_none_or(|b| b == subject.baby)
    }
}

/// Событие, по которому засчитывается критерий.
#[derive(Debug)]
pub enum Trigger {
    /// Не выдается ничем, кроме команды.
    Impossible,
    Tick,
    /// Каждому условию нужен свой подходящий предмет в инвентаре.
    InventoryChanged {
        /// Сколько ячеек должно быть занято.
        occupied: i32,
        items: Vec<ItemMatch>,
    },
    RecipeUnlocked(String),
    /// Игрок стоит в одном из этих блоков.
    EnterBlock(Vec<String>),
    /// Игрок находится в этом биоме.
    InBiome(String),
    /// У игрока разом есть все эти эффекты.
    Effects(Vec<String>),
    ConsumeItem(ItemMatch),
    FilledBucket(ItemMatch),
    FishingRodHooked(ItemMatch),
    UsedTotem(ItemMatch),
    ShotCrossbow(ItemMatch),
    EnchantedItem,
    BrewedPotion,
    ConstructBeacon(i32),
    ChangedDimension {
        to: Option<String>,
        from: Option<String>,
    },
    SleptInBed,
    PlayerKilledEntity(EntityMatch),
    EntityKilledPlayer(EntityMatch),
    BredAnimals(EntityMatch),
    TameAnimal(EntityMatch),
    InteractedWithEntity(ItemMatch, EntityMatch),
    /// Применил предмет на блоке.
    ItemUsedOnBlock(ItemMatch, Vec<String>),
    RecipeCrafted {
        recipe: String,
        ingredients: Vec<ItemMatch>,
    },
    PlacedBlock(Vec<String>),
    /// Добыча из таблицы досталась игроку: сундук, раскопки.
    GeneratedLoot(String),
    VillagerTrade,
    /// Событие, которое сервер пока не отслеживает.
    Other,
}

/// Что произошло с игроком.
#[derive(Clone, Copy, Debug)]
pub enum Event<'a> {
    Biome(&'a str),
    Consumed(i32),
    FilledBucket(i32),
    Fished(i32),
    UsedTotem(i32),
    ShotCrossbow(i32),
    Enchanted,
    Brewed,
    Beacon(i32),
    Dimension { from: &'a str, to: &'a str },
    Slept,
    Killed(Subject<'a>),
    KilledBy(Subject<'a>),
    Bred(Subject<'a>),
    Tamed(Subject<'a>),
    Interacted { item: i32, subject: Subject<'a> },
    UsedOnBlock { item: i32, block: &'a str },
    Crafted { recipe: &'a str, grid: &'a [i32] },
    Placed(&'a str),
    Loot(&'a str),
    Traded,
}

impl Trigger {
    /// Подходит ли событие условию критерия.
    pub fn matches(&self, event: Event) -> bool {
        match (self, event) {
            (Self::InBiome(wanted), Event::Biome(biome)) => wanted == biome,
            (Self::ConsumeItem(m), Event::Consumed(item))
            | (Self::FilledBucket(m), Event::FilledBucket(item))
            | (Self::FishingRodHooked(m), Event::Fished(item))
            | (Self::UsedTotem(m), Event::UsedTotem(item))
            | (Self::ShotCrossbow(m), Event::ShotCrossbow(item)) => m.test(item),
            (Self::EnchantedItem, Event::Enchanted)
            | (Self::BrewedPotion, Event::Brewed)
            | (Self::SleptInBed, Event::Slept)
            | (Self::VillagerTrade, Event::Traded) => true,
            (Self::ConstructBeacon(level), Event::Beacon(built)) => built >= *level,
            (Self::ChangedDimension { to, from }, Event::Dimension { from: f, to: t }) => {
                to.as_deref().is_none_or(|to| to == t) && from.as_deref().is_none_or(|x| x == f)
            }
            (Self::PlayerKilledEntity(m), Event::Killed(s))
            | (Self::EntityKilledPlayer(m), Event::KilledBy(s))
            | (Self::BredAnimals(m), Event::Bred(s))
            | (Self::TameAnimal(m), Event::Tamed(s)) => m.test(s),
            (Self::InteractedWithEntity(items, entity), Event::Interacted { item, subject }) => {
                items.test(item) && entity.test(subject)
            }
            (Self::ItemUsedOnBlock(items, blocks), Event::UsedOnBlock { item, block }) => {
                items.test(item) && blocks.iter().any(|b| b == block)
            }
            (
                Self::RecipeCrafted {
                    recipe,
                    ingredients,
                },
                Event::Crafted { recipe: made, grid },
            ) => recipe == made && covered(ingredients, grid),
            (Self::PlacedBlock(blocks), Event::Placed(block)) => blocks.iter().any(|b| b == block),
            (Self::GeneratedLoot(table), Event::Loot(made)) => table == made,
            _ => false,
        }
    }
}

/// Каждому условию достается свой предмет сетки.
fn covered(wanted: &[ItemMatch], grid: &[i32]) -> bool {
    let mut free = grid.to_vec();
    wanted.iter().all(|m| {
        let found = free.iter().position(|&item| m.test(item));
        found.map(|at| free.swap_remove(at)).is_some()
    })
}

#[derive(Debug)]
pub struct Criterion {
    pub name: String,
    pub trigger: Trigger,
}

/// Рамка значка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    Task,
    Challenge,
    Goal,
}

impl Frame {
    pub fn name(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Challenge => "challenge",
            Self::Goal => "goal",
        }
    }

    pub fn color(self) -> &'static str {
        match self {
            Self::Challenge => "dark_purple",
            _ => "green",
        }
    }
}

/// Как достижение выглядит на экране.
#[derive(Debug)]
pub struct Display {
    pub title: Tag,
    pub description: Tag,
    /// `ItemStackTemplate` на проводе.
    pub icon: Vec<u8>,
    pub frame: Frame,
    pub background: Option<String>,
    pub toast: bool,
    pub announce: bool,
    pub hidden: bool,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug)]
pub struct Advancement {
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub display: Option<Display>,
    pub criteria: Vec<Criterion>,
    /// Группы номеров критериев: из каждой нужен хотя бы один.
    pub requirements: Vec<Vec<usize>>,
    pub recipes: Vec<String>,
    pub experience: i32,
    pub loot: Vec<String>,
    telemetry: bool,
}

impl Advancement {
    /// Запись `AdvancementHolder` для клиента.
    pub fn write(&self, w: &mut Writer, parent: Option<&str>) {
        w.string(&self.name);
        match parent {
            Some(parent) => {
                w.bool(true);
                w.string(parent);
            }
            None => w.bool(false),
        }
        match &self.display {
            Some(display) => {
                w.bool(true);
                w.nbt(&display.title);
                w.nbt(&display.description);
                w.bytes(&display.icon);
                w.varint(display.frame as i32);
                let background = i32::from(display.background.is_some());
                let toast = i32::from(display.toast) << 1;
                let hidden = i32::from(display.hidden) << 2;
                w.i32(background | toast | hidden);
                if let Some(background) = &display.background {
                    w.string(background);
                }
                w.f32(display.x);
                w.f32(display.y);
            }
            None => w.bool(false),
        }
        w.varint(self.requirements.len() as i32);
        for group in &self.requirements {
            w.varint(group.len() as i32);
            for &criterion in group {
                w.string(&self.criteria[criterion].name);
            }
        }
        w.bool(self.telemetry);
    }
}

/// Критерий: номер достижения и номер критерия в нем.
pub type Spot = (usize, usize);

/// Критерии по событиям, чтобы не перебирать все достижения на каждое.
#[derive(Default)]
pub struct Listeners {
    /// Инвентарные с одним условием: по номеру подходящего предмета.
    pub items: FxHashMap<i32, Vec<Spot>>,
    /// Инвентарные, которым нужен взгляд на весь инвентарь.
    pub wide: Vec<Spot>,
    pub recipes: FxHashMap<String, Vec<Spot>>,
    pub tick: Vec<Spot>,
    pub blocks: Vec<Spot>,
    pub effects: Vec<Spot>,
    pub biomes: Vec<Spot>,
    /// Все прочие события.
    pub events: Vec<Spot>,
}

impl Listeners {
    fn of(list: &[Advancement]) -> Self {
        let mut all = Self::default();
        for (a, advancement) in list.iter().enumerate() {
            for (c, criterion) in advancement.criteria.iter().enumerate() {
                let spot = (a, c);
                match &criterion.trigger {
                    Trigger::InventoryChanged { occupied: 0, items }
                        if items.len() == 1 && !items[0].ids.is_empty() =>
                    {
                        for &item in &items[0].ids {
                            all.items.entry(item).or_default().push(spot);
                        }
                    }
                    Trigger::InventoryChanged { .. } => all.wide.push(spot),
                    Trigger::RecipeUnlocked(recipe) => {
                        all.recipes.entry(recipe.clone()).or_default().push(spot);
                    }
                    Trigger::Tick => all.tick.push(spot),
                    Trigger::EnterBlock(_) => all.blocks.push(spot),
                    Trigger::Effects(_) => all.effects.push(spot),
                    Trigger::InBiome(_) => all.biomes.push(spot),
                    Trigger::Impossible | Trigger::Other => {}
                    _ => all.events.push(spot),
                }
            }
        }
        all
    }
}

pub struct Advancements {
    pub list: Vec<Advancement>,
    pub by_name: FxHashMap<String, usize>,
    pub listeners: Listeners,
}

/// `DyeColor` по порядку номеров.
const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// Текстовый компонент из JSON в тот же NBT, каким он идет по сети.
fn component(json: &Value) -> Tag {
    match json {
        Value::String(text) => Tag::String(text.clone()),
        Value::Bool(flag) => Tag::Byte(i8::from(*flag)),
        Value::Number(n) => match n.as_i64() {
            Some(n) => Tag::Int(n as i32),
            None => Tag::Double(n.as_f64().unwrap_or(0.0)),
        },
        Value::Array(list) => Tag::List(list.iter().map(component).collect()),
        Value::Object(fields) => Tag::Compound(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), component(value)))
                .collect(),
        ),
        Value::Null => Tag::Compound(Vec::new()),
    }
}

struct Loader<'a> {
    items: &'a Items,
    registries: &'a Registries,
}

impl Loader<'_> {
    fn item(&self, name: &str) -> Result<i32, String> {
        let id = self.items.id(&full_id(name));
        id.ok_or_else(|| format!("нет предмета {name}"))
    }

    /// `items` из условия на предмет: имя, тег или перечень.
    fn matched(&self, predicate: &Value) -> Result<ItemMatch, String> {
        let value = &predicate["items"];
        let one = |v: &Value| -> Result<Vec<i32>, String> {
            let name = v.as_str().ok_or("предмет не строкой")?;
            match name.strip_prefix('#') {
                Some(tag) => self
                    .registries
                    .tag("item", &full_id(tag))
                    .map(<[i32]>::to_vec)
                    .ok_or_else(|| format!("нет тега предметов {tag}")),
                None => Ok(vec![self.item(name)?]),
            }
        };
        let mut ids = match value {
            Value::Null => Vec::new(),
            Value::Array(list) => list
                .iter()
                .map(one)
                .collect::<Result<Vec<_>, _>>()?
                .concat(),
            single => one(single)?,
        };
        ids.sort_unstable();
        ids.dedup();
        Ok(ItemMatch { ids })
    }

    fn trigger(&self, criterion: &Value) -> Result<Trigger, String> {
        let kind = criterion["trigger"]
            .as_str()
            .ok_or("критерий без trigger")?;
        let conditions = &criterion["conditions"];
        let item = || self.matched(&conditions["item"]);
        let text = |key: &str| conditions[key].as_str().map(full_id);
        // условия на самого игрока сервер пока не проверяет
        let player = conditions.get("player").is_some();
        let subject = |key: &str, make: fn(EntityMatch) -> Trigger| {
            entity_match(&conditions[key]).map_or(Trigger::Other, make)
        };
        Ok(match kind.trim_start_matches("minecraft:") {
            "impossible" => Trigger::Impossible,
            "tick" => Trigger::Tick,
            "inventory_changed" => Trigger::InventoryChanged {
                occupied: conditions["slots"]["occupied"]["min"].as_i64().unwrap_or(0) as i32,
                items: self.all_matched(&conditions["items"])?,
            },
            "recipe_unlocked" => {
                Trigger::RecipeUnlocked(text("recipe").ok_or("нет имени рецепта")?)
            }
            "enter_block" => Trigger::EnterBlock(text("block").into_iter().collect()),
            "location" => located(&conditions["player"]).map_or(Trigger::Other, Trigger::InBiome),
            "effects_changed" => match conditions["effects"].as_object() {
                Some(effects)
                    if effects
                        .values()
                        .all(|v| v.as_object().is_some_and(|o| o.is_empty())) =>
                {
                    Trigger::Effects(effects.keys().map(|k| full_id(k)).collect())
                }
                _ => Trigger::Other,
            },
            "consume_item" => Trigger::ConsumeItem(item()?),
            "filled_bucket" => Trigger::FilledBucket(item()?),
            "fishing_rod_hooked" if conditions.get("entity").is_none() => {
                Trigger::FishingRodHooked(item()?)
            }
            "used_totem" => Trigger::UsedTotem(item()?),
            "shot_crossbow" => Trigger::ShotCrossbow(item()?),
            "enchanted_item" => Trigger::EnchantedItem,
            "brewed_potion" => Trigger::BrewedPotion,
            "construct_beacon" => Trigger::ConstructBeacon(
                conditions["level"]["min"]
                    .as_i64()
                    .or_else(|| conditions["level"].as_i64())
                    .unwrap_or(0) as i32,
            ),
            "changed_dimension" => Trigger::ChangedDimension {
                to: text("to"),
                from: text("from"),
            },
            "slept_in_bed" => Trigger::SleptInBed,
            "player_killed_entity" if !player && conditions.get("killing_blow").is_none() => {
                subject("entity", Trigger::PlayerKilledEntity)
            }
            "entity_killed_player" if !player && conditions.get("killing_blow").is_none() => {
                subject("entity", Trigger::EntityKilledPlayer)
            }
            "bred_animals"
                if !player
                    && conditions.get("parent").is_none()
                    && conditions.get("partner").is_none() =>
            {
                subject("child", Trigger::BredAnimals)
            }
            "tame_animal" if !player => subject("entity", Trigger::TameAnimal),
            "player_interacted_with_entity" if !player => {
                match entity_match(&conditions["entity"]) {
                    Some(entity) => Trigger::InteractedWithEntity(item()?, entity),
                    None => Trigger::Other,
                }
            }
            "item_used_on_block" if !player => match used_on(&conditions["location"]) {
                Some((blocks, tool)) => {
                    let blocks = self.blocks(&blocks)?;
                    Trigger::ItemUsedOnBlock(self.matched(&tool)?, blocks)
                }
                None => Trigger::Other,
            },
            "recipe_crafted" if !player => Trigger::RecipeCrafted {
                recipe: text("recipe_id").ok_or("нет имени рецепта")?,
                ingredients: self.all_matched(&conditions["ingredients"])?,
            },
            "placed_block" if !player => match placed_block(&conditions["location"]) {
                Some(blocks) => Trigger::PlacedBlock(blocks),
                None => Trigger::Other,
            },
            "player_generates_container_loot" => {
                Trigger::GeneratedLoot(text("loot_table").ok_or("нет таблицы добычи")?)
            }
            "villager_trade" if !player => Trigger::VillagerTrade,
            _ => Trigger::Other,
        })
    }

    fn all_matched(&self, list: &Value) -> Result<Vec<ItemMatch>, String> {
        let list = list.as_array().into_iter().flatten();
        list.map(|p| self.matched(p)).collect()
    }

    /// Имена блоков из имени, тега или перечня.
    fn blocks(&self, value: &Value) -> Result<Vec<String>, String> {
        let one = |v: &Value| -> Result<Vec<String>, String> {
            let name = v.as_str().ok_or("блок не строкой")?;
            match name.strip_prefix('#') {
                Some(tag) => {
                    let ids = self
                        .registries
                        .tag("block", &full_id(tag))
                        .ok_or_else(|| format!("нет тега блоков {tag}"))?;
                    let named = self.registries.entries("block");
                    Ok(named
                        .filter(|e| ids.contains(&e.1))
                        .map(|e| e.0.to_string())
                        .collect())
                }
                None => Ok(vec![full_id(name)]),
            }
        };
        Ok(match value {
            Value::Array(list) => list
                .iter()
                .map(one)
                .collect::<Result<Vec<_>, _>>()?
                .concat(),
            single => one(single)?,
        })
    }

    fn icon(&self, json: &Value) -> Result<Vec<u8>, String> {
        let mut w = Writer::new();
        w.varint(self.item(json["id"].as_str().ok_or("значок без id")?)?);
        w.varint(json["count"].as_i64().unwrap_or(1) as i32);
        let empty = serde_json::Map::new();
        let components = json["components"].as_object().unwrap_or(&empty);
        w.varint(components.len() as i32);
        w.varint(0);
        let kind = |name: &str| self.registries.id("data_component_type", name);
        let mut ordered = components
            .iter()
            .map(|(name, value)| Ok((kind(&full_id(name))?, full_id(name), value)))
            .collect::<Result<Vec<_>, String>>()?;
        ordered.sort_by_key(|c| c.0);
        for (id, name, value) in ordered {
            w.varint(id);
            match name.as_str() {
                "minecraft:banner_patterns" => {
                    let layers = value.as_array().ok_or("узоры не списком")?;
                    w.varint(layers.len() as i32);
                    for layer in layers {
                        let pattern = full_id(layer["pattern"].as_str().ok_or("нет узора")?);
                        // запись реестра передается номером плюс один
                        w.varint(self.registries.id("banner_pattern", &pattern)? + 1);
                        let color = COLORS.iter().position(|c| layer["color"] == *c);
                        w.varint(color.ok_or("неизвестный цвет узора")? as i32);
                    }
                }
                "minecraft:pot_decorations" => {
                    let sides = value.as_array().ok_or("черепки не списком")?;
                    w.varint(sides.len() as i32);
                    for side in sides {
                        w.varint(self.item(side.as_str().ok_or("черепок не строкой")?)?);
                    }
                }
                "minecraft:item_name" => w.nbt(&component(value)),
                "minecraft:rarity" => {
                    let rarity = ["common", "uncommon", "rare", "epic"]
                        .iter()
                        .position(|r| value == r);
                    w.varint(rarity.ok_or("неизвестная редкость")? as i32);
                }
                "minecraft:tooltip_display" => {
                    w.bool(value["hide_tooltip"] == true);
                    let hidden = value["hidden_components"].as_array();
                    w.varint(hidden.map_or(0, Vec::len) as i32);
                    for name in hidden.into_iter().flatten() {
                        let name = full_id(name.as_str().ok_or("компонент не строкой")?);
                        w.varint(kind(&name)?);
                    }
                }
                other => return Err(format!("компонент значка {other} не разбирается")),
            }
        }
        Ok(w.into_vec())
    }

    fn display(&self, json: &Value) -> Result<Display, String> {
        let flag = |key: &str, default| json[key].as_bool().unwrap_or(default);
        Ok(Display {
            title: component(&json["title"]),
            description: component(&json["description"]),
            icon: self.icon(&json["icon"])?,
            frame: match json["frame"].as_str() {
                Some("challenge") => Frame::Challenge,
                Some("goal") => Frame::Goal,
                _ => Frame::Task,
            },
            background: json["background"].as_str().map(full_id),
            toast: flag("show_toast", true),
            announce: flag("announce_to_chat", true),
            hidden: flag("hidden", false),
            x: 0.0,
            y: 0.0,
        })
    }

    fn advancement(&self, name: &str, json: &Value) -> Result<Advancement, String> {
        let criteria = json["criteria"].as_object().ok_or("нет критериев")?;
        let criteria = criteria
            .iter()
            .map(|(name, criterion)| {
                Ok(Criterion {
                    name: name.clone(),
                    trigger: self.trigger(criterion)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let index = |name: &Value| {
            let found = criteria.iter().position(|c| name == c.name.as_str());
            found.ok_or_else(|| format!("нет критерия {name}"))
        };
        // без `requirements` нужны все критерии
        let requirements = match json["requirements"].as_array() {
            Some(groups) => groups
                .iter()
                .map(|group| {
                    let group = group.as_array().ok_or("требование не списком")?;
                    group.iter().map(index).collect::<Result<Vec<_>, String>>()
                })
                .collect::<Result<Vec<_>, String>>()?,
            None => (0..criteria.len()).map(|i| vec![i]).collect(),
        };
        let rewards = &json["rewards"];
        let names = |key: &str| {
            let list = rewards[key].as_array();
            list.into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(full_id)
                .collect()
        };
        Ok(Advancement {
            name: name.to_string(),
            parent: None,
            children: Vec::new(),
            display: match json.get("display") {
                Some(display) => Some(self.display(display)?),
                None => None,
            },
            criteria,
            requirements,
            recipes: names("recipes"),
            experience: rewards["experience"].as_i64().unwrap_or(0) as i32,
            loot: names("loot"),
            telemetry: json["sends_telemetry_event"] == true,
        })
    }
}

/// Условие `placed_block`, заданное одними блоками: их имена.
fn placed_block(location: &Value) -> Option<Vec<String>> {
    let list = location.as_array()?;
    list.iter()
        .map(|c| {
            let plain =
                c["condition"] == "minecraft:block_state_property" && c.get("properties").is_none();
            plain.then(|| c["block"].as_str().map(full_id))?
        })
        .collect()
}

/// `item_used_on_block` из блока без свойств и предмета: блоки и условие на предмет.
fn used_on(location: &Value) -> Option<(Value, Value)> {
    let [place, tool] = location.as_array()?.as_slice() else {
        return None;
    };
    let block = place["predicate"]["block"].as_object()?;
    let simple = place["condition"] == "minecraft:location_check"
        && place["predicate"].as_object()?.len() == 1
        && block.len() == 1
        && tool["condition"] == "minecraft:match_tool"
        && tool["predicate"].as_object()?.len() == 1;
    let items = tool["predicate"].get("items")?;
    simple.then(|| {
        let tool = serde_json::json!({ "items": items });
        (block.get("blocks").cloned().unwrap_or(Value::Null), tool)
    })
}

/// Условие на существо из вида, окраса и возраста; `None`, когда в нем есть другое.
fn entity_match(entity: &Value) -> Option<EntityMatch> {
    let mut found = EntityMatch::default();
    if entity.is_null() {
        return Some(found);
    }
    let [only] = entity.as_array()?.as_slice() else {
        return None;
    };
    for (key, value) in only["predicate"].as_object()? {
        match key.as_str() {
            "minecraft:entity_type" => {
                let kind = value.as_str()?;
                if kind.starts_with('#') {
                    return None;
                }
                found.kind = Some(full_id(kind));
            }
            "minecraft:components" => {
                let [(name, value)] = value.as_object()?.iter().collect::<Vec<_>>()[..] else {
                    return None;
                };
                if !name.ends_with("/variant") {
                    return None;
                }
                found.variant = Some(full_id(value.as_str()?));
            }
            "minecraft:flags" => {
                let flags = value.as_object()?;
                let baby = flags.get("is_baby")?.as_bool()?;
                if flags.len() != 1 {
                    return None;
                }
                found.baby = Some(baby);
            }
            _ => return None,
        }
    }
    Some(found)
}

/// Биом из условия "игрок в биоме".
fn located(player: &Value) -> Option<String> {
    let [only] = player.as_array()?.as_slice() else {
        return None;
    };
    let predicate = only["predicate"].as_object()?;
    let location = predicate.get("minecraft:location")?.as_object()?;
    let biome = location.get("biomes")?.as_str()?;
    (predicate.len() == 1 && location.len() == 1 && !biome.starts_with('#')).then(|| full_id(biome))
}

impl Advancements {
    pub fn load(data: &DataDir, items: &Items, registries: &Registries) -> Result<Self, String> {
        let root = data.root().join("data/minecraft/advancement");
        let loader = Loader { items, registries };
        let names = entry_names(&root)?;
        let mut list = Vec::with_capacity(names.len());
        let mut parents = Vec::with_capacity(names.len());
        for name in names {
            let file = root.join(format!("{}.json", name.trim_start_matches("minecraft:")));
            let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
            let text = std::fs::read_to_string(&file).map_err(|e| fail(&e))?;
            let json: Value = serde_json::from_str(&text).map_err(|e| fail(&e))?;
            list.push(loader.advancement(&name, &json).map_err(|e| fail(&e))?);
            parents.push(json["parent"].as_str().map(full_id));
        }
        let by_name: FxHashMap<String, usize> = list
            .iter()
            .enumerate()
            .map(|(i, a)| (a.name.clone(), i))
            .collect();
        for (i, parent) in parents.into_iter().enumerate() {
            let Some(parent) = parent else {
                continue;
            };
            let parent = *by_name
                .get(&parent)
                .ok_or_else(|| format!("нет родителя {parent}"))?;
            list[i].parent = Some(parent);
            list[parent].children.push(i);
        }
        layout::run(&mut list);
        let listeners = Listeners::of(&list);
        Ok(Self {
            list,
            by_name,
            listeners,
        })
    }

    /// Корень дерева, где лежит достижение.
    pub fn root_of(&self, mut index: usize) -> usize {
        while let Some(parent) = self.list[index].parent {
            index = parent;
        }
        index
    }
}
