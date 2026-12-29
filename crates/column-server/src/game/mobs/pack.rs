//! Поклажа лошадиных и лам: броня или ковер, сундук и ячейки их окна
//! (`AbstractHorse`, `AbstractChestedHorse`, `Llama`).

use column_protocol::clientbound::play;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::{Game, Mob, mount};
use crate::Shared;
use crate::items::Stack;
use crate::menu::Body;
use crate::mobs::Kind;

/// Рядов в сундуке и столбцов у ослика.
const ROWS: usize = 3;
const COLUMNS: usize = 5;

pub(super) fn llama(kind: &Kind) -> bool {
    matches!(
        kind.name.as_str(),
        "minecraft:llama" | "minecraft:trader_llama"
    )
}

/// Кому надевают сундук.
fn carries(kind: &Kind) -> bool {
    llama(kind) || matches!(kind.name.as_str(), "minecraft:donkey" | "minecraft:mule")
}

/// Защита и твердость конской брони по имени предмета.
fn plate(item: &str) -> Option<(f32, f32)> {
    let material = item
        .strip_prefix("minecraft:")?
        .strip_suffix("_horse_armor")?;
    Some(match material {
        "leather" => (3.0, 0.0),
        "copper" => (4.0, 0.0),
        "iron" => (5.0, 0.0),
        "golden" => (7.0, 0.0),
        "diamond" => (11.0, 2.0),
        "netherite" => (19.0, 3.0),
        _ => return None,
    })
}

/// Здоровье, скорость и сила прыжка лошадиных: у каждой свои.
#[derive(Clone, Copy)]
pub(in crate::game) struct Gait {
    pub(in crate::game) health: f32,
    speed: f64,
    jump: f64,
}

const SPEEDS: (f64, f64) = (0.1125, 0.3375);
const JUMPS: (f64, f64) = (0.4, 1.0);
const HEALTHS: (f64, f64) = (15.0, 30.0);
/// Имена атрибутов в записи существа и в пакете.
const TRAITS: [&str; 3] = [
    "minecraft:max_health",
    "minecraft:movement_speed",
    "minecraft:jump_strength",
];

/// `AbstractHorse.createOffspringAttribute`: около среднего родителей, с разбросом.
fn inherit(a: f64, b: f64, (low, high): (f64, f64), random: &mut impl Random) -> f64 {
    let (a, b) = (a.clamp(low, high), b.clamp(low, high));
    let range = (a - b).abs() + 0.15 * (high - low) * 2.0;
    let quality = (random.next_double() + random.next_double() + random.next_double()) / 3.0 - 0.5;
    let value = (a + b) / 2.0 + range * quality;
    if value > high {
        high - (value - high)
    } else if value < low {
        low + (low - value)
    } else {
        value
    }
}

impl Gait {
    /// Природные задатки нового существа (`randomizeAttributes`).
    pub(super) fn roll(name: &str, random: &mut impl Random) -> Option<Self> {
        let thrice = |random: &mut dyn FnMut() -> f64, step: f64| {
            random() * step + random() * step + random() * step
        };
        let mut unit = || random.next_double();
        let (speed, jump) = match name {
            "minecraft:horse" => (
                (0.45 + thrice(&mut unit, 0.3)) * 0.25,
                0.4 + thrice(&mut unit, 0.2),
            ),
            "minecraft:donkey"
            | "minecraft:mule"
            | "minecraft:llama"
            | "minecraft:trader_llama" => (0.175, 0.5),
            "minecraft:skeleton_horse" => (0.2, 0.4 + thrice(&mut unit, 0.2)),
            "minecraft:zombie_horse" => (
                (9.0 + thrice(&mut unit, 1.0)) / 42.16,
                0.5 + thrice(&mut unit, 1.0 / 15.0),
            ),
            _ => return None,
        };
        let health = match name {
            "minecraft:skeleton_horse" => 15.0,
            "minecraft:zombie_horse" => 25.0,
            _ => (15 + random.next_int_bounded(8) + random.next_int_bounded(9)) as f32,
        };
        Some(Self {
            health,
            speed,
            jump,
        })
    }

    pub(super) fn cross(a: Self, b: Self, random: &mut impl Random) -> Self {
        let health = inherit(f64::from(a.health), f64::from(b.health), HEALTHS, random);
        Self {
            health: health as f32,
            speed: inherit(a.speed, b.speed, SPEEDS, random),
            jump: inherit(a.jump, b.jump, JUMPS, random),
        }
    }

    fn values(&self) -> [f64; 3] {
        [f64::from(self.health), self.speed, self.jump]
    }

