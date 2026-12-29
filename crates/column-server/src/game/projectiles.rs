//! Летящие предметы (`Projectile`): стрелы, снежки, яйца, эндер-жемчуг, пузырьки опыта и
//! взрывные зелья. Полет считает сервер, клиент повторяет его по начальной скорости и
//! поправляется редкими посылками места.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::features::level::flag;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::actions::{HOTBAR, MAIN, OFFHAND, eye_position};
use super::combat::Drawing;
use super::containers::{SEEN, add_to_inventory};
use super::dragon::{BODY, Harm};
use super::gateway::Traveller;
use super::health::{Attacker, Cause};
use super::mobs::{Blow, scaled};
use super::stored::Common;
use super::tnt::{Boom, Gust};
use super::survival::{CREATIVE, SPECTATOR};
use super::{Game, chunk_of, ticking};
use crate::advancements::{Event, Subject};
use crate::effects::{Instance, Work};
use crate::items::{Items, Stack};
use crate::placement::{self, Pos, ray};
use crate::rules::Rule;

const CROSSBOW_HIT: &str = "minecraft:item.crossbow.hit";
/// Во что стрела бьет без зачарований.
const ARROW_DAMAGE: f64 = 2.0;
/// Дальше этой высоты под дном мира снаряд пропадает.
const VOID: i32 = 64;
/// `ClientboundGameEventPacket.ARROW_HIT_PLAYER`.
const HIT_PLAYER: u8 = 6;
/// Событие мира: склянка разбилась, цветные брызги.
const SPLASH: i32 = 2002;
/// То же для мгновенного действия.
const INSTANT_SPLASH: i32 = 2007;
/// Цвет брызг пузырька опыта.
const BOTTLE_COLOR: i32 = -13_083_194;
/// Событие сущности: брошенное разлетелось.
const BROKE: u8 = 3;

/// Что летит.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Flies {
    Arrow,
    SpectralArrow,
    Snowball,
    Egg,
    Pearl,
    Bottle,
    Potion,
    Lingering,
    Trident,
    /// Большой огненный шар гаста.
    Fireball,
    /// Малый огненный шар всполоха.
    SmallFireball,
    /// Заряд ветра, брошенный игроком или раздатчиком.
    WindCharge,
    /// Череп иссушителя.
    WitherSkull,
    /// Порыв бриза.
    BreezeCharge,
    /// Самонаводящаяся пуля шалкера.
    ShulkerBullet,
}

impl Flies {
    const ALL: [Self; 15] = [
        Self::Arrow,
        Self::SpectralArrow,
        Self::Snowball,
        Self::Egg,
        Self::Pearl,
        Self::Bottle,
        Self::Potion,
        Self::Lingering,
        Self::Trident,
        Self::Fireball,
        Self::SmallFireball,
        Self::WindCharge,
        Self::WitherSkull,
        Self::BreezeCharge,
        Self::ShulkerBullet,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Arrow => "minecraft:arrow",
            Self::SpectralArrow => "minecraft:spectral_arrow",
            Self::Snowball => "minecraft:snowball",
            Self::Egg => "minecraft:egg",
            Self::Pearl => "minecraft:ender_pearl",
            Self::Bottle => "minecraft:experience_bottle",
            Self::Potion => "minecraft:splash_potion",
            Self::Lingering => "minecraft:lingering_potion",
            Self::Trident => "minecraft:trident",
            Self::Fireball => "minecraft:fireball",
            Self::SmallFireball => "minecraft:small_fireball",
            Self::WindCharge => "minecraft:wind_charge",
            Self::WitherSkull => "minecraft:wither_skull",
            Self::BreezeCharge => "minecraft:breeze_wind_charge",
            Self::ShulkerBullet => "minecraft:shulker_bullet",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }

    fn arrow(self) -> bool {
        matches!(self, Self::Arrow | Self::SpectralArrow | Self::Trident)
    }

    fn gravity(self) -> f64 {
        match self {
            Self::Arrow | Self::SpectralArrow | Self::Potion | Self::Lingering | Self::Trident => {
                0.05
            }
            Self::Bottle => 0.07,
            Self::Snowball | Self::Egg | Self::Pearl => 0.03,
            Self::Fireball
            | Self::SmallFireball
            | Self::WindCharge
            | Self::BreezeCharge
            | Self::ShulkerBullet
            | Self::WitherSkull => 0.0,
        }
    }

    /// Сторона коробки.
    fn side(self) -> f64 {
        match self {
            Self::Fireball => 1.0,
            Self::SmallFireball
            | Self::WindCharge
            | Self::BreezeCharge
            | Self::ShulkerBullet
            | Self::WitherSkull => 0.3125,
            _ if self.arrow() => 0.5,
            _ => 0.25,
        }
    }

    /// Огненный шар летит с разгоном и без тяжести.
    pub(super) fn charge(self) -> bool {
        matches!(
            self,
            Self::Fireball | Self::SmallFireball | Self::WitherSkull
        )
    }

    /// Бросок предмета из руки: что летит, с какой силой, на сколько градусов выше взгляда и с
    /// каким звуком.
    pub(super) fn thrown(item: &str) -> Option<(Self, f64, f32, &'static str)> {
        match item {
            "minecraft:snowball" => Some((Self::Snowball, 1.5, 0.0, "entity.snowball.throw")),
            "minecraft:egg" => Some((Self::Egg, 1.5, 0.0, "entity.egg.throw")),
            "minecraft:wind_charge" => {
                Some((Self::WindCharge, 1.5, 0.0, "entity.wind_charge.throw"))
            }
            "minecraft:ender_pearl" => Some((Self::Pearl, 1.5, 0.0, "entity.ender_pearl.throw")),
            "minecraft:experience_bottle" => {
                Some((Self::Bottle, 0.7, -20.0, "entity.experience_bottle.throw"))
            }
            "minecraft:splash_potion" => {
                Some((Self::Potion, 0.5, -20.0, "entity.splash_potion.throw"))
            }
            "minecraft:lingering_potion" => {
                Some((Self::Lingering, 0.5, -20.0, "entity.lingering_potion.throw"))
            }
            _ => None,
        }
    }
}

/// Кто может подобрать воткнувшуюся стрелу.
pub(super) const NOBODY: i8 = 0;
pub(super) const ANYONE: i8 = 1;
pub(super) const CREATIVE_ONLY: i8 = 2;

/// Чем стреляют из лука.
const AMMO: [&str; 3] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:tipped_arrow",
];
/// Разброс выстрела (`shoot`).
const SPREAD: f64 = 0.017_227_5;
/// Перезарядка эндер-жемчуга.
const PEARL_COOLDOWN: i32 = 20;
/// Перезарядка заряда ветра (`use_cooldown` 0,5 секунды).
const WIND_COOLDOWN: i32 = 10;
/// Скорость пули шалкера, ее урон и длительность левитации.
const BULLET_SPEED: f64 = 0.15;
const BULLET_DAMAGE: f32 = 4.0;
const BULLET_LIFT: i32 = 200;
/// Порыв бриза шире и слабее.
const BREEZE_RADIUS: f32 = 3.0;
const BREEZE_GUST: Gust = Gust {
    push: 0.9,
    charge: false,
};
/// Радиус порыва и множитель толчка заряда, брошенного игроком.
const WIND_RADIUS: f32 = 1.2;
const THROWN_GUST: Gust = Gust {
    push: 1.22,
    charge: true,
};

