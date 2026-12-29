//! Стопки предметов на сервере: наибольший размер, вид в пакетах и в NBT мира.
//!
//! Компоненты приходят двумя путями. От клиента в сетевом виде: сервер их не разбирает и хранит в
//! NBT под своим ключом `column:components`, который ваниль пропускает. Из мира и построек в виде
//! NBT `components`: он сохраняется дословно.

use std::collections::HashMap;

use crate::fireworks::{Explosion, Fireworks};
use crate::effects::{self, Consume};
use crate::equipment::{self, Worn};
use crate::registries::Registries;
use column_protocol::item::{ItemStack, Patch};
use column_protocol::text::Text;
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use serde_json::Value;
use std::sync::Arc;

const OWN: &str = "column:components";

/// Что сервер знает о предметах.
pub struct Items {
    names: Vec<String>,
    ids: FxHashMap<String, i32>,
    max_stack: Vec<i32>,
    /// Ключ перевода имени и цвет по редкости.
    labels: Vec<(String, &'static str)>,
    /// Чем чинится каждый предмет.
    repairable: Vec<Vec<i32>>,
    banner_patterns: Vec<String>,
    /// Цвет краски по предмету.
    dyes: FxHashMap<i32, String>,
    /// Узоры, которые дает шаблон ткацкого станка.
    stencils: FxHashMap<i32, Vec<i32>>,
    /// Узоры, для которых шаблон не нужен.
    free_patterns: Vec<i32>,
    repair_cost_type: i32,
    custom_name_type: i32,
    /// Прочность вещей, которые изнашиваются.
    max_damage: Vec<Option<i32>>,
    /// Что можно съесть или выпить и что защищает как броня.
    meals: Vec<Option<Meal>>,
    /// Что делают съеденные и выпитые предметы.
    consumes: FxHashMap<i32, Vec<Consume>>,
    /// Что делают предметы, спасающие от смерти.
    protections: FxHashMap<i32, Vec<Consume>>,
    /// Добавки атрибутов от самого предмета.
    modifiers: FxHashMap<i32, Vec<Worn>>,
    weapons: FxHashMap<i32, Weapon>,
    shields: FxHashMap<i32, Blocking>,
    spears: FxHashMap<i32, Spear>,
    /// Яйца призыва: какое существо в предмете.
    eggs: FxHashMap<i32, String>,
    guards: Vec<Option<Guard>>,
    /// Ячейка инвентаря, в которую предмет надевается.
    equips: Vec<Option<usize>>,
    /// Что надевается щелчком с ним в руке, и звук надевания.
    swaps: FxHashMap<i32, String>,
    /// Крылья: с ними планируют.
    gliders: Vec<i32>,
    /// Пластинки и имена их песен.
    songs: Vec<(i32, String)>,
    /// Типы компонентов по номерам.
    components: Vec<String>,
    max_stack_type: i32,
    damage_type: i32,
    unbreakable_type: i32,
    enchantments_type: i32,
}

/// То, что едят или пьют (`Consumable` и `FoodProperties`).
#[derive(Clone, Copy)]
pub struct Meal {
    /// Сытость и насыщение; у питья без еды их нет.
    pub food: Option<(i32, f32)>,
    /// Едят и сытыми.
    pub always: bool,
    pub ticks: i32,
    /// Что остается в руке: миска, пузырек.
    pub remainder: Option<i32>,
    /// Перезарядка после употребления в тиках (`use_cooldown`); ноль, если ее нет.
    pub cooldown: i32,
}

/// Оружие и инструменты (компонент `weapon`).
#[derive(Clone, Copy)]
pub struct Weapon {
    /// Сколько прочности уходит на удар.
    pub wear: i32,
    /// Копья бьют насквозь своим пакетом, обычный удар ими не проходит.
    pub piercing: bool,
    /// На сколько секунд сбивает поднятый щит.
    pub disables: f32,
}

/// Копье: досягаемость, укол (`piercing_weapon`) и разгон (`kinetic_weapon`).
pub struct Spear {
    /// Ближе и дальше этого не достает: обычный игрок и творческий.
    pub reach: (f64, f64),
    pub creative_reach: (f64, f64),
    /// Насколько можно промахнуться мимо тела.
    pub margin: f64,
    /// Доля силы удара, без которой укол не принимают.
    pub charge: f32,
    pub knockback: bool,
    pub dismounts: bool,
    pub sound: Option<String>,
    pub hit_sound: Option<String>,
    pub kinetic: Option<Kinetic>,
}

/// Разгон копья, пока держат правую кнопку.
pub struct Kinetic {
    /// Столько тиков ту же цель второй раз не задеть.
    pub cooldown: i32,
    /// Тиков от нажатия до готовности.
    pub delay: i32,
    pub dismount: Option<Condition>,
    pub knockback: Option<Condition>,
    pub damage: Option<Condition>,
    pub multiplier: f32,
    pub sound: Option<String>,
}

/// Когда разгон что-то делает: не позже срока и не медленнее этого, в блоках за секунду.
#[derive(Clone, Copy)]
pub struct Condition {
    ticks: i32,
    speed: f64,
    relative: f64,
}

impl Condition {
    pub fn met(&self, ticks: i32, speed: f64, relative: f64) -> bool {
        ticks <= self.ticks && speed >= self.speed && relative >= self.relative
    }
}

impl Spear {
    fn of(components: &serde_json::Value) -> Option<Self> {
        let jab = components["minecraft:piercing_weapon"].as_object()?;
        let range = &components["minecraft:attack_range"];
        let number = |value: &serde_json::Value, or: f64| value.as_f64().unwrap_or(or);
        let text = |value: &serde_json::Value| value.as_str().map(str::to_string);
        let flag = |key: &str, or: bool| jab.get(key).and_then(|v| v.as_bool()).unwrap_or(or);
        let kinetic = components["minecraft:kinetic_weapon"].as_object().map(|k| {
            let get = |key: &str| k.get(key).unwrap_or(&serde_json::Value::Null);
            let condition = |key: &str| {
                let found = get(key);
                found.as_object().map(|_| Condition {
                    ticks: number(&found["max_duration_ticks"], 0.0) as i32,
                    speed: number(&found["min_speed"], 0.0),
                    relative: number(&found["min_relative_speed"], 0.0),
                })
            };
            Kinetic {
                cooldown: number(get("contact_cooldown_ticks"), 10.0) as i32,
                delay: number(get("delay_ticks"), 0.0) as i32,
                dismount: condition("dismount_conditions"),
                knockback: condition("knockback_conditions"),
                damage: condition("damage_conditions"),
                multiplier: number(get("damage_multiplier"), 1.0) as f32,
                sound: text(get("sound")),
            }
        });
        Some(Self {
            reach: (
                number(&range["min_reach"], 0.0),
                number(&range["max_reach"], 3.0),
            ),
            creative_reach: (
                number(&range["min_creative_reach"], 0.0),
                number(&range["max_creative_reach"], 5.0),
            ),
            margin: number(&range["hitbox_margin"], 0.3),
            charge: number(&components["minecraft:minimum_attack_charge"], 0.0) as f32,
            knockback: flag("deals_knockback", true),
            dismounts: flag("dismounts", false),
            sound: jab.get("sound").and_then(text),
            hit_sound: jab.get("hit_sound").and_then(text),
            kinetic,
        })
    }
}

/// Щит: что он принимает на себя и как изнашивается (`BlocksAttacks`).
pub struct Blocking {
    /// Тиков от поднятия до того, как щит начнет защищать.
    pub delay: i32,
    pub cooldown_scale: f32,
    /// Половина угла защиты в градусах, постоянная часть и доля урона.
    pub reductions: Vec<(f32, f32, f32)>,
    /// Износ: порог урона, постоянная часть и доля.
    pub wear: (f32, f32, f32),
    /// Тег типов урона, от которых щит не спасает.
    pub bypassed: Option<String>,
    pub block_sound: Option<String>,
    pub disabled_sound: Option<String>,
}

impl Blocking {
    fn of(component: &serde_json::Value) -> Option<Self> {
        component.as_object()?;
        let number = |value: &serde_json::Value, or: f32| value.as_f64().map_or(or, |v| v as f32);
        let text = |key: &str| component[key].as_str().map(str::to_string);
        let mut reductions: Vec<_> = component["damage_reductions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["type"].is_null())
            .map(|r| {
                (
                    number(&r["horizontal_blocking_angle"], 90.0),
                    number(&r["base"], 0.0),
                    number(&r["factor"], 0.0),
                )
            })
            .collect();
        if component["damage_reductions"].is_null() {
            reductions.push((90.0, 0.0, 1.0));
        }
        let wear = &component["item_damage"];
        Some(Self {
            delay: (number(&component["block_delay_seconds"], 0.0) * 20.0).round() as i32,
            cooldown_scale: number(&component["disable_cooldown_scale"], 1.0),
            reductions,
            wear: (
                number(&wear["threshold"], 1.0),
                number(&wear["base"], 0.0),
                number(&wear["factor"], 1.0),
            ),
            bypassed: text("bypassed_by").map(|t| t.trim_start_matches('#').to_string()),
            block_sound: text("block_sound"),
            disabled_sound: text("disabled_sound"),
        })
    }
}

/// Защита брони из `attribute_modifiers`.
#[derive(Clone, Copy)]
pub struct Guard {
    /// Ячейка инвентаря, в которой броня действует.
    pub slot: usize,
    pub armor: f32,
    pub toughness: f32,
    /// Изнашивается ли от ударов.
    pub wears: bool,
}

/// Непустая стопка.
#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    pub item: i32,
    pub count: i32,
    pub components: Patch,
    /// `components` из NBT мира.
    pub saved: Option<Arc<Tag>>,
}

impl Stack {
    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            components: Patch::default(),
            saved: None,
        }
    }

    /// `isSameItemSameComponents`.
    pub fn same(&self, other: &Self) -> bool {
        self.item == other.item && self.components == other.components && self.saved == other.saved
    }

    pub fn from_wire(wire: ItemStack) -> Self {
        Self {
            item: wire.item,
            count: wire.count,
            components: wire.components,
            saved: None,
        }
    }

    pub fn wire(&self) -> ItemStack {
        ItemStack {
            item: self.item,
            count: self.count,
            components: self.components.clone(),
        }
    }
}