    pub(super) fn load(record: &Tag) -> Option<Self> {
        let listed = record.get("attributes").and_then(Tag::as_list)?;
        let base = |name: &str| {
            let found = listed
                .iter()
                .find(|e| e.get("id").and_then(Tag::as_str) == Some(name));
            match found.and_then(|e| e.get("base")) {
                Some(Tag::Double(v)) if v.is_finite() => Some(*v),
                _ => None,
            }
        };
        let [health, speed, jump] = TRAITS.map(base);
        Some(Self {
            health: health? as f32,
            speed: speed?,
            jump: jump?,
        })
    }

    pub(super) fn save(&self) -> Tag {
        let entry = |(name, base): (&str, f64)| {
            Tag::Compound(vec![
                ("id".to_string(), Tag::String(name.to_string())),
                ("base".to_string(), Tag::Double(base)),
            ])
        };
        Tag::List(TRAITS.into_iter().zip(self.values()).map(entry).collect())
    }

    /// Атрибуты для клиента: верхом он считает ход сам.
    pub(super) fn packet(&self, shared: &Shared, id: i32) -> Vec<u8> {
        let attributes: Vec<play::Attribute> = TRAITS
            .into_iter()
            .zip(self.values())
            .map(|(name, base)| play::Attribute {
                id: shared.registries.id("attribute", name).unwrap_or(0),
                base,
                modifiers: Vec::new(),
            })
            .collect();
        play::update_attributes(id, &attributes)
    }
}

/// Что на теле носит такой носильщик.
fn body_of(kind: &Kind) -> Option<Body> {
    match kind.name.as_str() {
        "minecraft:horse" | "minecraft:zombie_horse" => Some(Body::Horse),
        _ => llama(kind).then_some(Body::Llama),
    }
}

/// Сила ламы (столбцы ее сундука): от 1 до 3, изредка до 5.
pub(super) fn strength(uuid: u128) -> u8 {
    let roll = (uuid >> 64) as u32;
    let most = if roll.is_multiple_of(25) { 5 } else { 3 };
    (1 + roll / 25 % most) as u8
}

impl Mob {
    /// Столбцы сундука в окне.
    pub(super) fn columns(&self, kind: &Kind) -> usize {
        match &self.chest {
            None => 0,
            Some(_) if llama(kind) => usize::from(self.strength),
            Some(_) => COLUMNS,
        }
    }

    fn give_chest(&mut self, kind: &Kind) {
        let columns = if llama(kind) {
            usize::from(self.strength)
        } else {
            COLUMNS
        };
        self.chest = Some(vec![None; columns * ROWS]);
    }

    /// Что лежит в поклаже, для файла мира.
    pub(super) fn save_pack(&self, kind: &Kind, shared: &Shared, own: &mut Vec<(&str, Tag)>) {
        let table = &shared.item_table;
        let mut equipment = Vec::new();
        if self.saddled {
            let saddle = Tag::Compound(vec![
                ("id".into(), Tag::String("minecraft:saddle".into())),
                ("count".into(), Tag::Int(1)),
            ]);
            equipment.push(("saddle".into(), saddle));
        }
        if let Some(body) = &self.body {
            equipment.push(("body".into(), table.write_item(body)));
        }
        if !equipment.is_empty() {
            own.push(("equipment", Tag::Compound(equipment)));
        }
        if llama(kind) {
            own.push(("Strength", Tag::Int(i32::from(self.strength))));
            own.push(("Tame", Tag::Byte(i8::from(self.tamed))));
        }
        if carries(kind) {
            own.push(("ChestedHorse", Tag::Byte(i8::from(self.chest.is_some()))));
        }
        if let Some(chest) = &self.chest {
            let filled = chest.iter().enumerate();
            let items = filled.filter_map(|(at, s)| Some(table.write(at, s.as_ref()?)));
            own.push(("Items", Tag::List(items.collect())));
        }
    }

    pub(super) fn load_pack(&mut self, record: &Tag, kind: &Kind, shared: &Shared) {
        let table = &shared.item_table;
        let equipment = record.get("equipment");
        self.saddled = equipment.is_some_and(|e| e.get("saddle").is_some());
        if body_of(kind).is_some() {
            let body = equipment.and_then(|e| e.get("body"));
            self.body = body.and_then(|tag| Some(table.read(tag)?.1));
        }
        if llama(kind) {
            if let Some(strength) = record.get("Strength").and_then(Tag::as_int) {
                self.strength = strength.clamp(1, 5) as u8;
            }
            self.tamed = record.get("Tame").and_then(Tag::as_int) == Some(1);
        }
        let chested = record.get("ChestedHorse").and_then(Tag::as_int) == Some(1);
        if carries(kind) && chested {
            self.give_chest(kind);
            let items = record.get("Items").and_then(Tag::as_list);
            let chest = self.chest.as_mut().expect("сундук только что надет");
            for (at, stack) in items
                .unwrap_or_default()
                .iter()
                .filter_map(|t| table.read(t))
            {
                if let Some(slot) = chest.get_mut(at) {
                    *slot = Some(stack);
                }
            }
        }
    }