/// Один снаряд.
pub(super) struct Shot {
    pub flies: Flies,
    uuid: u128,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    yaw: f32,
    pitch: f32,
    /// Кто выпустил.
    pub owner: Option<u128>,
    /// Что подбирается или брошено.
    pub item: Option<Stack>,
    pub damage: f64,
    pub critical: bool,
    /// Уровень отдачи лука.
    pub punch: i32,
    pub burning: bool,
    /// Сколько существ стрела прошивает насквозь и кого уже прошила.
    pub pierce: i32,
    pierced: Vec<i32>,
    /// Виды убитых этой стрелой и арбалет, из которого она вылетела.
    slain: Vec<String>,
    pub weapon: Option<i32>,
    /// Из арбалета: другой звук попадания.
    pub crossbow: bool,
    /// Трезубец: сила "верности", блеск чар, уже ударил и уже возвращается.
    pub loyalty: u8,
    pub foil: bool,
    pub dealt: bool,
    pub returning: bool,
    pub pickup: i8,
    pub stuck: bool,
    /// Пуля шалкера: в кого летит.
    chase: Option<u64>,
    /// Эффект стрелы особого скелета.
    curse: Option<(&'static str, i32)>,
    /// Разгон огненного шара и сила его взрыва.
    pub accel: f64,
    pub blast: u8,
    /// Синий череп.
    pub dangerous: bool,
    pub life: i32,
    shake: i32,
    age: i32,
    /// Вышел из коробки выпустившего и может попасть и в него.
    left_owner: bool,
    /// Что клиенты знают о том, воткнулась ли стрела.
    shown_stuck: bool,
    shown_pierce: i32,
    shown_returning: bool,
    pub(super) watchers: BTreeSet<u64>,
}

pub(super) type Shots = BTreeMap<i32, Shot>;

/// Чем кончилось попадание стрелы в существо.
pub(super) enum Struck {
    /// Стрелы больше нет.
    Ended,
    /// Отскочила.
    Bounced,
    /// Прошла насквозь и летит дальше.
    Through,
}

/// Во что попал снаряд.
#[derive(Clone, Copy)]
pub(super) enum Target {
    Player(u64),
    Mob(i32),
    Crystal(i32),
    /// Часть тела дракона.
    Dragon(i32),
}

fn length(v: [f64; 3]) -> f64 {
    v.iter().map(|a| a * a).sum::<f64>().sqrt()
}

fn cell(p: [f64; 3]) -> Pos {
    (
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    )
}

/// Доля отрезка, на которой он входит в коробку.
pub(super) fn enters(from: [f64; 3], to: [f64; 3], min: [f64; 3], max: [f64; 3]) -> Option<f64> {
    let (mut near, mut far) = (0.0_f64, 1.0_f64);
    for a in 0..3 {
        let step = to[a] - from[a];
        if step.abs() < 1.0e-12 {
            if from[a] < min[a] || from[a] > max[a] {
                return None;
            }
            continue;
        }
        let one = (min[a] - from[a]) / step;
        let other = (max[a] - from[a]) / step;
        near = near.max(one.min(other));
        far = far.min(one.max(other));
        if near > far {
            return None;
        }
    }
    Some(near)
}

/// `lerpRotation`: угол идет к новому плавно и по короткой дуге.
fn turn(old: f32, new: f32) -> f32 {
    let mut old = old;
    while new - old < -180.0 {
        old -= 360.0;
    }
    while new - old >= 180.0 {
        old += 360.0;
    }
    old + (new - old) * 0.2
}

fn heading(v: [f64; 3]) -> (f32, f32) {
    let flat = v[0].hypot(v[2]);
    (
        v[0].atan2(v[2]).to_degrees() as f32,
        v[1].atan2(flat).to_degrees() as f32,
    )
}

fn double(tag: &Tag, key: &str) -> Option<f64> {
    match tag.get(key) {
        Some(Tag::Double(v)) => Some(*v),
        _ => None,
    }
}

impl Shot {
    pub(super) fn new(flies: Flies, uuid: u128, position: [f64; 3]) -> Self {
        Self {
            flies,
            uuid,
            position,
            velocity: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            owner: None,
            item: None,
            damage: ARROW_DAMAGE,
            critical: false,
            punch: 0,
            burning: false,
            pierce: 0,
            pierced: Vec::new(),
            slain: Vec::new(),
            weapon: None,
            crossbow: false,
            shown_pierce: 0,
            loyalty: 0,
            foil: false,
            dealt: false,
            returning: false,
            shown_returning: false,
            pickup: NOBODY,
            stuck: false,
            chase: None,
            curse: None,
            accel: 0.1,
            blast: 1,
            dangerous: false,
            life: 0,
            shake: 0,
            age: 0,
            left_owner: false,
            shown_stuck: false,
            watchers: BTreeSet::new(),
        }
    }

    /// Сдвигает, не меняя скорости.
    pub(super) fn shift(&mut self, by: [f64; 3]) {
        self.position = std::array::from_fn(|a| self.position[a] + by[a]);
    }

    pub(super) fn turn_around(&mut self, degrees: f32) {
        self.yaw += degrees;
    }

    fn hit_sound(&self) -> &'static str {
        if self.flies == Flies::Trident {
            "minecraft:item.trident.hit_ground"
        } else if self.crossbow {
            CROSSBOW_HIT
        } else {
            "minecraft:entity.arrow.hit"
        }
    }

    /// Задает скорость и смотрит туда же.
    pub(super) fn launch(&mut self, velocity: [f64; 3]) {
        self.velocity = velocity;
        (self.yaw, self.pitch) = heading(velocity);
    }

    pub(super) fn position(&self) -> [f64; 3] {
        self.position
    }

    pub(super) fn rotation(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }

    pub(super) fn watchers(&self) -> &BTreeSet<u64> {
        &self.watchers
    }

    fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let side = self.flies.side();
        let [x, y, z] = self.position;
        (
            [x - side / 2.0, y, z - side / 2.0],
            [x + side / 2.0, y + side, z + side / 2.0],
        )
    }

    pub(super) fn save(&self, table: &Items) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: self.stuck,
        };
        let mut own = vec![
            ("HasBeenShot", Tag::Byte(1)),
            ("LeftOwner", Tag::Byte(i8::from(self.left_owner))),
        ];
        if let Some(owner) = self.owner {
            let words = [96, 64, 32, 0].map(|shift| (owner >> shift) as i32);
            own.push(("Owner", Tag::IntArray(words.to_vec())));
        }
        if self.flies.arrow() {
            own.extend([
                ("life", Tag::Short(self.life as i16)),
                ("shake", Tag::Byte(self.shake as i8)),
                ("inGround", Tag::Byte(i8::from(self.stuck))),
                ("pickup", Tag::Byte(self.pickup)),
                ("damage", Tag::Double(self.damage)),
                ("crit", Tag::Byte(i8::from(self.critical))),
                ("PierceLevel", Tag::Byte(self.pierce as i8)),
                ("SoundEvent", Tag::String(self.hit_sound().into())),
            ]);
        }
        if self.flies.charge() {
            own.push(("acceleration_power", Tag::Double(self.accel)));
        }
        if self.flies == Flies::Fireball {
            own.push(("ExplosionPower", Tag::Byte(self.blast as i8)));
        }
        if self.flies == Flies::WitherSkull {
            own.push(("dangerous", Tag::Byte(i8::from(self.dangerous))));
        }
        if self.flies == Flies::Trident {
            own.push(("DealtDamage", Tag::Byte(i8::from(self.dealt))));
        }
        if let Some(item) = &self.item {
            let key = if self.flies.arrow() { "item" } else { "Item" };
            own.push((key, table.write_item(item)));
        }
        common.write(self.flies.name(), own)
    }

    pub(super) fn load(record: &Tag, table: &Items) -> Option<Self> {
        let flies = Flies::from_name(record.get("id")?.as_str()?)?;
        let common = Common::read(record)?;
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        let mut shot = Self::new(flies, common.uuid, common.position);
        shot.launch(common.velocity);
        shot.owner = match record.get("Owner") {
            Some(Tag::IntArray(words)) if words.len() == 4 => Some(
                words
                    .iter()
                    .fold(0, |all, &word| all << 32 | u128::from(word as u32)),
            ),
            _ => None,
        };
        let key = if flies.arrow() { "item" } else { "Item" };
        shot.item = record.get(key).and_then(|t| table.read(t)).map(|i| i.1);
        shot.left_owner = number("LeftOwner") == Some(1);
        shot.stuck = number("inGround") == Some(1);
        shot.dangerous = number("dangerous") == Some(1);
        shot.shown_stuck = shot.stuck;
        shot.life = number("life").unwrap_or(0);
        shot.shake = number("shake").unwrap_or(0);
        shot.pickup = number("pickup").unwrap_or(0) as i8;
        shot.damage = double(record, "damage").unwrap_or(ARROW_DAMAGE);
        shot.critical = number("crit") == Some(1);
        shot.pierce = number("PierceLevel").unwrap_or(0).max(0);
        shot.shown_pierce = shot.pierce;
        shot.dealt = number("DealtDamage") == Some(1);
        shot.accel = double(record, "acceleration_power").unwrap_or(0.1);
        shot.blast = number("ExplosionPower").unwrap_or(1).clamp(0, 127) as u8;
        let sound = record.get("SoundEvent").and_then(Tag::as_str);
        shot.crossbow = sound == Some(CROSSBOW_HIT);
        Some(shot)
    }
}