fn varint(value: i32) -> Vec<u8> {
    let mut w = column_protocol::wire::Writer::new();
    w.varint(value);
    w.into_vec()
}

fn by_id(registries: &Registries, registry: &str) -> Vec<String> {
    let mut entries: Vec<(&str, i32)> = registries.entries(registry).collect();
    entries.sort_by_key(|e| e.1);
    entries.into_iter().map(|e| e.0.to_string()).collect()
}

fn path(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

impl Items {
    /// Наибольшая стопка каждого предмета по имени.
    pub fn stack_limits(&self) -> HashMap<String, i32> {
        let limits = self.max_stack.iter().copied();
        self.names.iter().cloned().zip(limits).collect()
    }

    pub fn load(data: &DataDir, registries: &Registries) -> Result<Self, String> {
        let names = by_id(registries, "item");
        let components = by_id(registries, "data_component_type");
        let mut max_stack = Vec::with_capacity(names.len());
        let mut labels = Vec::with_capacity(names.len());
        let mut repairable = Vec::with_capacity(names.len());
        let mut max_damage = Vec::with_capacity(names.len());
        let mut meals = Vec::with_capacity(names.len());
        let mut guards = Vec::with_capacity(names.len());
        let mut equips = Vec::with_capacity(names.len());
        let mut songs = Vec::new();
        let mut swaps = FxHashMap::default();
        let mut gliders = Vec::new();
        let mut consumes = FxHashMap::default();
        let mut protections = FxHashMap::default();
        let mut modifiers = FxHashMap::default();
        let mut weapons = FxHashMap::default();
        let mut shields = FxHashMap::default();
        let mut spears = FxHashMap::default();
        let mut eggs = FxHashMap::default();
        let (mut dyes, mut stencils) = (FxHashMap::default(), FxHashMap::default());
        let ids: FxHashMap<String, i32> = names.iter().cloned().zip(0..).collect();
        for name in &names {
            let report = data.report(&format!("minecraft/components/item/{}", path(name)))?;
            let components = &report["components"];
            let stack = components["minecraft:max_stack_size"].as_i64();
            max_stack
                .push(stack.ok_or_else(|| format!("у предмета {name} нет max_stack_size"))? as i32);
            max_damage.push(
                components["minecraft:max_damage"]
                    .as_i64()
                    .map(|n| n as i32),
            );
            meals.push(meal(components, &ids));
            let id = meals.len() as i32 - 1;
            let found = effects::consumes(components, registries);
            if !found.is_empty() {
                consumes.insert(id, found);
            }
            if let Some(found) = effects::protection(components, registries) {
                protections.insert(id, found);
            }
            let own = equipment::of_item(components, registries);
            if !own.is_empty() {
                modifiers.insert(id, own);
            }
            if let Some(weapon) = components["minecraft:weapon"].as_object() {
                let wear = weapon
                    .get("item_damage_per_attack")
                    .and_then(|v| v.as_i64());
                let found = Weapon {
                    wear: wear.map_or(1, |n| n as i32),
                    piercing: !components["minecraft:piercing_weapon"].is_null(),
                    disables: weapon
                        .get("disable_blocking_for_seconds")
                        .and_then(|v| v.as_f64())
                        .map_or(0.0, |v| v as f32),
                };
                weapons.insert(id, found);
            }
            if let Some(kind) = components["minecraft:entity_data"]["id"].as_str()
                && name.ends_with("_spawn_egg")
            {
                eggs.insert(id, kind.to_string());
            }
            if let Some(found) = Blocking::of(&components["minecraft:blocks_attacks"]) {
                shields.insert(id, found);
            }
            if let Some(found) = Spear::of(components) {
                spears.insert(id, found);
            }
            if let Some(color) = components["minecraft:dye"].as_str() {
                dyes.insert(id, color.to_string());
            }
            let provided = components["minecraft:provides_banner_patterns"].as_str();
            if let Some(tag) = provided.and_then(|p| p.strip_prefix('#'))
                && let Some(list) = registries.tag("banner_pattern", tag)
            {
                stencils.insert(id, list.to_vec());
            }
            let key = components["minecraft:item_name"]["translate"].as_str();
            let color = match components["minecraft:rarity"].as_str() {
                Some("uncommon") => "yellow",
                Some("rare") => "aqua",
                Some("epic") => "light_purple",
                _ => "white",
            };
            labels.push((key.unwrap_or_default().to_string(), color));
            guards.push(guard(components));
            let materials = &components["minecraft:repairable"]["items"];
            repairable.push(match materials.as_str() {
                Some(tag) if tag.starts_with('#') => registries
                    .tag("item", &tag[1..])
                    .map(<[i32]>::to_vec)
                    .unwrap_or_default(),
                Some(one) => ids.get(one).copied().into_iter().collect(),
                None => materials
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| ids.get(v.as_str()?).copied())
                    .collect(),
            });
            equips.push(equip(components));
            let worn = &components["minecraft:equippable"];
            if equip(components).is_some() && worn["swappable"] != false {
                let sound = worn["equip_sound"].as_str();
                let sound = sound.unwrap_or("minecraft:item.armor.equip_generic");
                swaps.insert(ids[name], sound.to_string());
            }
            if components.get("minecraft:glider").is_some() {
                gliders.push(ids[name]);
            }
            if let Some(song) = components["minecraft:jukebox_playable"].as_str() {
                songs.push((ids[name], song.to_string()));
            }
        }
        let kind = |name| registries.id("data_component_type", name);
        let max_stack_type = kind("minecraft:max_stack_size")?;
        let damage_type = kind("minecraft:damage")?;
        let unbreakable_type = kind("minecraft:unbreakable")?;
        let enchantments_type = kind("minecraft:enchantments")?;
        let repair_cost_type = kind("minecraft:repair_cost")?;
        let custom_name_type = kind("minecraft:custom_name")?;
        Ok(Self {
            banner_patterns: by_id(registries, "banner_pattern"),
            dyes,
            stencils,
            free_patterns: registries
                .tag("banner_pattern", "minecraft:no_item_required")
                .map(<[i32]>::to_vec)
                .unwrap_or_default(),
            repairable,
            repair_cost_type,
            custom_name_type,
            names,
            ids,
            max_stack,
            labels,
            max_damage,
            meals,
            consumes,
            protections,
            modifiers,
            weapons,
            shields,
            spears,
            eggs,
            guards,
            equips,
            swaps,
            gliders,
            songs,
            components,
            max_stack_type,
            damage_type,
            unbreakable_type,
            enchantments_type,
        })
    }

    /// Чем заряжен арбалет (`charged_projectiles`): из NBT мира или из сетевого компонента.
    pub fn charged(&self, stack: &Stack) -> Vec<Stack> {
        let Some(kind) = self.component_kind("minecraft:charged_projectiles") else {
            return Vec::new();
        };
        match self.component(stack, kind) {
            (_, Some(Tag::List(list))) => {
                list.iter().filter_map(|t| Some(self.read(t)?.1)).collect()
            }
            (Some(wire), _) => self.read_templates(wire).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Список предметов внутри компонента (`ItemStackTemplate.STREAM_CODEC`).
    fn read_templates(&self, wire: &[u8]) -> Option<Vec<Stack>> {
        let mut r = column_protocol::wire::Reader::new(wire);
        let count = r.varint().ok()?;
        (0..count)
            .map(|_| {
                let item = r.varint().ok()?;
                usize::try_from(item)
                    .ok()
                    .filter(|&i| i < self.names.len())?;
                let mut stack = Stack::new(item, r.varint().ok()?);
                let (added, removed) = (r.varint().ok()?, r.varint().ok()?);
                for _ in 0..added {
                    let kind = r.varint().ok()?;
                    let value = crate::component_wire::value(self, kind, &mut r)?;
                    stack.components.added.push((kind, value.to_vec()));
                }
                for _ in 0..removed {
                    stack.components.removed.push(r.varint().ok()?);
                }
                Some(stack)
            })
            .collect()
    }

    /// Заряжает арбалет; пустой список разряжает.
    pub fn set_charged(&self, stack: &mut Stack, projectiles: &[Stack]) {
        let Some(kind) = self.component_kind("minecraft:charged_projectiles") else {
            return;
        };
        let value = (!projectiles.is_empty()).then(|| {
            let mut w = column_protocol::wire::Writer::new();
            w.varint(projectiles.len() as i32);
            for one in projectiles {
                w.varint(one.item);
                w.varint(one.count);
                w.varint(one.components.added.len() as i32);
                w.varint(one.components.removed.len() as i32);
                for (kind, value) in &one.components.added {
                    w.varint(*kind);
                    w.bytes(value);
                }
                for kind in &one.components.removed {
                    w.varint(*kind);
                }
            }
            let list = projectiles.iter().map(|p| self.write_item(p)).collect();
            (w.into_vec(), Tag::List(list))
        });
        self.set_component(stack, kind, value);
    }

    /// Помечает стрелу даровой: ее не подобрать вне творческого.
    pub fn set_intangible(&self, stack: &mut Stack) {
        if let Some(kind) = self.component_kind("minecraft:intangible_projectile") {
            // у компонента нет своего сетевого вида: на проводе тоже пустой объект NBT
            let empty = vec![10, 0];
            self.set_component(stack, kind, Some((empty, Tag::Compound(Vec::new()))));
        }
    }

    /// Снимает пометку даровой и говорит, была ли она.
    pub fn take_intangible(&self, stack: &mut Stack) -> bool {
        let Some(kind) = self.component_kind("minecraft:intangible_projectile") else {
            return false;
        };
        let had = !matches!(self.component(stack, kind), (None, None));
        if had {
            self.set_component(stack, kind, None);
        }
        had
    }

    /// Наложены ли чары (`ItemStack.isEnchanted`).
    pub fn enchanted(&self, stack: &Stack) -> bool {
        let added = stack.components.added.iter();
        added
            .filter(|c| c.0 == self.enchantments_type)
            .any(|c| c.1.first().is_some_and(|&count| count > 0))
            || stack
                .saved
                .as_deref()
                .is_some_and(|c| c.get("minecraft:enchantments").is_some())
    }

    /// Пластинки проигрывателя и их песни.
    pub fn records(&self) -> impl Iterator<Item = (i32, &str)> {
        self.songs.iter().map(|(item, song)| (*item, song.as_str()))
    }

    pub fn meal(&self, item: i32) -> Option<Meal> {
        *self.meals.get(usize::try_from(item).ok()?)?
    }

    pub fn consumes(&self, item: i32) -> &[Consume] {
        self.consumes.get(&item).map_or(&[], Vec::as_slice)
    }

    /// Что делает предмет в руке вместо смерти хозяина.
    pub fn protection(&self, item: i32) -> Option<&[Consume]> {
        self.protections.get(&item).map(Vec::as_slice)
    }

    /// Чем отбиваются (компонент `blocks_attacks`).
    pub fn egg(&self, item: i32) -> Option<&str> {
        self.eggs.get(&item).map(String::as_str)
    }

    pub fn blocking(&self, item: i32) -> Option<&Blocking> {
        self.shields.get(&item)
    }

    pub fn spear(&self, item: i32) -> Option<&Spear> {
        self.spears.get(&item)
    }

    pub fn weapon(&self, item: i32) -> Option<Weapon> {
        self.weapons.get(&item).copied()
    }

    pub fn modifiers(&self, item: i32) -> &[Worn] {
        self.modifiers.get(&item).map_or(&[], Vec::as_slice)
    }

    pub fn armor(&self, item: i32) -> Option<Guard> {
        *self.guards.get(usize::try_from(item).ok()?)?
    }

    /// Куда надевается предмет: голова, тело, ноги, ступни или вторая рука.
    pub fn equip_slot(&self, item: i32) -> Option<usize> {
        *self.equips.get(usize::try_from(item).ok()?)?
    }

    /// Прочность стопки; `None` у вещей, которые не изнашиваются.
    pub fn durability(&self, stack: &Stack) -> Option<i32> {
        let saved = stack.saved.as_deref();
        if stack
            .components
            .added
            .iter()
            .any(|c| c.0 == self.unbreakable_type)
            || saved.is_some_and(|c| c.get("minecraft:unbreakable").is_some())
        {
            return None;
        }
        let index = usize::try_from(stack.item).ok()?;
        *self.max_damage.get(index)?
    }

    /// Износ стопки (компонент `damage`).
    pub fn damage(&self, stack: &Stack) -> i32 {
        let added = stack.components.added.iter();
        if let Some((_, value)) = added.clone().find(|c| c.0 == self.damage_type) {
            return column_protocol::wire::Reader::new(value)
                .varint()
                .unwrap_or(0);
        }
        let saved = stack
            .saved
            .as_deref()
            .and_then(|c| c.get("minecraft:damage"));
        saved.and_then(Tag::as_int).unwrap_or(0)
    }

    pub fn set_damage(&self, stack: &mut Stack, damage: i32) {
        let value = (damage > 0).then(|| (varint(damage), Tag::Int(damage)));
        self.set_component(stack, self.damage_type, value);
    }

    /// Ставит компонент стопки в сетевом и сохраняемом виде или возвращает его к обычному.
    pub fn set_component(&self, stack: &mut Stack, kind: i32, value: Option<(Vec<u8>, Tag)>) {
        let name = usize::try_from(kind)
            .ok()
            .and_then(|i| self.components.get(i));
        let Some(name) = name else {
            return;
        };
        let patch = &mut stack.components;
        patch.added.retain(|c| c.0 != kind);
        patch.removed.retain(|&c| c != kind);
        let mut fields = match stack.saved.as_deref() {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        fields.retain(|f| f.0 != *name);
        if let Some((wire, tag)) = value {
            patch.added.push((kind, wire));
            patch.added.sort_by_key(|c| c.0);
            fields.push((name.clone(), tag));
        }
        stack.saved = (!fields.is_empty()).then(|| Arc::new(Tag::Compound(fields)));
    }

    /// Убирает компонент, что есть у предмета по умолчанию (`!имя`).
    pub fn remove_component(&self, stack: &mut Stack, kind: i32) {
        let name = usize::try_from(kind)
            .ok()
            .and_then(|i| self.components.get(i));
        let Some(name) = name.cloned() else {
            return;
        };
        self.set_component(stack, kind, None);
        stack.components.removed.push(kind);
        stack.components.removed.sort_unstable();
        let mut fields = match stack.saved.as_deref() {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        fields.push((format!("!{name}"), Tag::Compound(Vec::new())));
        stack.saved = Some(Arc::new(Tag::Compound(fields)));
    }

    /// Звук надевания вещи, которую надевают щелчком.
    pub fn swap_sound(&self, item: i32) -> Option<&str> {
        self.swaps.get(&item).map(String::as_str)
    }

    /// Годятся ли крылья в ячейке `slot` для планирования (`canGlideUsing`): на своем месте
    /// и не на последнем издыхании.
    pub fn glides(&self, stack: &Stack, slot: usize) -> bool {
        let worn = self.gliders.contains(&stack.item) && self.equip_slot(stack.item) == Some(slot);
        let spent = self.durability(stack);
        worn && !spent.is_some_and(|max| self.damage(stack) >= max - 1)
    }

    /// Номер типа компонента по полному имени.
    pub fn component_type(&self, name: &str) -> Option<i32> {
        let at = self.components.iter().position(|c| c == name)?;
        Some(at as i32)
    }

    /// Взрыв звездочки.
    pub fn explosion(&self, stack: &Stack) -> Option<Explosion> {
        let kind = self.component_type("minecraft:firework_explosion")?;
        match self.component(stack, kind) {
            (Some(wire), _) => Explosion::read(&mut column_protocol::wire::Reader::new(wire)),
            (None, saved) => saved.map(Explosion::from_tag),
        }
    }

    /// Начинка ракеты; у ракеты без своей начинки один порох и ни одного взрыва.
    pub fn fireworks(&self, stack: &Stack) -> Fireworks {
        let Some(kind) = self.component_type("minecraft:fireworks") else {
            return Fireworks::default();
        };
        let found = match self.component(stack, kind) {
            (Some(wire), _) => Fireworks::read(&mut column_protocol::wire::Reader::new(wire)),
            (None, saved) => saved.map(Fireworks::from_tag),
        };
        found.unwrap_or_else(|| Fireworks {
            flight: i32::from(self.name(stack.item) == "minecraft:firework_rocket"),
            explosions: Vec::new(),
        })
    }

    pub fn set_explosion(&self, stack: &mut Stack, value: &Explosion) {
        if let Some(kind) = self.component_type("minecraft:firework_explosion") {
            self.set_component(stack, kind, Some((value.wire(), value.to_tag())));
        }
    }

    pub fn set_fireworks(&self, stack: &mut Stack, value: &Fireworks) {
        if let Some(kind) = self.component_type("minecraft:fireworks") {
            self.set_component(stack, kind, Some((value.wire(), value.to_tag())));
        }
    }

    /// Компонент стопки: сетевые байты или сохраненный тег, что есть.
    pub fn component<'a>(
        &self,
        stack: &'a Stack,
        kind: i32,
    ) -> (Option<&'a [u8]>, Option<&'a Tag>) {
        let added = stack.components.added.iter();
        let wire = added.filter(|c| c.0 == kind).map(|c| c.1.as_slice()).next();
        let name = usize::try_from(kind)
            .ok()
            .and_then(|i| self.components.get(i));
        let saved = stack.saved.as_deref();
        (wire, name.and_then(|name| saved?.get(name)))
    }

    /// Номер типа компонента по имени.
    /// Имя типа компонента без пространства имен.
    pub fn component_name(&self, kind: i32) -> Option<&str> {
        let name = self.components.get(usize::try_from(kind).ok()?)?;
        Some(name.strip_prefix("minecraft:").unwrap_or(name))
    }

    pub fn component_kind(&self, name: &str) -> Option<i32> {
        let at = self.components.iter().position(|c| c == name)?;
        Some(at as i32)
    }

    /// Надбавка за прежние починки на наковальне (`repair_cost`).
    pub fn repair_cost(&self, stack: &Stack) -> i32 {
        match self.component(stack, self.repair_cost_type) {
            (Some(wire), _) => column_protocol::wire::Reader::new(wire)
                .varint()
                .unwrap_or(0),
            (None, saved) => saved.and_then(Tag::as_int).unwrap_or(0),
        }
    }

    pub fn set_repair_cost(&self, stack: &mut Stack, cost: i32) {
        let value = (cost > 0).then(|| (varint(cost), Tag::Int(cost)));
        self.set_component(stack, self.repair_cost_type, value);
    }

    /// Свое имя предмета как текстовый компонент.
    pub fn custom_name(&self, stack: &Stack) -> Option<Tag> {
        self.component_tag(stack, self.custom_name_type)
    }

    /// Компонент, что ходит по сети как NBT: пришедший от клиента разбирается, из мира берется
    /// как есть.
    pub fn component_tag(&self, stack: &Stack, kind: i32) -> Option<Tag> {
        match self.component(stack, kind) {
            (Some(wire), _) => column_worldgen::nbt::parse_network(wire).ok(),
            (None, saved) => saved.cloned(),
        }
    }

    /// `ItemStack.getHoverName` без оформления: свое имя или название предмета.
    pub fn hover_name(&self, stack: &Stack) -> Text {
        let own = self.custom_name(stack).and_then(|tag| match tag {
            Tag::String(text) => Some(text),
            compound => match compound.get("text")? {
                Tag::String(text) => Some(text.clone()),
                _ => None,
            },
        });
        match own {
            Some(text) => Text::literal(text),
            None => {
                let known = usize::try_from(stack.item).ok();
                let key = known.and_then(|i| self.labels.get(i));
                Text::translate(key.map_or("", |(key, _)| key.as_str()), Vec::new())
            }
        }
    }

    pub fn set_custom_name(&self, stack: &mut Stack, name: Option<&str>) {
        let value = name.map(|name| {
            let tag = Tag::String(name.to_string());
            let mut wire = Vec::new();
            column_worldgen::nbt::write_network(&tag, &mut wire);
            (wire, tag)
        });
        self.set_component(stack, self.custom_name_type, value);
    }

    /// Прочность из компонента `max_damage`, даже если вещь неразрушима.
    pub fn max_damage(&self, item: i32) -> i32 {
        usize::try_from(item)
            .ok()
            .and_then(|i| *self.max_damage.get(i)?)
            .unwrap_or(0)
    }

    /// Цвет краски, если предмет это краска.
    pub fn dye(&self, item: i32) -> Option<&str> {
        self.dyes.get(&item).map(String::as_str)
    }

    /// Шаблон ли это ткацкого станка.
    pub fn stencil(&self, item: i32) -> bool {
        self.stencils.contains_key(&item)
    }

    /// Узоры ткацкого станка при таком шаблоне, без него доступные всегда.
    pub fn stencil_patterns(&self, item: Option<i32>) -> &[i32] {
        match item {
            Some(item) => self.stencils.get(&item).map_or(&[], Vec::as_slice),
            None => &self.free_patterns,
        }
    }

    /// Узоры знамен по номерам.
    pub fn banner_patterns(&self) -> &[String] {
        &self.banner_patterns
    }

    /// Чинится ли предмет этим материалом (`repairable`).
    pub fn repairs(&self, item: i32, material: i32) -> bool {
        usize::try_from(item)
            .ok()
            .and_then(|i| self.repairable.get(i))
            .is_some_and(|with| with.contains(&material))
    }

    /// Ключ перевода имени предмета.
    pub fn name_key(&self, item: i32) -> &str {
        usize::try_from(item)
            .ok()
            .and_then(|i| self.labels.get(i))
            .map_or("", |(key, _)| key.as_str())
    }

    pub fn id(&self, name: &str) -> Option<i32> {
        self.ids.get(name).copied()
    }

    /// Имена предметов по порядку номеров.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    /// Имя предмета в квадратных скобках, как пишет ваниль в ответах команд.
    pub fn label(&self, item: i32) -> Text {
        let (key, color) = usize::try_from(item)
            .ok()
            .and_then(|i| self.labels.get(i))
            .map_or(("", "white"), |(key, color)| (key.as_str(), *color));
        let name = Text::translate(key, Vec::new());
        let shown = Text::translate("chat.square_brackets", vec![name]);
        // у пустого места нет ни цвета, ни подсказки: клиент не разберет подсказку с воздухом
        if self.name(item) == "minecraft:air" {
            return shown;
        }
        shown.colored(color).shows(self.name(item), 1)
    }

    /// То же для стопки: со своим именем, если оно есть.
    pub fn display_label(&self, stack: &Stack) -> Text {
        if self.custom_name(stack).is_none() {
            return self.label(stack.item);
        }
        let at = usize::try_from(stack.item).ok();
        let color = at.and_then(|i| self.labels.get(i));
        let color = color.map_or("white", |(_, color)| *color);
        let name = self.hover_name(stack);
        let shown = Text::translate("chat.square_brackets", vec![name]);
        shown.colored(color).shows(self.name(stack.item), stack.count)
    }

    pub fn name(&self, item: i32) -> &str {
        usize::try_from(item)
            .ok()
            .and_then(|i| self.names.get(i))
            .map_or("minecraft:air", String::as_str)
    }

    /// Стопка, которую можно принять от клиента: предмет существует и их не больше положенного.
    pub fn fits(&self, stack: &Stack) -> bool {
        let known = usize::try_from(stack.item).is_ok_and(|i| i < self.names.len());
        known && (1..=self.max_stack(stack)).contains(&stack.count)
    }

    /// Наибольшая стопка с учетом компонента `max_stack_size`.
    pub fn max_stack(&self, stack: &Stack) -> i32 {
        let own = usize::try_from(stack.item)
            .ok()
            .and_then(|i| self.max_stack.get(i))
            .copied()
            .unwrap_or(64);
        let patch = &stack.components;
        if let Some((_, value)) = patch.added.iter().find(|c| c.0 == self.max_stack_type) {
            let mut r = column_protocol::wire::Reader::new(value);
            return r.varint().unwrap_or(own);
        }
        if patch.removed.contains(&self.max_stack_type) {
            return 1;
        }
        stack
            .saved
            .as_ref()
            .and_then(|c| c.get("minecraft:max_stack_size"))
            .and_then(Tag::as_int)
            .unwrap_or(own)
    }

    /// Предмет хранится внутри предметов: шалкеры в шалкер не кладутся.
    pub fn fits_in_container_items(&self, item: i32) -> bool {
        !self.name(item).ends_with("shulker_box")
    }

    /// Стопка из записи списка `Items`: номер слота и предмет.
    pub fn read(&self, tag: &Tag) -> Option<(usize, Stack)> {
        let slot =
            usize::try_from(tag.get("Slot").and_then(Tag::as_int).unwrap_or(0) & 0xff).ok()?;
        let item = *self.ids.get(tag.get("id")?.as_str()?)?;
        let count = tag.get("count").and_then(Tag::as_int).unwrap_or(1);
        if count <= 0 {
            return None;
        }
        let mut stack = Stack::new(item, count);
        stack.saved = tag.get("components").cloned().map(Arc::new);
        if let Some(own) = tag.get(OWN) {
            stack.components = self.read_patch(own);
        }
        Some((slot, stack))
    }

    /// Запись списка `Items`.
    pub fn write(&self, slot: usize, stack: &Stack) -> Tag {
        let mut fields = vec![("Slot".to_string(), Tag::Byte(slot as i8))];
        let Tag::Compound(item) = self.write_item(stack) else {
            unreachable!("предмет всегда объект");
        };
        fields.extend(item);
        Tag::Compound(fields)
    }

    /// Предмет без номера слота (`ItemStack.CODEC`).
    pub fn write_item(&self, stack: &Stack) -> Tag {
        let mut fields = vec![
            ("id".to_string(), Tag::String(self.name(stack.item).into())),
            ("count".to_string(), Tag::Int(stack.count)),
        ];
        if let Some(saved) = &stack.saved {
            fields.push(("components".to_string(), (**saved).clone()));
        }
        if stack.components != Patch::default() {
            fields.push((OWN.to_string(), self.write_patch(&stack.components)));
        }
        Tag::Compound(fields)
    }

    fn name_tag(&self, id: i32) -> Tag {
        let name = usize::try_from(id)
            .ok()
            .and_then(|i| self.components.get(i));
        Tag::String(name.cloned().unwrap_or_default())
    }

    fn component_id(&self, name: Option<&Tag>) -> Option<i32> {
        let name = name?.as_str()?;
        let id = self.components.iter().position(|c| c == name)?;
        Some(id as i32)
    }

    /// Свои компоненты пишутся по именам: номера меняются от версии к версии.
    fn write_patch(&self, patch: &Patch) -> Tag {
        let added = patch
            .added
            .iter()
            .map(|(id, value)| {
                Tag::Compound(vec![
                    ("type".into(), self.name_tag(*id)),
                    ("value".into(), Tag::ByteArray(value.clone())),
                ])
            })
            .collect();
        let removed = patch.removed.iter().map(|&id| self.name_tag(id)).collect();
        Tag::Compound(vec![
            ("added".into(), Tag::List(added)),
            ("removed".into(), Tag::List(removed)),
        ])
    }

    fn read_patch(&self, tag: &Tag) -> Patch {
        let list = |name: &str| match tag.get(name) {
            Some(Tag::List(entries)) => entries.as_slice(),
            _ => &[],
        };
        let mut patch = Patch::default();
        for entry in list("added") {
            if let Some(id) = self.component_id(entry.get("type"))
                && let Some(Tag::ByteArray(value)) = entry.get("value")
            {
                patch.added.push((id, value.clone()));
            }
        }
        for name in list("removed") {
            patch.removed.extend(self.component_id(Some(name)));
        }
        patch.added.sort_by_key(|c| c.0);
        patch.removed.sort_unstable();
        patch
    }
}

fn meal(components: &Value, ids: &FxHashMap<String, i32>) -> Option<Meal> {
    let consumable = components.get("minecraft:consumable")?;
    let seconds = consumable["consume_seconds"].as_f64().unwrap_or(1.6);
    let food = components.get("minecraft:food");
    let remainder = components["minecraft:use_remainder"]["id"].as_str();
    Some(Meal {
        food: food.and_then(|f| {
            let nutrition = f["nutrition"].as_i64()? as i32;
            Some((nutrition, f["saturation"].as_f64()? as f32))
        }),
        always: food.is_some_and(|f| f["can_always_eat"].as_bool() == Some(true)),
        ticks: (seconds as f32 * 20.0) as i32,
        remainder: remainder.and_then(|name| ids.get(name).copied()),
        cooldown: (components["minecraft:use_cooldown"]["seconds"]
            .as_f64()
            .unwrap_or(0.0)
            * 20.0) as i32,
    })
}

fn equip(components: &Value) -> Option<usize> {
    Some(match components["minecraft:equippable"]["slot"].as_str()? {
        "head" => 5,
        "chest" => 6,
        "legs" => 7,
        "feet" => 8,
        "offhand" => 45,
        _ => return None,
    })
}

fn guard(components: &Value) -> Option<Guard> {
    let slots = ["head", "chest", "legs", "feet"];
    let mut found: Option<Guard> = None;
    for modifier in components["minecraft:attribute_modifiers"].as_array()? {
        let Some(at) = slots.iter().position(|&s| modifier["slot"] == s) else {
            continue;
        };
        let amount = modifier["amount"].as_f64().unwrap_or(0.0) as f32;
        let guard = found.get_or_insert(Guard {
            slot: 5 + at,
            armor: 0.0,
            toughness: 0.0,
            wears: components["minecraft:equippable"]["damage_on_hurt"] != false
                && components.get("minecraft:max_damage").is_some(),
        });
        match modifier["type"].as_str() {
            Some("minecraft:armor") => guard.armor += amount,
            Some("minecraft:armor_toughness") => guard.toughness += amount,
            _ => {}
        }
    }
    found
}