    /// Защита и твердость надетой брони.
    pub(super) fn plated(&self, shared: &Shared) -> (f32, f32) {
        let body = self.body.as_ref();
        body.and_then(|b| plate(shared.item_table.name(b.item)))
            .unwrap_or((0.0, 0.0))
    }
}

impl Game<'_> {
    /// Щелчок по носильщику: открыть поклажу, надеть сундук, броню или ковер.
    pub(super) fn pack_interact(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let Some(mob) = self
            .mobs
            .get(&entity)
            .filter(|m| m.alive() && m.growth >= 0)
        else {
            return false;
        };
        let kind = shared.kinds.get(mob.kind);
        if !(mount::horse(kind) || llama(kind)) || !mob.tamed {
            return false;
        }
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if player.sneaking {
            self.open_mount(id, entity);
            return true;
        }
        let Some(held) = player.inventory[slot].clone() else {
            return false;
        };
        let item = shared.item_table.name(held.item);
        let chest = item == "minecraft:chest" && carries(kind) && mob.chest.is_none();
        let worn = mob.body.is_none() && body_of(kind).is_some_and(|body| body.takes(item));
        if !chest && !worn {
            return false;
        }
        let position = mob.position;
        let sound = match (chest, llama(kind)) {
            (true, false) => "minecraft:entity.donkey.chest",
            (true, true) => "minecraft:entity.llama.chest",
            (false, false) => "minecraft:entity.horse.armor",
            (false, true) => "minecraft:entity.llama.swag",
        };
        if let Some(mob) = self.mobs.get_mut(&entity) {
            if chest {
                mob.give_chest(kind);
            } else {
                let mut one = held;
                one.count = 1;
                mob.body = Some(one);
            }
            mob.persistent = true;
        }
        self.sound_at(position, sound, 0.5, 1.0, None);
        self.consume(id, slot);
        true
    }

    /// Ячейки окна: седло, тело и сундук.
    pub(in crate::game) fn pack_slots(&self, entity: i32) -> Option<Vec<Option<Stack>>> {
        let mob = self.mobs.get(&entity).filter(|m| m.alive())?;
        let saddle = self.shared.item_table.id("minecraft:saddle");
        let saddle = saddle.filter(|_| mob.saddled).map(|s| Stack::new(s, 1));
        let mut slots = vec![saddle, mob.body.clone()];
        slots.extend(mob.chest.iter().flatten().cloned());
        Some(slots)
    }

    pub(in crate::game) fn set_pack_slots(&mut self, entity: i32, slots: &[Option<Stack>]) {
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return;
        };
        mob.saddled = slots[0].is_some();
        mob.body = slots[1].clone();
        if let Some(chest) = &mut mob.chest
            && chest.len() == slots.len() - 2
        {
            chest.clone_from_slice(&slots[2..]);
        }
        mob.persistent = true;
    }

    /// Что за носильщик: ездит ли под седлом, что носит на теле, где стоит и сколько столбцов.
    pub(in crate::game) fn pack_of(
        &self,
        entity: i32,
    ) -> Option<(bool, Option<Body>, [f64; 3], usize)> {
        let mob = self.mobs.get(&entity).filter(|m| m.alive())?;
        let kind = self.shared.kinds.get(mob.kind);
        if !(mount::horse(kind) || llama(kind)) {
            return None;
        }
        let saddle = mount::horse(kind);
        Some((saddle, body_of(kind), mob.position, mob.columns(kind)))
    }

    /// Все, что было надето и сложено, выпадает вместе с погибшим.
    pub(super) fn drop_pack(&mut self, mob: &Mob) {
        let table = &self.shared.item_table;
        let mut lost: Vec<Stack> = Vec::new();
        if mob.saddled
            && let Some(saddle) = table.id("minecraft:saddle")
        {
            lost.push(Stack::new(saddle, 1));
        }
        lost.extend(mob.body.clone());
        if let Some(chest) = &mob.chest {
            lost.extend(table.id("minecraft:chest").map(|c| Stack::new(c, 1)));
            lost.extend(chest.iter().flatten().cloned());
        }
        for stack in lost {
            self.drop_item(mob.position, [0.0, 0.2, 0.0], stack, 10);
        }
    }
}