impl Game<'_> {
    /// Где лежат стрелы: сначала в левой руке и в правой, потом по всему инвентарю.
    pub(super) fn ammo_slot(&self, id: u64) -> Option<usize> {
        let player = self.players.get(&id)?;
        let table = &self.shared.item_table;
        [OFFHAND, HOTBAR + player.held]
            .into_iter()
            .chain(HOTBAR..HOTBAR + 9)
            .chain(MAIN..HOTBAR)
            .find(|&slot| {
                let held = player.inventory[slot].as_ref();
                held.is_some_and(|s| AMMO.contains(&table.name(s.item)))
            })
    }

    /// Правая кнопка с луком в руке: `true`, если в этой ячейке лук.
    pub(super) fn draw_bow(&mut self, id: u64, slot: usize) -> bool {
        let ammo = self.ammo_slot(id).is_some();
        let table = &self.shared.item_table;
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        if table.name(item) != "minecraft:bow" {
            return false;
        }
        if player.vitals.alive() && (ammo || player.creative()) {
            player.vitals.eating = None;
            player.combat.drawing = Some(Drawing {
                slot,
                item,
                ticks: 0,
            });
        }
        true
    }

    /// Отпустили натянутый лук (`BowItem.releaseUsing`).
    pub(super) fn loose(&mut self, id: u64) {
        let ammo = self.ammo_slot(id);
        let shared = self.shared;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(drawn) = player.combat.drawing.take() else {
            return;
        };
        match shared.item_table.name(drawn.item) {
            "minecraft:trident" => return self.throw_trident(id, drawn),
            "minecraft:spyglass" => {
                let at = player.position;
                let sound = "minecraft:item.spyglass.stop_using";
                return self.sound_at(at, sound, 1.0, 1.0, Some(id));
            }
            "minecraft:bow" => {}
            _ => return,
        }
        let Some(bow) = &player.inventory[drawn.slot] else {
            return;
        };
        let drawn_for = f64::from(drawn.ticks) / 20.0;
        let power = ((drawn_for * drawn_for + drawn_for * 2.0) / 3.0).min(1.0);
        if power < 0.1 || player.teleport.is_some() {
            return;
        }
        let enchantments = shared.loot.enchantments(bow);
        let level = |name: &str| {
            let found = enchantments.iter().find(|e| e.0 == name);
            found.map_or(0, |e| e.1)
        };
        let creative = player.creative();
        let arrows = ammo.and_then(|slot| player.inventory[slot].clone().map(|s| (slot, s)));
        let (from, mut stack) = match arrows {
            Some((slot, stack)) => (Some(slot), stack),
            None if creative => {
                let Ok(arrow) = shared.registries.id("item", "minecraft:arrow") else {
                    return;
                };
                (None, Stack::new(arrow, 1))
            }
            None => return,
        };
        stack.count = 1;
        let name = shared.item_table.name(stack.item);
        // бесконечность бережет только обычные стрелы
        let free = creative || name == "minecraft:arrow" && level("minecraft:infinity") > 0;
        let flies = if name == "minecraft:spectral_arrow" {
            Flies::SpectralArrow
        } else {
            Flies::Arrow
        };
        let punch = level("minecraft:punch");
        let burning = level("minecraft:flame") > 0;
        let strength = level("minecraft:power");
        let mut shot = self.launched(id, flies, power * 3.0, 0.0);
        shot.item = Some(stack);
        shot.pickup = if free { CREATIVE_ONLY } else { ANYONE };
        shot.critical = power >= 1.0;
        shot.punch = punch;
        shot.burning = burning;
        if strength > 0 {
            shot.damage += 1.0 + 0.5 * f64::from(strength - 1);
        }
        let at = shot.position();
        self.add_shot(shot);
        if !free && let Some(slot) = from {
            self.consume(id, slot);
        }
        self.used_slot(id, drawn.slot);
        self.wear(id, drawn.slot, 1);
        let pitch = 1.0 / (self.random.next_float() * 0.4 + 1.2) + power as f32 * 0.5;
        self.sound_at(at, "minecraft:entity.arrow.shoot", 1.0, pitch, None);
    }

    /// Снаряд от руки игрока: место, скорость с разбросом и движением бросившего.
    pub(super) fn launched(&mut self, id: u64, flies: Flies, power: f64, lift: f32) -> Shot {
        let uuid = self.new_uuid();
        let Some(player) = self.players.get(&id) else {
            return Shot::new(flies, uuid, [0.0; 3]);
        };
        let [x, y, z] = eye_position(player);
        let (yaw, pitch) = player.rotation;
        let movement = player.combat.movement();
        let (owner, on_ground) = (player.uuid, player.on_ground);
        let (yaw, level) = (yaw.to_radians(), pitch.to_radians());
        let look = [
            f64::from(-yaw.sin() * level.cos()),
            f64::from(-(pitch + lift).to_radians().sin()),
            f64::from(yaw.cos() * level.cos()),
        ];
        let size = length(look).max(1.0e-5);
        let velocity = look.map(|v| {
            let spread = SPREAD * (self.random.next_double() - self.random.next_double());
            (v / size + spread) * power
        });
        let lift = if on_ground { 0.0 } else { movement[1] };
        let mut shot = Shot::new(flies, uuid, [x, y - 0.1, z]);
        shot.launch([
            velocity[0] + movement[0],
            velocity[1] + lift,
            velocity[2] + movement[2],
        ]);
        shot.owner = Some(owner);
        shot
    }

    /// Правая кнопка с бросаемым в руке: `true`, если в этой ячейке такое.
    pub(super) fn throw_item(&mut self, id: u64, slot: usize) -> bool {
        let table = &self.shared.item_table;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(held) = &player.inventory[slot] else {
            return false;
        };
        let Some((flies, power, lift, sound)) = Flies::thrown(table.name(held.item)) else {
            return false;
        };
        if !player.vitals.alive() || player.combat.cooling(held.item) {
            return true;
        }
        let mut stack = held.clone();
        stack.count = 1;
        let item = stack.item;
        let at = player.position;
        let pitch = 0.4 / (self.random.next_float() * 0.4 + 0.8);
        self.sound_at(at, &format!("minecraft:{sound}"), 0.5, pitch, None);
        let mut shot = self.launched(id, flies, power, lift);
        // заряд ветра вылетает из самых глаз
        if flies == Flies::WindCharge {
            shot.position[1] += 0.1;
        }
        shot.item = Some(stack);
        self.add_shot(shot);
        let cooldown = match flies {
            Flies::Pearl => Some(PEARL_COOLDOWN),
            Flies::WindCharge => Some(WIND_COOLDOWN),
            _ => None,
        };
        if let Some(ticks) = cooldown
            && let Some(player) = self.players.get_mut(&id)
        {
            player.combat.cool(item, ticks);
            let group = self.shared.item_table.name(item);
            player.out.packet(play::cooldown(group, ticks));
        }
        self.used_slot(id, slot);
        self.consume(id, slot);
        true
    }

    /// Пуля шалкера, нацеленная на игрока; `true`, если вылетела.
    pub(super) fn launch_bullet(&mut self, owner: u128, from: [f64; 3], target: u64) -> bool {
        let uuid = self.new_uuid();
        let mut shot = Shot::new(Flies::ShulkerBullet, uuid, from);
        shot.owner = Some(owner);
        shot.chase = Some(target);
        shot.launch([0.0, BULLET_SPEED, 0.0]);
        self.add_shot(shot);
        true
    }

    fn bullet_hit(&mut self, shot: &Shot, target: Option<Target>, service: &ChunkService) {
        let Some(Target::Player(victim)) = target else {
            return;
        };
        let attacker = Attacker {
            id: None,
            entity: 0,
            position: shot.position,
        };
        if self
            .strike(victim, Cause::Mob, BULLET_DAMAGE, Some(attacker), service)
            .is_some()
            && let Some(effect) = self.shared.effects.id("minecraft:levitation")
        {
            self.add_effect(victim, Instance::new(effect, BULLET_LIFT, 0));
        }
    }

    /// Выстрел скелета в стоящего в `at` (`AbstractSkeleton.performRangedAttack`): чем выше
    /// сложность, тем кучнее.
    pub(super) fn arrow_from_mob(
        &mut self,
        owner: u128,
        eyes: [f64; 3],
        at: [f64; 3],
        height: f64,
        curse: Option<(&'static str, i32)>,
    ) {
        let difficulty = f64::from(self.shared.difficulty());
        let from = [eyes[0], eyes[1] - 0.1, eyes[2]];
        let (dx, dz) = (at[0] - from[0], at[2] - from[2]);
        // цель на треть роста, и повыше на дальность
        let dy = at[1] + height / 3.0 - from[1] + dx.hypot(dz) * 0.2;
        let size = length([dx, dy, dz]).max(1.0e-5);
        let spread = SPREAD * (14.0 - difficulty * 4.0);
        let velocity = [dx, dy, dz].map(|v| {
            let noise = spread * (self.random.next_double() - self.random.next_double());
            (v / size + noise) * 1.6
        });
        let uuid = self.new_uuid();
        let mut shot = Shot::new(Flies::Arrow, uuid, from);
        shot.launch(velocity);
        shot.owner = Some(owner);
        let noise = self.random.next_double() - self.random.next_double();
        shot.damage = ARROW_DAMAGE + difficulty * 0.11 + 0.574_25 * noise;
        shot.curse = curse;
        let arrow = self.shared.registries.id("item", "minecraft:arrow").ok();
        shot.item = arrow.map(|item| Stack::new(item, 1));
        self.add_shot(shot);
    }

    /// Что стрела с зельем или спектральная оставляет на цели.
    fn tip_effects(&self, shot: &Shot) -> Vec<Instance> {
        if shot.flies == Flies::SpectralArrow {
            let glowing = self.shared.effects.id("minecraft:glowing");
            return glowing
                .map(|e| Instance::new(e, 200, 0))
                .into_iter()
                .collect();
        }
        if let Some((name, duration)) = shot.curse {
            let effect = self.shared.effects.id(name);
            return effect
                .map(|e| Instance::new(e, duration, 0))
                .into_iter()
                .collect();
        }
        let Some(item) = &shot.item else {
            return Vec::new();
        };
        let mut effects = self.potion_effects(item);
        // у стрелы с зельем действие в восемь раз короче
        for effect in &mut effects {
            if !self.instant(effect.effect) && effect.duration > 0 {
                effect.duration = (effect.duration / 8).max(1);
            }
        }
        effects
    }

    /// Добавляет снаряд в мир.
    pub(super) fn add_shot(&mut self, shot: Shot) -> i32 {
        let id = self.shared.entity_id();
        self.shots.insert(id, shot);
        // как в ваниле, клиенты узнают о нем сразу, даже если он кончится в тот же тик
        self.sync_shot(id);
        id
    }

    /// Номер сущности того, кто выпустил снаряд.
    pub(super) fn owner_entity(&self, owner: Option<u128>) -> Option<i32> {
        let uuid = owner?;
        match self.player_by_uuid(uuid) {
            Some(id) => self.players.get(&id).map(|p| p.entity_id),
            None => self.mob_by_uuid(uuid),
        }
    }

    /// Задевает ли коробка со стороной `2 * half` вокруг точки чью-нибудь коллизию.
    fn touches(&self, point: [f64; 3], half: f64) -> bool {
        self.obstructed(point.map(|v| v - half), point.map(|v| v + half))
    }

    /// Задевает ли коробка чью-нибудь коллизию; заборы и стены выше своей клетки.
    pub(super) fn obstructed(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        let data = &self.shared.world.blocks;
        let (low, high) = (cell(min), cell(max));
        (low.0..=high.0).any(|x| {
            (low.1 - 1..=high.1).any(|y| {
                (low.2..=high.2).any(|z| {
                    let origin = [f64::from(x), f64::from(y), f64::from(z)];
                    let state = self.block((x, y, z));
                    data.collision.boxes(state, (x, y, z)).iter().any(|b| {
                        (0..3).all(|a| origin[a] + b[a] < max[a] && origin[a] + b[a + 3] > min[a])
                    })
                })
            })
        })
    }

    pub(super) fn tick_shots(&mut self, service: &ChunkService) {
        if self.shots.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.shots.keys().copied().collect();
        for id in ids {
            let Some(mut shot) = self.shots.remove(&id) else {
                continue;
            };
            let from = shot.position;
            let stays = !self.running || !ticking(&self.slots, chunk_of(shot.position)) || {
                shot.age += 1;
                if shot.flies.arrow() {
                    self.fly_arrow(id, &mut shot, service)
                } else if shot.flies.charge() {
                    self.fly_charge(&mut shot, service)
                } else {
                    self.fly_thrown(id, &mut shot, service)
                }
            };
            // жемчуг, пролетевший сквозь врата Края, появляется на выходе из них
            if stays
                && shot.flies == Flies::Pearl
                && let Some(gateway) = self.gateway_on_path(from, shot.position)
                && self.wake_gateway(gateway)
            {
                self.cross_gateway(Traveller::Pearl(id, Box::new(shot)), gateway);
                continue;
            }
            if stays {
                self.shots.insert(id, shot);
            } else {
                self.send_to_all(&shot.watchers, &play::remove_entities(&[id]));
            }
        }
        self.pick_shots();
        self.sync_shots();
    }

    /// Выход из врат Края: жемчуг появляется там без скорости.
    pub(super) fn arrive_shot(&mut self, id: i32, mut shot: Shot, position: [f64; 3]) {
        shot.position = position;
        shot.velocity = [0.0; 3];
        let rotation = (shot.yaw, shot.pitch);
        let packet = play::entity_position_sync(id, position, [0.0; 3], rotation, false);
        self.send_to_all(&shot.watchers, &packet);
        self.shots.insert(id, shot);
    }

    /// Вышел ли снаряд из коробки выпустившего (`checkLeftOwner`).
    pub(super) fn check_left(&self, shot: &mut Shot) {
        if shot.left_owner {
            return;
        }
        let (mut min, mut max) = shot.bounds();
        for a in 0..3 {
            min[a] += shot.velocity[a].min(0.0) - 1.0;
            max[a] += shot.velocity[a].max(0.0) + 1.0;
        }
        let meets =
            |low: [f64; 3], high: [f64; 3]| (0..3).all(|a| low[a] < max[a] && high[a] > min[a]);
        let owner = shot.owner;
        let player = self.players.values().any(|p| {
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            Some(p.uuid) == owner
                && meets([x - half, y, z - half], [x + half, y + height, z + half])
        });
        let mob = owner
            .and_then(|uuid| self.mob_by_uuid(uuid))
            .and_then(|id| self.mob_box(id))
            .is_some_and(|(low, high)| meets(low, high));
        shot.left_owner = !player && !mob;
    }

    /// Первое, что снаряд заденет на пути, и на какой его доле.
    pub(super) fn first_hit(
        &self,
        shot: &Shot,
        from: [f64; 3],
        to: [f64; 3],
    ) -> Option<(Target, f64)> {
        if shot.dealt {
            return None;
        }
        let margin = (f64::from(shot.age - 2) / 20.0).clamp(0.0, 0.3);
        let spare = |uuid: u128| !shot.left_owner && Some(uuid) == shot.owner;
        let mut best: Option<(Target, f64)> = None;
        let mut offer = |target: Target, min: [f64; 3], max: [f64; 3]| {
            let min = min.map(|v| v - margin);
            let max = max.map(|v| v + margin);
            if let Some(at) = enters(from, to, min, max)
                && best.is_none_or(|b| at < b.1)
            {
                best = Some((target, at));
            }
        };
        // стрелы и трезубец пролетают сквозь товарищей, которых ранить нельзя
        let arrow = matches!(shot.flies, Flies::Arrow | Flies::SpectralArrow | Flies::Trident);
        let shooter = shot.owner.filter(|_| arrow);
        let shooter = shooter.and_then(|uuid| self.player_by_uuid(uuid));
        for (&id, p) in &self.players {
            if p.won || !p.vitals.alive() || p.game_mode == SPECTATOR || spare(p.uuid) {
                continue;
            }
            if shooter.is_some_and(|by| !self.may_harm(by, id)) {
                continue;
            }
            if shot.pierced.contains(&p.entity_id) {
                continue;
            }
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            offer(
                Target::Player(id),
                [x - half, y, z - half],
                [x + half, y + height, z + half],
            );
        }
        let low: [f64; 3] = std::array::from_fn(|a| from[a].min(to[a]) - 3.0);
        let high: [f64; 3] = std::array::from_fn(|a| from[a].max(to[a]) + 3.0);
        for id in self.mobs_around(low, high) {
            if let Some((min, max)) = self.mob_box(id)
                && !self.mob_uuid(id).is_some_and(spare)
                && !shot.pierced.contains(&id)
            {
                offer(Target::Mob(id), min, max);
            }
        }
        // заряд ветра пролетает сквозь кристаллы Края
        let windy = matches!(shot.flies, Flies::WindCharge | Flies::BreezeCharge);
        for (id, min, max) in self.crystals_around(low, high) {
            if !windy {
                offer(Target::Crystal(id), min, max);
            }
        }
        for (id, min, max) in self.dragon_parts_around(low, high) {
            if !shot.pierced.contains(&id) {
                offer(Target::Dragon(id), min, max);
            }
        }
        best
    }

    /// Тик стрелы; `false`, если она пропала.
    fn fly_arrow(&mut self, id: i32, shot: &mut Shot, service: &ChunkService) -> bool {
        if shot.flies == Flies::Trident && !self.guide_trident(shot) {
            return false;
        }
        if !shot.returning && !shot.stuck && self.touches(shot.position, 1.0e-4) {
            shot.velocity = [0.0; 3];
            shot.stuck = true;
        }
        shot.shake = (shot.shake - 1).max(0);
        let data = &self.shared.world.blocks;
        let wet = data.has(self.block(cell(shot.position)), flag::WATER);
        if wet {
            shot.burning = false;
        }
        if shot.stuck {
            if self.touches(shot.position, 0.06) {
                shot.life += 1;
                // верный трезубец ждет хозяина сколько угодно
                let kept = shot.loyalty > 0 && shot.pickup == ANYONE;
                return kept || shot.life < self.tuning.arrow_lifetime;
            }
            // блок убрали: стрела падает дальше
            shot.stuck = false;
            shot.velocity = shot
                .velocity
                .map(|v| v * f64::from(self.random.next_float() * 0.2));
            shot.life = 0;
            return true;
        }
        let movement = shot.velocity;
        // трезубец в воде почти не тормозит
        if wet {
            let kept = if shot.flies == Flies::Trident {
                0.99
            } else {
                0.6
            };
            shot.velocity = shot.velocity.map(|v| v * kept);
        }
        // возвращающийся смотрит назад и летит сквозь все
        let (yaw, pitch) = match shot.returning {
            true => heading([-movement[0], movement[1], -movement[2]]),
            false => heading(movement),
        };
        (shot.yaw, shot.pitch) = (turn(shot.yaw, yaw), turn(shot.pitch, pitch));
        self.check_left(shot);
        if shot.returning {
            shot.shift(movement);
            if !wet {
                shot.velocity = shot.velocity.map(|v| v * 0.99);
            }
            return true;
        }
        let from = shot.position;
        let to: [f64; 3] = std::array::from_fn(|a| from[a] + movement[a]);
        let data = &self.shared.world.blocks;
        let wall = ray::impact(data, |pos| self.block(pos), from, to);
        let end = wall.map_or(to, |(at, _)| {
            std::array::from_fn(|a| from[a] + movement[a] * at)
        });
        let mut start = from;
        loop {
            let Some((target, at)) = self.first_hit(shot, start, end) else {
                if wall.is_some() {
                    // не доходит до грани на волосок, чтобы не оказаться внутри
                    shot.position =
                        std::array::from_fn(|a| end[a] - shot.velocity[a].signum() * 0.05);
                    shot.velocity = [0.0; 3];
                    shot.stuck = true;
                    shot.shake = 7;
                    shot.critical = false;
                    shot.punch = 0;
                    self.arrow_thud(shot.position, shot.hit_sound());
                    if let Some(wall) = wall {
                        if shot.flies == Flies::Trident {
                            self.trident_on_block(shot, wall.1);
                        }
                        self.hit_target(shot, from, to, wall, service);
                    }
                    // воткнувшаяся стрела забывает про арбалет и про прошитых
                    shot.crossbow = false;
                    shot.pierce = 0;
                    shot.pierced.clear();
                } else {
                    shot.position = to;
                }
                break;
            };
            shot.position = std::array::from_fn(|a| start[a] + (end[a] - start[a]) * at);
            let struck = match shot.flies {
                Flies::Trident => self.trident_strikes(id, shot, target, service),
                _ => self.arrow_strikes(id, shot, target, service),
            };
            match struck {
                Struck::Ended => return false,
                Struck::Bounced => break,
                Struck::Through => start = shot.position,
            }
        }
        if !wet {
            shot.velocity = shot.velocity.map(|v| v * 0.99);
        }
        if !shot.stuck {
            shot.velocity[1] -= shot.flies.gravity();
        }
        shot.position[1] > f64::from(self.dimension.vert.min_y - VOID)
    }

    fn arrow_thud(&mut self, at: [f64; 3], sound: &str) {
        let pitch = 1.2 / (self.random.next_float() * 0.2 + 0.9);
        self.sound_at(at, sound, 1.0, pitch, None);
    }

    /// `onHitEntity` стрелы.
    fn arrow_strikes(
        &mut self,
        id: i32,
        shot: &mut Shot,
        target: Target,
        service: &ChunkService,
    ) -> Struck {
        if shot.pierce > 0 {
            if shot.pierced.len() > shot.pierce as usize {
                return Struck::Ended;
            }
            let number = match target {
                Target::Player(victim) => self.players.get(&victim).map(|p| p.entity_id),
                Target::Mob(victim) | Target::Crystal(victim) | Target::Dragon(victim) => {
                    Some(victim)
                }
            };
            shot.pierced.extend(number);
        }
        if let Target::Crystal(crystal) = target {
            let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
            self.burst_crystal(crystal, true, shooter, service);
            self.arrow_thud(shot.position, shot.hit_sound());
            return if shot.pierce > 0 {
                Struck::Through
            } else {
                Struck::Ended
            };
        }
        // эндермен уворачивается, и стрела летит дальше
        if let Target::Mob(victim) = target
            && self.mob_dodges(victim)
        {
            return Struck::Through;
        }
        let speed = length(shot.velocity);
        let mut damage = (speed * shot.damage)
            .clamp(0.0, f64::from(i32::MAX / 4))
            .ceil() as i32;
        if shot.critical {
            damage += self.random.next_int_bounded(damage / 2 + 2);
        }
        let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        let entity = self.owner_entity(shot.owner).unwrap_or(id);
        // толчок идет по направлению полета: бьющий считается стоящим позади цели
        let behind = |at: [f64; 3]| [at[0] - shot.velocity[0], at[1], at[2] - shot.velocity[2]];
        let hurt = match target {
            Target::Player(victim) => {
                let Some(at) = self.players.get(&victim).map(|p| p.position) else {
                    return Struck::Bounced;
                };
                let attacker = Attacker {
                    id: shooter,
                    entity,
                    position: behind(at),
                };
                self.shot_player(victim, Cause::Arrow, damage as f32, attacker, shot, service)
            }
            Target::Mob(victim) => {
                let from = self.mob_position(victim).map(behind);
                let blow = Blow {
                    player: shooter,
                    from,
                    kind: Some("minecraft:arrow"),
                };
                let name = self.mob_kind_name(victim).map(str::to_string);
                let hurt = self.shot_mob(victim, damage as f32, blow, service);
                if hurt {
                    let dead = self.mob_box(victim).is_none();
                    self.arrow_score(shot, shooter, name.filter(|_| dead));
                }
                hurt
            }
            Target::Dragon(part) => {
                let from = behind(shot.position);
                self.dragon_part(part).is_some_and(|(dragon, part)| {
                    let amount = damage as f32;
                    let harm = if shooter.is_some() {
                        Harm::Arrow
                    } else {
                        Harm::Other
                    };
                    self.hurt_dragon(dragon, part, amount, harm, Some(from))
                })
            }
            Target::Crystal(_) => return Struck::Ended,
        };
        if !hurt {
            // отскакивает назад и теряет почти всю скорость
            shot.velocity = shot.velocity.map(|v| v * -0.1);
            shot.yaw += 180.0;
            if shot.velocity.iter().map(|v| v * v).sum::<f64>() < 1.0e-7 {
                if shot.pickup == ANYONE
                    && let Some(item) = shot.item.clone()
                {
                    self.drop_contents(cell(shot.position), item);
                }
                return Struck::Ended;
            }
            return Struck::Bounced;
        }
        self.after_arrow(shot, target);
        for effect in self.tip_effects(shot) {
            match target {
                Target::Player(id) if self.instant(effect.effect) => {
                    self.splash_effect(id, effect, 1.0, service);
                }
                Target::Player(id) => {
                    self.add_effect(id, effect);
                }
                Target::Mob(id) => self.splash_mob(id, &effect, 1.0, shooter, service),
                Target::Crystal(_) | Target::Dragon(_) => {}
            }
        }
        self.arrow_thud(shot.position, shot.hit_sound());
        if let (Target::Player(victim), Some(owner)) = (target, shooter)
            && victim != owner
            && let Some(player) = self.players.get(&owner)
        {
            player.out.packet(play::game_event(HIT_PLAYER, 0.0));
        }
        if shot.pierce > 0 {
            Struck::Through
        } else {
            Struck::Ended
        }
    }

    /// Попадание в мишень (`TargetBlock.onProjectileHit`): чем ближе к середине грани, тем
    /// сильнее сигнал.
    fn hit_target(
        &mut self,
        shot: &Shot,
        from: [f64; 3],
        to: [f64; 3],
        (share, pos): (f64, Pos),
        service: &ChunkService,
    ) {
        let data = &self.shared.world.blocks;
        if data.reg.name(self.block(pos)) != "minecraft:target" {
            return;
        }
        let Some(face) = ray::struck(data, |p| self.block(p), from, to) else {
            return;
        };
        let point: [f64; 3] = std::array::from_fn(|a| from[a] + (to[a] - from[a]) * share);
        let off = point.map(|v| (v - v.floor() - 0.5).abs());
        let through = match face {
            (_, y, _) if y != 0 => 1,
            (_, _, z) if z != 0 => 2,
            _ => 0,
        };
        let across = (0..3).filter(|&a| a != through).map(|a| off[a]);
        let miss = across.fold(0.0, f64::max);
        let near = ((0.5 - miss) / 0.5).clamp(0.0, 1.0);
        let strength = (15.0 * near).ceil().max(1.0) as u8;
        let delay = match shot.flies {
            Flies::Arrow | Flies::SpectralArrow | Flies::Trident => 20,
            _ => 8,
        };
        let random = &mut self.random;
        let edited = service.edit((pos.0 >> 4, pos.2 >> 4), |view| {
            placement::hit_target(data, view, pos, strength, delay, random);
        });
        if let Some(((), edited)) = edited {
            self.publish(edited);
        }
        let Some(owner) = shot.owner.and_then(|uuid| self.player_by_uuid(uuid)) else {
            return;
        };
        self.award_custom(owner, "target_hit", 1);
        let distance = self.players.get(&owner).map_or(0.0, |p| {
            (point[0] - p.position[0]).hypot(point[2] - p.position[2])
        });
        let event = Event::Target {
            signal: strength,
            distance,
        };
        self.achieve(owner, event);
    }

    /// Достижения за убитых стрелой: прошивающая считает всех с начала полета.
    fn arrow_score(&mut self, shot: &mut Shot, shooter: Option<u64>, killed: Option<String>) {
        let Some(shooter) = shooter else {
            return;
        };
        if shot.pierce == 0 {
            shot.slain.clear();
        }
        if killed.is_none() && shot.pierce == 0 {
            return;
        }
        shot.slain.extend(killed);
        let victims: Vec<Subject> = shot.slain.iter().map(|name| Subject::of(name)).collect();
        let event = Event::ArrowKills {
            weapon: shot.weapon,
            victims: &victims,
        };
        self.achieve(shooter, event);
    }

    /// Огонь и отдача зачарованного лука.
    fn after_arrow(&mut self, shot: &Shot, target: Target) {
        if shot.burning {
            match target {
                Target::Player(victim) => self.ignite_player(victim, 100),
                Target::Mob(victim) => self.ignite_mob(victim, 100),
                Target::Crystal(_) | Target::Dragon(_) => {}
            }
        }
        if shot.punch > 0 {
            let flat = shot.velocity[0].hypot(shot.velocity[2]);
            if flat > 0.0 {
                let scale = f64::from(shot.punch) * 0.6 / flat;
                let push = [shot.velocity[0] * scale, 0.1, shot.velocity[2] * scale];
                match target {
                    Target::Player(victim) => self.push_player(victim, push),
                    Target::Mob(victim) => self.push_mob(victim, push),
                    Target::Crystal(_) | Target::Dragon(_) => {}
                }
            }
        }
    }

    /// Снаряд попал в игрока. `false`, если урон не прошел.
    pub(super) fn shot_player(
        &mut self,
        victim: u64,
        cause: Cause,
        amount: f32,
        attacker: Attacker,
        shot: &Shot,
        service: &ChunkService,
    ) -> bool {
        // в сообщении о смерти назван стрелявший, а без него сам снаряд
        let name = match attacker.id.and_then(|id| self.players.get(&id)) {
            Some(player) => player.name.clone().into(),
            None => self.shot_name(shot),
        };
        let now = self.game_time;
        // урон от существ зависит от сложности
        let amount = match attacker.id {
            Some(_) => amount,
            None => scaled(amount, self.shared.difficulty()),
        };
        let pvp = attacker.id.is_none_or(|id| id == victim) || self.shared.rules.on(Rule::Pvp);
        let Some(target) = self.players.get_mut(&victim) else {
            return false;
        };
        let previous = target.vitals.foe.replace(super::combat::Foe {
            name,
            weapon: None,
            at: now,
        });
        let hit = pvp
            .then(|| self.strike(victim, cause, amount, Some(attacker), service))
            .flatten();
        match hit {
            Some(fresh) => {
                if fresh {
                    self.send_motion(victim);
                }
                true
            }
            None => {
                if let Some(target) = self.players.get_mut(&victim) {
                    target.vitals.foe = previous;
                }
                false
            }
        }
    }

    /// Имя стрелявшего существа или самого снаряда для сообщения о смерти.
    fn shot_name(&self, shot: &Shot) -> column_protocol::text::Text {
        let name = shot
            .owner
            .and_then(|uuid| self.mob_by_uuid(uuid))
            .and_then(|id| self.mob_title(id));
        name.unwrap_or_else(|| {
            let key = format!("entity.{}", shot.flies.name().replace(':', "."));
            column_protocol::text::Text::translate(key, Vec::new())
        })
    }

    /// Тик брошенного предмета; `false`, если он разлетелся.
    fn fly_thrown(&mut self, id: i32, shot: &mut Shot, service: &ChunkService) -> bool {
        // жемчуг погибшего пропадает
        if shot.flies == Flies::Pearl
            && let Some(owner) = shot.owner.and_then(|uuid| self.player_by_uuid(uuid))
            && self.players.get(&owner).is_some_and(|p| !p.vitals.alive())
        {
            return false;
        }
        shot.velocity[1] -= shot.flies.gravity();
        let data = &self.shared.world.blocks;
        let wet = data.has(self.block(cell(shot.position)), flag::WATER);
        let windy = matches!(shot.flies, Flies::WindCharge | Flies::BreezeCharge);
        if let Some(target) = shot.chase
            && let Some(at) = self.prey(target)
        {
            let d: [f64; 3] = std::array::from_fn(|a| at[a] + [0.0, 0.9, 0.0][a] - shot.position[a]);
            let far = length(d).max(1.0e-5);
            for a in 0..3 {
                shot.velocity[a] += (d[a] / far * BULLET_SPEED - shot.velocity[a]) * 0.2;
            }
        }
        // заряд ветра и пуля не тормозят ни в воздухе, ни в воде
        let drag = match (windy || shot.flies == Flies::ShulkerBullet, wet) {
            (true, _) => 1.0,
            (false, true) => 0.8,
            (false, false) => 0.99,
        };
        // улетевший выше мира заряд лопается сам
        let top = self.dimension.vert.min_y + self.dimension.vert.height - 1;
        if windy && shot.position[1] > f64::from(top + 30) {
            self.wind_burst(shot.position, WIND_RADIUS, THROWN_GUST, service);
            return false;
        }
        shot.velocity = shot.velocity.map(|v| v * drag);
        self.check_left(shot);
        let from = shot.position;
        let to: [f64; 3] = std::array::from_fn(|a| from[a] + shot.velocity[a]);
        let data = &self.shared.world.blocks;
        let wall = ray::impact(data, |pos| self.block(pos), from, to);
        let end = wall.map_or(to, |(at, _)| {
            std::array::from_fn(|a| from[a] + (to[a] - from[a]) * at)
        });
        let target = self.first_hit(shot, from, end);
        shot.position = match target {
            Some((_, at)) => std::array::from_fn(|a| from[a] + (end[a] - from[a]) * at),
            None => end,
        };
        if target.is_some() || wall.is_some() {
            if let (None, Some(wall)) = (target, wall) {
                self.hit_target(shot, from, to, wall, service);
            }
            if windy {
                // о стену порыв идет чуть в стороне от нее
                let face = match (target, wall) {
                    (None, Some(_)) => {
                        let data = &self.shared.world.blocks;
                        ray::struck(data, |pos| self.block(pos), from, to)
                    }
                    _ => None,
                };
                let away = face.map_or([0.0; 3], |f| [f.0, f.1, f.2].map(|v| 0.25 * f64::from(v)));
                let at = std::array::from_fn(|a| shot.position[a] + away[a]);
                self.wind_hit(shot, target.map(|t| t.0), service);
                let (radius, gust) = if shot.flies == Flies::BreezeCharge {
                    (BREEZE_RADIUS, BREEZE_GUST)
                } else {
                    (WIND_RADIUS, THROWN_GUST)
                };
                self.wind_burst(at, radius, gust, service);
                return false;
            }
            self.burst(id, shot, target.map(|t| t.0), from, service);
            return false;
        }
        let (yaw, pitch) = heading(shot.velocity);
        (shot.yaw, shot.pitch) = (turn(shot.yaw, yaw), turn(shot.pitch, pitch));
        shot.position[1] > f64::from(self.dimension.vert.min_y - VOID)
    }

    /// Брошенный предмет во что-то попал (`onHit`); `before` это место в начале тика.
    fn burst(
        &mut self,
        id: i32,
        shot: &mut Shot,
        target: Option<Target>,
        before: [f64; 3],
        service: &ChunkService,
    ) {
        let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        // попадание этих трех наносит урон, пусть и нулевой, а кристаллу хватает любого
        if let Some(Target::Crystal(crystal)) = target
            && matches!(shot.flies, Flies::Snowball | Flies::Egg | Flies::Pearl)
        {
            self.burst_crystal(crystal, true, shooter, service);
        }
        if let Some(Target::Mob(victim)) = target
            && matches!(shot.flies, Flies::Snowball | Flies::Egg | Flies::Pearl)
        {
            // снежок ранит только всполоха, остальным достается один толчок
            let blaze = self.mob_kind_name(victim) == Some("minecraft:blaze");
            let amount = if blaze && shot.flies == Flies::Snowball {
                3.0
            } else {
                0.0
            };
            let from = self
                .mob_position(victim)
                .map(|at| [at[0] - shot.velocity[0], at[1], at[2] - shot.velocity[2]]);
            let blow = Blow {
                player: shooter,
                from,
                kind: Some("minecraft:thrown"),
            };
            self.shot_mob(victim, amount, blow, service);
        }
        if shot.flies == Flies::Egg {
            self.hatch(shot.position);
        }
        match shot.flies {
            Flies::Snowball | Flies::Egg => {
                self.send_to_all(&shot.watchers, &play::entity_event(id, BROKE));
            }
            Flies::Pearl => self.land_pearl(shooter, before, service),
            Flies::Bottle => {
                let at = cell(shot.position);
                let event = play::level_event(SPLASH, at, BOTTLE_COLOR);
                self.send_near(shot.position, SEEN, &event);
                let points = 3 + self.random.next_int_bounded(5) + self.random.next_int_bounded(5);
                self.award(shot.position, points);
            }
            Flies::Potion => self.splash(shot, target.is_some(), service),
            Flies::Lingering => self.shatter_lingering(shot),
            Flies::Arrow | Flies::SpectralArrow | Flies::Trident | Flies::WindCharge => {}
            Flies::BreezeCharge => {}
            Flies::ShulkerBullet => self.bullet_hit(shot, target, service),
            Flies::Fireball | Flies::SmallFireball | Flies::WitherSkull => {}
        }
    }

    /// Прямое попадание заряда ветра стоит единицы здоровья (`AbstractWindCharge.onHitEntity`).
    fn wind_hit(&mut self, shot: &Shot, target: Option<Target>, service: &ChunkService) {
        let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        let from: [f64; 3] = std::array::from_fn(|a| shot.position[a] - shot.velocity[a]);
        let kind = "minecraft:wind_charge";
        match target {
            Some(Target::Mob(victim)) => {
                let blow = Blow {
                    player: shooter,
                    from: Some(from),
                    kind: Some(kind),
                };
                self.shot_mob(victim, 1.0, blow, service);
            }
            Some(Target::Player(victim)) => {
                let Some(&damage) = self.shared.damage_types.get(kind) else {
                    return;
                };
                let entity = shooter
                    .and_then(|id| self.players.get(&id))
                    .map(|p| p.entity_id);
                let attacker = entity.map(|entity| Attacker {
                    id: shooter,
                    entity,
                    position: from,
                });
                let cause = Cause::named(damage, attacker.is_some());
                self.strike(victim, cause, 1.0, attacker, service);
            }
            _ => {}
        }
    }

    /// Порыв ветра: толкает всех вокруг и дергает блоки, ничего не ломая.
    pub(super) fn wind_burst(
        &mut self,
        center: [f64; 3],
        radius: f32,
        gust: Gust,
        service: &ChunkService,
    ) {
        let boom = Boom {
            center,
            radius,
            fire: false,
            decay: false,
            cause: Cause::Explosion,
            flooded: None,
            harmless: true,
            spare_rails: false,
            gust: Some(gust),
            skull: None,
        };
        self.explode(&boom, service);
    }

    /// Бросивший жемчуг оказывается там, где тот был перед ударом.
    fn land_pearl(&mut self, owner: Option<u64>, to: [f64; 3], service: &ChunkService) {
        let Some(id) = owner else {
            return;
        };
        let Some(player) = self.players.get(&id).filter(|p| p.vitals.alive() && !p.won) else {
            return;
        };
        let rotation = player.rotation;
        let left = player.position;
        // изредка на прежнем месте остается эндермит
        if self.random.next_float() < 0.05
            && self.shared.rules.on(Rule::SpawnMonsters)
            && let Some(kind) = self.shared.kinds.find("minecraft:endermite")
        {
            self.spawn_mob(kind, left, false);
        }
        self.wake(id, true, service);
        self.teleport(id, to, rotation);
        self.hurt(id, Cause::EnderPearl, 5.0, service);
        self.sound_at(to, "minecraft:entity.player.teleport", 1.0, 1.0, None);
    }

    /// Туманное зелье разбивается в облако.
    fn shatter_lingering(&mut self, shot: &Shot) {
        let Some(item) = &shot.item else {
            return;
        };
        let effects = self.potion_effects(item);
        let color = self.potion_color(item);
        let instant = effects.iter().any(|e| self.instant(e.effect));
        let event = if instant { INSTANT_SPLASH } else { SPLASH };
        self.send_near(
            shot.position,
            SEEN,
            &play::level_event(event, cell(shot.position), color),
        );
        if !effects.is_empty() {
            self.linger(shot.position, shot.owner, item);
        }
    }

    /// Разлет взрывного зелья: чем дальше, тем слабее (`onHitAsPotion`).
    fn splash(&mut self, shot: &Shot, direct: bool, service: &ChunkService) {
        let Some(item) = &shot.item else {
            return;
        };
        let effects = self.potion_effects(item);
        let color = self.potion_color(item);
        let instant = effects.iter().any(|e| self.instant(e.effect));
        let at = cell(shot.position);
        let event = if instant { INSTANT_SPLASH } else { SPLASH };
        self.send_near(shot.position, SEEN, &play::level_event(event, at, color));
        if effects.is_empty() {
            return;
        }
        let (min, max) = shot.bounds();
        let margin = if direct { 0.3 } else { 0.0 };
        // зазор между коробками склянки и цели
        let gap = |low: [f64; 3], high: [f64; 3]| {
            (0..3)
                .map(|a| {
                    (low[a] - margin - max[a])
                        .max(min[a] - high[a] - margin)
                        .max(0.0)
                })
                .map(|d| d * d)
                .sum::<f64>()
        };
        let mut struck = Vec::new();
        for (&id, p) in &self.players {
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            let away = gap([x - half, y, z - half], [x + half, y + height, z + half]);
            if p.vitals.alive() && p.game_mode != SPECTATOR && away < 16.0 {
                struck.push((Target::Player(id), 1.0 - away.sqrt() / 4.0));
            }
        }
        let low = min.map(|v| v - 8.0);
        let high = max.map(|v| v + 8.0);
        for id in self.mobs_around(low, high) {
            if let Some((low, high)) = self.mob_box(id) {
                let away = gap(low, high);
                if away < 16.0 {
                    struck.push((Target::Mob(id), 1.0 - away.sqrt() / 4.0));
                }
            }
        }
        let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        // дракон не берет эффектов, но мгновенный вред от игрока чувствует телом
        let harmed: Vec<(i32, f64)> = self
            .dragons
            .iter()
            .filter(|_| shooter.is_some())
            .filter_map(|(&id, dragon)| {
                let (low, high) = dragon.bounds();
                let away = gap(low, high);
                (away < 16.0).then(|| (id, 1.0 - away.sqrt() / 4.0))
            })
            .collect();
        for (dragon, scale) in harmed {
            for effect in &effects {
                if self.shared.effects.get(effect.effect).map(|e| e.work)
                    == Some(Work::InstantDamage)
                {
                    let amount = scale * f64::from(6 << effect.amplifier.min(20)) + 0.5;
                    let amount = amount as i32 as f32;
                    self.hurt_dragon(dragon, BODY, amount, Harm::Player, None);
                }
            }
        }
        for (target, scale) in struck {
            for effect in &effects {
                match target {
                    Target::Player(id) => self.splash_effect(id, effect.clone(), scale, service),
                    Target::Mob(id) => self.splash_mob(id, effect, scale, shooter, service),
                    Target::Crystal(_) | Target::Dragon(_) => {}
                }
            }
        }
    }

    /// Воткнувшиеся стрелы подбирает тот, кто подошел.
    fn pick_shots(&mut self) {
        let mut taken = Vec::new();
        for (&id, shot) in &self.shots {
            let waits = shot.stuck || shot.returning;
            if !shot.flies.arrow() || !waits || shot.shake > 0 || shot.pickup == NOBODY {
                continue;
            }
            let (low, high) = shot.bounds();
            let near = self.players.iter().find(|(_, p)| {
                let [x, y, z] = p.position;
                let (width, height) = p.size();
                let reach = width / 2.0 + 1.0;
                let min = [x - reach, y - 0.5, z - reach];
                let max = [x + reach, y + height + 0.5, z + reach];
                let present = !p.won && p.vitals.alive() && p.game_mode != SPECTATOR;
                present
                    && (shot.pickup == ANYONE || p.game_mode == CREATIVE)
                    // трезубец берет только хозяин
                    && (shot.flies != Flies::Trident
                        || shot.owner.is_none_or(|owner| owner == p.uuid))
                    && (0..3).all(|a| low[a] < max[a] && high[a] > min[a])
            });
            if let Some((&player, _)) = near {
                taken.push((id, player));
            }
        }
        for (id, player_id) in taken {
            let Some(shot) = self.shots.get(&id) else {
                continue;
            };
            let item = shot.item.clone();
            let anyone = shot.pickup == ANYONE;
            let Some(player) = self.players.get_mut(&player_id) else {
                continue;
            };
            let collector = player.entity_id;
            if anyone
                && let Some(item) = item
                && add_to_inventory(&self.shared.item_table, player, &item) > 0
                && !player.creative()
            {
                continue;
            }
            if let Some(shot) = self.shots.remove(&id) {
                let packet = play::take_item_entity(id, collector, 1);
                self.send_to_all(&shot.watchers, &packet);
                self.send_to_all(&shot.watchers, &play::remove_entities(&[id]));
                self.send_inventory(player_id);
            }
        }
    }

    /// Кто видит снаряды и что им слать.
    fn sync_shots(&mut self) {
        let ids: Vec<i32> = self.shots.keys().copied().collect();
        for id in ids {
            self.sync_shot(id);
        }
    }

    pub(super) fn sync_shot(&mut self, id: i32) {
        let limit = self.shared.config.view_distance.max(2);
        let Some(owner) = self.shots.get(&id).map(|s| s.owner) else {
            return;
        };
        let owner = self.owner_entity(owner).unwrap_or(0);
        let kind = self.shots.get(&id).map(|s| s.flies.name());
        let kind = kind.and_then(|n| self.shared.registries.id("entity_type", n).ok());
        // у стрелы с зельем клиент рисует пыль его цвета
        let color = self
            .shots
            .get(&id)
            .filter(|s| s.flies == Flies::Arrow)
            .and_then(|s| s.item.as_ref())
            .filter(|item| !self.potion_effects(item).is_empty())
            .map(|item| self.potion_color(item));
        let (Some(shot), Some(kind)) = (self.shots.get_mut(&id), kind) else {
            return;
        };
        let chunk = chunk_of(shot.position);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let range = 64.0_f64.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - shot.position[0];
                let dz = p.position[2] - shot.position[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        let interval = if shot.flies.arrow() { 20 } else { 10 };
        let turned = shot.stuck != shot.shown_stuck || shot.returning != shot.shown_returning;
        shot.shown_stuck = shot.stuck;
        shot.shown_returning = shot.returning;
        let flags = u8::from(shot.critical) | u8::from(shot.returning) << 1;
        let mut updates = Vec::new();
        if turned || !shot.stuck && (shot.returning || shot.age % interval == 0) {
            updates.push(play::entity_position_sync(
                id,
                shot.position,
                shot.velocity,
                (shot.yaw, shot.pitch),
                shot.stuck,
            ));
        }
        if turned && shot.flies.arrow() {
            updates.push(play::set_entity_data(
                id,
                &[
                    EntityData::ArrowFlags(flags),
                    EntityData::ArrowInGround(shot.stuck),
                ],
            ));
        }
        if shot.pierce != shot.shown_pierce {
            shot.shown_pierce = shot.pierce;
            updates.push(play::set_entity_data(
                id,
                &[EntityData::ArrowPierce(shot.pierce as u8)],
            ));
        }
        for viewer in shot.watchers.difference(&now) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::remove_entities(&[id]));
            }
        }
        for viewer in &now {
            let Some(other) = self.players.get(viewer) else {
                continue;
            };
            if shot.watchers.contains(viewer) {
                for packet in &updates {
                    other.out.packet(packet.clone());
                }
                continue;
            }
            other.out.packet(play::bundle_delimiter());
            other.out.packet(play::add_entity(&play::AddEntity {
                entity_id: id,
                uuid: shot.uuid,
                kind,
                position: shot.position,
                velocity: shot.velocity,
                pitch: super::entities::angle(shot.pitch),
                yaw: super::entities::angle(shot.yaw),
                head_yaw: 0,
                data: owner,
            }));
            let mut data = Vec::new();
            if shot.dangerous {
                data.push(EntityData::Dangerous(true));
            }
            if shot.flies.arrow() {
                if flags != 0 {
                    data.push(EntityData::ArrowFlags(flags));
                }
                if shot.loyalty > 0 {
                    data.push(EntityData::TridentLoyalty(shot.loyalty));
                }
                if shot.foil {
                    data.push(EntityData::TridentFoil(true));
                }
                if shot.pierce > 0 {
                    data.push(EntityData::ArrowPierce(shot.pierce as u8));
                }
                if shot.stuck {
                    data.push(EntityData::ArrowInGround(true));
                }
                if let Some(color) = color {
                    data.push(EntityData::ArrowColor(color));
                }
            } else if let Some(item) = &shot.item {
                data.push(EntityData::Item(item.wire()));
            }
            if !data.is_empty() {
                other.out.packet(play::set_entity_data(id, &data));
            }
            other.out.packet(play::bundle_delimiter());
        }
        shot.watchers = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_enters_a_box_at_the_near_side() {
        let (min, max) = ([1.0, 0.0, 0.0], [2.0, 1.0, 1.0]);
        let from = [0.0, 0.5, 0.5];
        assert_eq!(enters(from, [4.0, 0.5, 0.5], min, max), Some(0.25));
        assert_eq!(enters(from, [0.5, 0.5, 0.5], min, max), None);
        assert_eq!(
            enters([1.5, 0.5, 0.5], [3.0, 0.5, 0.5], min, max),
            Some(0.0)
        );
        assert_eq!(enters(from, [4.0, 5.0, 0.5], min, max), None);
    }

    #[test]
    fn rotation_turns_the_short_way() {
        assert!((turn(170.0, -170.0) - (-186.0)).abs() < 1.0e-4);
        assert!((turn(0.0, 90.0) - 18.0).abs() < 1.0e-4);
    }
}
