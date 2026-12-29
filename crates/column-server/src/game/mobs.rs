//! Существа в мире: кто их видит, движение по правилам `LivingEntity.travel`, повадки, урон,
//! смерть и добыча. Повадки и поиск пути здесь свои и с ванилью побитово не сверяются.

pub(super) mod bees;
mod crowd;
mod cubes;
mod ender;
mod golem;
mod husbandry;
mod nature;
pub(super) mod pack;
pub(in crate::game) mod leash;
mod mount;
mod nether;
mod piglin;
pub(in crate::game) mod raid;
pub(in crate::game) mod trader;
mod undead;
mod patrol;
mod pests;
mod ranged;
pub(crate) mod swim;
mod tame;
mod villager;
mod witch;
mod wither;

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play::{self, EntityData};
use column_protocol::text::Text;
use column_worldgen::blocks::StateId;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use crate::advancements::{Event, Subject};
use super::actions;
use super::boats::is_boat;
use super::clouds::CLOUD;
use super::dragon::DRAGON;
use super::drops::normalize;
use super::entities::{angle, delta};
use super::grid::{Grid, Placed};
use super::health::{Attacker, Cause, after_armor};
use super::stored::{self, Common};
use super::survival::{ADVENTURE, SPECTATOR, SURVIVAL};
use super::tnt::{Body, Boom, Target};
use super::{Game, chunk_of, ticking};
use crate::Shared;
use crate::effects::{Instance, Work};
use crate::furnace::Cooker;
use crate::items::Stack;
use crate::loot::Slain;
use crate::mobs::{Kind, Temper};
use crate::placement::Pos;
use crate::rules::Rule;
use column_worldgen::data::full_id;

const GRAVITY: f64 = 0.08;
const JUMP: f64 = 0.42;
/// Тиков неуязвимости после удара: вторую половину проходит только превышение.
const INVULNERABLE: i32 = 20;
/// Столько длится падение убитого, потом он пропадает.
const DYING: i32 = 20;
/// Дальше этого от всех игроков монстр пропадает сразу.
const FAR: f64 = 128.0;
/// Дальше этого монстр со временем пропадает.
const NEAR: f64 = 32.0;
/// Расстояние, на котором крипер начинает взводиться и на котором остывает.
/// Откуда стрелок бьет из лука.
const SHOT_RANGE: f64 = 15.0;
const SWELL_FROM: f64 = 3.0;
const SWELL_UNTIL: f64 = 7.0;
const FUSE: i32 = 30;
/// Насколько коробка бьющего шире своей (`DEFAULT_ATTACK_REACH`).
const MELEE: f64 = 0.828;
/// Пауза между ударами.
const COOLDOWN: i32 = 20;
/// Опыт остается, если игрок бил не раньше стольких тиков назад.
pub(super) const CREDIT: i64 = 100;
/// Сколько клеток просматривает поиск пути.
const EXPLORED: usize = 256;
/// `SoundSource.HOSTILE` и `NEUTRAL`.
const HOSTILE_SOUNDS: i32 = 5;
const NEUTRAL_SOUNDS: i32 = 6;
/// Цвета шерсти в порядке номеров.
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
/// Поля записи, которые сервер пишет сам; остальные берутся из прочитанного как есть.
const OWN: [&str; 23] = [
    "CustomName",
    "leash",
    "Health",
    "Tags",
    "Color",
    "PersistenceRequired",
    "Age",
    "InLove",
    "Sheared",
    "sheared",
    "PlayerCreated",
    "Pumpkin",
    "Invul",
    "powered",
    "Tame",
    "Temper",
    "equipment",
    "PatrolLeader",
    "InWaterTime",
    "DrownedConversionTime",
    "TimeInOverworld",
    "Size",
    "wasOnGround",
];

/// Что существо решило делать в этот тик.
#[derive(Default)]
struct Wish {
    /// Скорость вперед; ноль значит стоять.
    speed: f64,
    jump: bool,
    /// Шаг боком: доли скорости вперед и в сторону вместо ходьбы прямо.
    strafe: Option<(f64, f64)>,
}

/// Ячейка седла в пакете экипировки.
/// Ячейка шлема в `set_equipment`.
const HEAD_SLOT: u8 = 5;
const BODY_SLOT: u8 = 6;
const SADDLE_SLOT: u8 = 7;

#[derive(Default)]
struct Brain {
    /// Фантом: где кружил без цели, когда пикировать и где он на круге.
    anchor: Option<[f64; 3]>,
    swoop_in: i32,
    diving: bool,
    orbit: f64,
    /// Зомби: с какой вероятностью раненый позовет подмогу, выбирается при первом ударе.
    backup: Option<f32>,
    /// Чешуйница: сколько до того, как разбудить соседей.
    rally: i32,
    /// Фугу: насколько надут и отсчеты до следующей ступени.
    puff: u8,
    inflate: i32,
    deflate: i32,
    /// Шалкер: насколько открыт. Страж: сколько целится и кому показан луч.
    peek: u8,
    beam: i32,
    lit_on: i32,
    /// Разбойник: куда идти без цели, и такт заклинаний.
    march: Option<[f64; 3]>,
    cast: i32,
    /// Пиглин: сколько еще разглядывает слиток, за каким идет и обижен ли.
    admire: i32,
    coveting: Option<[f64; 3]>,
    grudge: bool,
    /// Водный: куда плывет и сколько тиков без воды.
    course: Option<[f64; 3]>,
    dry: i32,
    /// Клетки пути, ближайшая последней.
    path: Vec<Pos>,
    /// Множитель скорости на этом пути.
    pace: f64,
    target: Option<u64>,
    panic: i32,
    /// Откуда убегать.
    scare: [f64; 3],
    watching: Option<u64>,
    watch: i32,
    cooldown: i32,
    swell: i32,
    repath: i32,
    ambient: i32,
    /// Сколько тиков подряд цель видна, а если не видна, то со знаком минус.
    seen: i32,
    /// Куда тянет поводок и под какую клетку проложен путь.
    heel: Option<[f64; 3]>,
    trail: Option<Pos>,
    /// Существо, на которое бросается волк или кошка, идет ли он за хозяином и сколько еще
    /// бежит от того, кого боится.
    quarry: Option<i32>,
    following: bool,
    fleeing: i32,
    /// Сколько тиков натянут лук.
    draw: Option<i32>,
    reload: i32,
    /// Сколько тиков топчется на дистанции выстрела и в какую сторону.
    strafe: Option<i32>,
    clockwise: bool,
    backwards: bool,
    /// Прыгун: куда смотрит, когда сменит направление и сколько еще сидит.
    heading: f32,
    turning: i32,
    crouch: i32,
    airborne: bool,
    /// Шаг очереди всполоха и заряд гаста; сколько тиков цель не видна.
    volley: i32,
    unseen: i32,
    /// На сколько выше своих глаз всполох терпит цель и когда передумает.
    hover: f64,
    hover_in: i32,
    /// Куда плывет гаст и когда толкнется снова.
    goal: Option<[f64; 3]>,
    drifting: i32,
    /// Эндермен: сколько еще злится и с какого тика, кто смотрит и сколько ему осталось,
    /// смотрели ли в глаза, сколько тиков цель далеко.
    anger: i32,
    since: i32,
    pending: Option<(u64, i32)>,
    stared: bool,
    away: i32,
    /// Ведьма: что пьет и сколько осталось, действие выпитого.
    drinking: Option<(witch::Brew, i32)>,
    hasted: i32,
    fireproof: i32,
}

/// Что о существе уже разослано.
struct Sent {
    position: [f64; 3],
    yaw: u8,
    pitch: u8,
    head: u8,
    on_ground: bool,
    since_sync: i32,
    fire: bool,
    swelling: bool,
    health: f32,
    aiming: bool,
    drawing: bool,
    baby: bool,
    saddled: bool,
    body: Option<Stack>,
    chested: bool,
    tamed: bool,
    ridden: Option<u64>,
    peek: u8,
    beam: i32,
    converting: bool,
    charged: bool,
    wool: u8,
    shorn: bool,
    golem: u8,
    size: u8,
    /// Гаст с раскрытой пастью или разгоревшийся всполох.
    lit: bool,
    /// Эндермен с целью, под взглядом и с блоком; пьющая ведьма.
    creepy: bool,
    stared: bool,
    carried: Option<StateId>,
    drinking: bool,
    name: Option<Tag>,
    link: i32,
    /// Поле прирученного, хозяин, ошейник и злой ли вид у дикого волка.
    pet: u8,
    owner: Option<u128>,
    collar: u8,
    angry: bool,
    /// Ремесло со ступенью и мотает ли житель головой.
    trade: Option<(String, i32)>,
    unhappy: bool,
    curing: bool,
    puff: u8,
}

pub(super) struct Mob {
    pub kind: usize,
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    /// Насколько сдвинулся за последний тик.
    pub(super) stride: [f64; 3],
    yaw: f32,
    head: f32,
    pitch: f32,
    on_ground: bool,
    pub health: f32,
    shield: i32,
    last_hurt: f32,
    death: i32,
    fire: i32,
    fall: f64,
    age: i32,
    brain: Brain,
    sent: Sent,
    pub(super) watchers: BTreeSet<u64>,
    /// Игрок, что бил последним, и когда.
    hit_by: Option<(u64, i64)>,
    /// Не пропадает вдали от игроков.
    persistent: bool,
    /// `NoAI`: стоит на месте, где поставили, и ни на что не откликается.
    inert: bool,
    color: u8,
    /// Отрицательный у детеныша, положительный у только что принесшего потомство.
    growth: i32,
    /// Сколько тиков еще ищет пару.
    love: i32,
    /// Кто накормил перед поиском пары.
    fed_by: Option<u64>,
    courting: i32,
    sheared: bool,
    /// Крипер после удара молнии.
    /// Сколько тиков глаза под водой и сколько осталось превращаться.
    soaked_for: i32,
    converting: i32,
    /// Седло, приручена ли лошадь и ее норов, кто в седле.
    saddled: bool,
    /// Конская броня или ковер ламы.
    body: Option<Stack>,
    /// Ячейки сундука ослика, мула или ламы.
    chest: Option<Vec<Option<Stack>>>,
    /// Сила ламы: столбцы ее сундука.
    strength: u8,
    tamed: bool,
    temper: i32,
    pub(super) rider: Option<u64>,
    /// Сколько тиков еще длится рывок за приманкой.
    boost: i32,
    charged: bool,
    /// Железный голем, сложенный игроком.
    built: bool,
    /// Капитан дозора: носит зловещее знамя и оставляет бутыль.
    captain: bool,
    wither: Option<Box<wither::Wither>>,
    /// Размер слизня или магмового куба, у прочих единица.
    size: u8,
    /// Блок в руках эндермена.
    carried: Option<StateId>,
    /// Метки `/tag`.
    pub(super) tags: BTreeSet<String>,
    record: Vec<(String, Tag)>,
    bee: Option<Box<bees::Bee>>,
    gait: Option<pack::Gait>,
    /// Имя с бирки или из `summon`.
    name: Option<Tag>,
    leash: Option<leash::Leash>,
    pet: tame::Pet,
    /// Окрас животного из реестра вариантов.
    variant: Option<String>,
    villager: Option<Box<villager::Villager>>,
    /// Лодка, в которой сидит.
    pub(super) riding: Option<i32>,
    /// Только что высаженный не садится обратно столько тиков.
    pub(super) boarding: i32,
    /// Пришел набегом.
    raider: bool,
    /// Зомби-житель: кем был, сколько тиков лечиться и еще слаб.
    former: Option<Box<villager::Villager>>,
    curing: i32,
    weakened: i32,
}

impl Mob {
    /// Пускает ли такого портал: всадников и боссов нет.
    pub(super) fn travels(&self) -> bool {
        self.riding.is_none() && self.wither.is_none() && self.health > 0.0
    }
}

impl Placed for Mob {
    fn position(&self) -> [f64; 3] {
        self.position
    }
}

pub(super) type Mobs = Grid<Mob>;

/// Что достижениям известно о существе.
pub(super) struct Seen {
    kind: String,
    variant: Option<String>,
    baby: bool,
}

impl Seen {
    pub(super) fn subject(&self) -> Subject<'_> {
        Subject {
            kind: &self.kind,
            variant: self.variant.as_deref(),
            baby: self.baby,
            distance: 0.0,
            dimension: "",
        }
    }
}

fn squared(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

fn cell(position: [f64; 3]) -> Pos {
    let [x, y, z] = position.map(|v| v.floor() as i32);
    (x, y, z)
}

/// С кем связано существо (`execute on`): хозяин и держащий поводок по UUID, остальные по номеру
/// игрока.
pub(super) struct Kin {
    pub owner: Option<u128>,
    pub leasher: Option<u128>,
    pub target: Option<u64>,
    pub attacker: Option<u64>,
}

/// Поворот в сторону `goal` не больше чем на `step` градусов.
fn turn(from: f32, goal: f32, step: f32) -> f32 {
    let difference = (goal - from + 180.0).rem_euclid(360.0) - 180.0;
    from + difference.clamp(-step, step)
}

/// Куда смотреть из `from`, чтобы видеть `to`: поворот и наклон.
fn facing(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let [dx, dy, dz]: [f64; 3] = std::array::from_fn(|i| to[i] - from[i]);
    let yaw = dz.atan2(dx).to_degrees() as f32 - 90.0;
    let pitch = -dy.atan2(dx.hypot(dz)).to_degrees() as f32;
    (yaw, pitch)
}

impl Mob {
    /// Что таблица добычи спрашивает про убитое существо.
    pub(super) fn slain(
        &self,
        kind: &Kind,
        by_player: bool,
        enchantments: Vec<(String, i32)>,
    ) -> Slain {
        Slain {
            on_fire: self.fire > 0,
            by_player,
            enchantments,
            color: (kind.name == "minecraft:sheep").then(|| COLORS[usize::from(self.color)]),
            sheared: self.sheared,
            size: i32::from(self.size),
        }
    }

    pub(super) fn on_ground(&self) -> bool {
        self.on_ground
    }

    pub(super) fn uuid(&self) -> u128 {
        self.uuid
    }

    /// Поворот тела и наклон головы.
    pub(super) fn rotation(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }

    pub(super) fn set_rotation(&mut self, (yaw, pitch): (f32, f32)) {
        (self.yaw, self.head, self.pitch) = (yaw, yaw, pitch);
    }

    /// Имя для сообщений и селекторов: с бирки, иначе вида.
    fn title(&self, kind: &Kind) -> Text {
        self.name.clone().map_or_else(|| kind.title(), Text::raw)
    }

    fn new(kind: usize, look: &Kind, uuid: u128, position: [f64; 3], yaw: f32) -> Self {
        Self {
            kind,
            uuid,
            position,
            velocity: [0.0; 3],
            stride: [0.0; 3],
            yaw,
            head: yaw,
            pitch: 0.0,
            on_ground: false,
            health: look.health,
            shield: 0,
            last_hurt: 0.0,
            death: 0,
            fire: 0,
            fall: 0.0,
            age: 0,
            brain: Brain::default(),
            sent: Sent {
                position,
                yaw: angle(yaw),
                pitch: 0,
                head: angle(yaw),
                on_ground: false,
                since_sync: 0,
                fire: false,
                swelling: false,
                health: look.health,
                aiming: false,
                drawing: false,
                baby: false,
                charged: false,
                converting: false,
                saddled: false,
                body: None,
                chested: false,
                tamed: false,
                ridden: None,
                peek: 0,
                beam: 0,
                golem: golem::plain_flags(look),
                wool: 0,
                shorn: false,
                size: 1,
                lit: false,
                creepy: false,
                stared: false,
                carried: None,
                drinking: false,
                name: None,
                link: 0,
                pet: 0,
                owner: None,
                collar: tame::RED,
                angry: false,
                trade: None,
                unhappy: false,
                curing: false,
                puff: 0,
            },
            watchers: BTreeSet::new(),
            hit_by: None,
            persistent: false,
            inert: false,
            color: 0,
            growth: 0,
            love: 0,
            fed_by: None,
            courting: 0,
            saddled: false,
            body: None,
            chest: None,
            strength: pack::strength(uuid),
            tamed: false,
            temper: 0,
            rider: None,
            boost: 0,
            raider: false,
            former: None,
            curing: 0,
            weakened: 0,
            sheared: false,
            soaked_for: 0,
            converting: 0,
            charged: false,
            built: false,
            captain: false,
            wither: (look.name == wither::WITHER).then(Box::default),
            size: 1,
            carried: None,
            tags: BTreeSet::new(),
            record: Vec::new(),
            bee: (look.name == bees::BEE).then(Box::default),
            gait: None,
            name: None,
            leash: None,
            pet: tame::Pet::default(),
            variant: None,
            villager: None,
            riding: None,
            boarding: 0,
        }
    }

    /// Не пропадает вдали и не занимает место в пределах появления.
    /// Переносит сидящего на его место; голова и тело не отворачиваются от лодки дальше 105
    /// градусов.
    /// Толчок в сторону.
    pub(super) fn shove(&mut self, x: f64, z: f64) {
        self.velocity[0] += x;
        self.velocity[2] += z;
    }

    pub(super) fn seat_at(&mut self, position: [f64; 3], boat_yaw: f32) {
        self.position = position;
        let off = actions::wrap_degrees(self.yaw - boat_yaw).clamp(-105.0, 105.0);
        self.yaw = boat_yaw + off;
        self.head = self.yaw;
    }

    pub(super) fn yaw(&self) -> f32 {
        self.yaw
    }

    pub(super) fn persistent(&self) -> bool {
        self.persistent
    }

    pub(super) fn alive(&self) -> bool {
        self.health > 0.0
    }

    pub(super) fn ignite(&mut self, ticks: i32) {
        self.fire = self.fire.max(ticks);
    }

    pub(super) fn charge(&mut self) {
        self.charged = true;
    }

    /// Сила взрыва шаров гаста: `ExplosionPower` из записи.
    fn blast(&self) -> u8 {
        let written = self.record.iter().find(|f| f.0 == "ExplosionPower");
        let power = written.and_then(|f| f.1.as_int()).unwrap_or(1);
        power.clamp(0, 127) as u8
    }

    /// Нижний и верхний углы коробки.
    pub(super) fn bounds(&self, kind: &Kind) -> ([f64; 3], [f64; 3]) {
        let [x, y, z] = self.position;
        let (width, height) = self.dimensions(kind);
        let half = width / 2.0;
        ([x - half, y, z - half], [x + half, y + height, z + half])
    }

    /// Ширина и высота этого существа.
    pub(super) fn dimensions(&self, kind: &Kind) -> (f64, f64) {
        (kind.width * self.scale(), kind.height * self.scale())
    }

    /// Детеныш вдвое меньше, а куб растет вместе с размером.
    fn scale(&self) -> f64 {
        if self.growth < 0 {
            0.5
        } else {
            f64::from(self.size)
        }
    }

    pub(super) fn eyes(&self, kind: &Kind) -> [f64; 3] {
        let [x, y, z] = self.position;
        [x, y + kind.eye * self.scale(), z]
    }

    /// Запись в файле сущностей: свои поля поверх прочитанных.
    pub(super) fn save(&self, kind: &Kind, shared: &Shared, dimension: &str) -> Tag {
        let blocks = &shared.world.blocks;
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: self.on_ground,
        };
        let mut own = vec![
            ("Health", Tag::Float(self.health)),
            ("PersistenceRequired", Tag::Byte(i8::from(self.persistent))),
        ];
        if !self.tags.is_empty() {
            own.push(("Tags", stored::tag_list(&self.tags)));
        }
        if let Some(name) = &self.name {
            own.push(("CustomName", name.clone()));
        }
        if tame::tameable(kind) {
            self.pet.write(&mut own);
        }
        if let Some(bee) = &self.bee {
            bee.save(&mut own);
        }
        if let Some(gait) = &self.gait {
            own.push(("attributes", gait.save()));
        }
        if let Some(variant) = &self.variant {
            own.push(("variant", Tag::String(variant.clone())));
        }
        if let Some(villager) = &self.villager {
            villager.write(&shared.item_table, dimension, &mut own);
        }
        if kind.name == undead::ZOMBIE_VILLAGER {
            if let Some(former) = &self.former {
                former.write(&shared.item_table, dimension, &mut own);
            }
            let curing = if self.curing > 0 { self.curing } else { -1 };
            own.push(("ConversionTime", Tag::Int(curing)));
            if self.weakened > 0 {
                let weakness = Tag::Compound(vec![
                    ("id".into(), Tag::String("minecraft:weakness".into())),
                    ("duration".into(), Tag::Int(self.weakened)),
                ]);
                own.push(("active_effects", Tag::List(vec![weakness])));
            }
        }
        if kind.name == pests::BOGGED {
            own.push(("sheared", Tag::Byte(i8::from(self.sheared))));
        }
        if kind.name == "minecraft:sheep" {
            own.push(("Color", Tag::Byte(self.color as i8)));
            own.push(("Sheared", Tag::Byte(i8::from(self.sheared))));
        }
        if kind.name == pests::ENDERMITE {
            own.push(("Lifetime", Tag::Int(self.age)));
        }
        if kind.name == golem::IRON {
            own.push(("PlayerCreated", Tag::Byte(i8::from(self.built))));
        }
        if self.captain {
            own.push(("PatrolLeader", Tag::Byte(1)));
        }
        if let Some(wither) = &self.wither {
            own.push(("Invul", Tag::Int(wither.charge)));
        }
        if kind.name == golem::SNOW {
            own.push(("Pumpkin", Tag::Byte(i8::from(!self.sheared))));
        }
        if mount::horse(kind) {
            own.push(("Tame", Tag::Byte(i8::from(self.tamed))));
            own.push(("Temper", Tag::Int(self.temper)));
        }
        self.save_pack(kind, shared, &mut own);
        if nature::soaks(kind) {
            let soaked = if self.soaked_for > 0 { self.soaked_for } else { -1 };
            let turning = if self.converting > 0 { self.converting } else { -1 };
            own.push(("InWaterTime", Tag::Int(soaked)));
            own.push(("DrownedConversionTime", Tag::Int(turning)));
        }
        if piglin::homesick(kind) {
            own.push(("TimeInOverworld", Tag::Int(self.converting)));
        }
        if kind.cube() {
            own.push(("Size", Tag::Int(i32::from(self.size) - 1)));
            own.push(("wasOnGround", Tag::Byte(i8::from(self.on_ground))));
        }
        if let Some(state) = self.carried {
            let name = Tag::String(blocks.reg.name(state).to_string());
            own.push((
                "carriedBlockState",
                Tag::Compound(vec![("Name".into(), name)]),
            ));
        }
        if !kind.monster {
            own.push(("Age", Tag::Int(self.growth)));
            own.push(("InLove", Tag::Int(self.love)));
        }
        let holder = self.leash.map(leash::write);
        let mut tag = common.write(&kind.name, own);
        if let Tag::Compound(fields) = &mut tag {
            if let Some(holder) = holder {
                fields.push(("leash".into(), holder));
            }
            for (name, value) in fields.iter_mut() {
                match name.as_str() {
                    "Rotation" => {
                        *value = Tag::List(vec![Tag::Float(self.yaw), Tag::Float(self.pitch)]);
                    }
                    "Fire" => *value = Tag::Short(self.fire as i16),
                    "fall_distance" => *value = Tag::Double(self.fall),
                    _ => {}
                }
            }
            fields.extend(self.record.iter().cloned());
        }
        tag
    }

    /// Запись из файла; `kind` уже найден по ее `id`.
    pub(super) fn load(record: &Tag, kind: usize, look: &Kind, shared: &Shared) -> Option<Self> {
        let blocks = &shared.world.blocks;
        let common = Common::read(record)?;
        let yaw = match record.get("Rotation").and_then(Tag::as_list) {
            Some([Tag::Float(yaw), _]) if yaw.is_finite() => *yaw,
            _ => 0.0,
        };
        let mut mob = Self::new(kind, look, common.uuid, common.position, yaw);
        mob.velocity = common.velocity;
        mob.on_ground = common.on_ground;
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        if look.cube() {
            mob.resize(number("Size").unwrap_or(0).saturating_add(1), look);
        }
        if let Some(Tag::Float(health)) = record.get("Health") {
            mob.health = *health;
        }
        mob.fire = number("Fire").unwrap_or(0).max(0);
        mob.persistent = number("PersistenceRequired") == Some(1);
        mob.inert = number("NoAI") == Some(1);
        mob.color = number("Color").unwrap_or(0).clamp(0, 15) as u8;
        mob.growth = number("Age").unwrap_or(0);
        // детеныш из набора спавнера не растет
        if number("IsBaby") == Some(1) {
            mob.growth = i32::MIN / 2;
        }
        mob.love = number("InLove").unwrap_or(0).max(0);
        mob.captain = number("PatrolLeader") == Some(1);
        mob.sheared = number("Sheared") == Some(1)
            || number("sheared") == Some(1)
            || number("Pumpkin") == Some(0);
        mob.built = number("PlayerCreated") == Some(1);
        if let Some(wither) = &mut mob.wither {
            wither.charge = number("Invul").unwrap_or(0).max(0);
        }
        mob.charged = number("powered") == Some(1);
        mob.tamed = number("Tame") == Some(1);
        mob.temper = number("Temper").unwrap_or(0).clamp(0, 100);
        mob.load_pack(record, look, shared);
        mob.soaked_for = number("InWaterTime").unwrap_or(0).max(0);
        let turning = number("DrownedConversionTime").or_else(|| number("TimeInOverworld"));
        mob.converting = turning.unwrap_or(0).max(0);
        if look.name == undead::ZOMBIE_VILLAGER {
            mob.curing = number("ConversionTime").unwrap_or(0).max(0);
            let effects = record.get("active_effects").and_then(Tag::as_list);
            mob.weakened = effects
                .unwrap_or_default()
                .iter()
                .find(|e| e.get("id").and_then(Tag::as_str) == Some("minecraft:weakness"))
                .and_then(|e| e.get("duration")?.as_int())
                .unwrap_or(0);
        }
        mob.tags = stored::read_tags(record);
        mob.name = record.get("CustomName").cloned();
        mob.leash = record.get("leash").and_then(leash::read);
        let carried = record
            .get("carriedBlockState")
            .and_then(ender::carried_name);
        mob.carried = carried.and_then(|name| blocks.reg.default_state(name));
        mob.persistent |= mob.carried.is_some();
        mob.record = Common::foreign(record, &OWN);
        if mount::horse(look) || pack::llama(look) {
            mob.gait = pack::Gait::load(record);
            if mob.gait.is_some() {
                mob.record.retain(|f| f.0 != "attributes");
            }
        }
        if mob.bee.is_some() {
            mob.bee = Some(Box::new(bees::Bee::load(record)));
            bees::Bee::claim(&mut mob.record);
        }
        if look.name == pests::ENDERMITE {
            mob.age = number("Lifetime").unwrap_or(0);
            mob.record.retain(|f| f.0 != "Lifetime");
        }
        // эти поля сервер пишет только за видами, которые их понимает
        if tame::tameable(look) {
            mob.pet = tame::Pet::read(record);
            let pets = ["Owner", "Sitting", "CollarColor"];
            mob.record.retain(|f| !pets.contains(&f.0.as_str()));
        }
        if let Some(variant) = record.get("variant").and_then(Tag::as_str) {
            mob.variant = Some(variant.to_string());
            mob.record.retain(|f| f.0 != "variant");
        }
        if look.name == undead::ZOMBIE_VILLAGER {
            if record.get("VillagerData").is_some() {
                let former = villager::Villager::read(&shared.item_table, record);
                mob.former = Some(Box::new(former));
            }
            mob.record.retain(|f| {
                !villager::FIELDS.contains(&f.0.as_str())
                    && f.0 != "ConversionTime"
                    && f.0 != "active_effects"
            });
        }
        if look.name == villager::VILLAGER || look.name == villager::TRADER {
            let mut found = villager::Villager::read(&shared.item_table, record);
            if look.name == villager::TRADER {
                found.profession = villager::Villager::wanderer().profession;
            }
            mob.persistent |= found.xp > 0 || found.profession != "none";
            mob.villager = Some(Box::new(found));
            mob.record
                .retain(|f| !villager::FIELDS.contains(&f.0.as_str()));
        }
        Some(mob)
    }
}

/// Что о существе знает команда.
pub(super) struct View {
    pub kind: usize,
    pub uuid: u128,
    pub position: [f64; 3],
    pub rotation: (f32, f32),
    pub alive: bool,
    pub tags: BTreeSet<String>,
    /// Имя с бирки.
    pub name: Option<Tag>,
}

/// Кто бьет существо.
#[derive(Clone, Copy)]
pub(super) struct Blow {
    pub player: Option<u64>,
    /// Откуда удар: от этой точки отбрасывает и отсюда убегают.
    pub from: Option<[f64; 3]>,
    /// Тип урона, если это не рука игрока и не среда.
    pub kind: Option<&'static str>,
}

impl Game<'_> {
    /// Новое существо вида `kind`. `persistent` значит, что вдали оно не пропадет.
    /// Сложенный игроком голем (железный на своих не нападает) или иссушитель: тот встает с
    /// третью здоровья и копит силы.
    pub(super) fn spawn_built(&mut self, kind: usize, position: [f64; 3], yaw: f32) -> i32 {
        let id = self.spawn_mob(kind, position, true);
        let health = self.shared.kinds.get(kind).health;
        if let Some(mut mob) = self.mobs.remove(&id) {
            mob.built = self.shared.kinds.get(kind).name == golem::IRON;
            mob.set_rotation((yaw, 0.0));
            if let Some(wither) = &mut mob.wither {
                wither.gather();
                mob.health = health / 3.0;
            }
            self.mobs.insert(id, mob);
        }
        id
    }

    pub(super) fn spawn_mob(&mut self, kind: usize, position: [f64; 3], persistent: bool) -> i32 {
        let shared = self.shared;
        let look = shared.kinds.get(kind);
        let uuid = self.new_uuid();
        let yaw = self.random.next_float() * 360.0 - 180.0;
        let mut mob = Mob::new(kind, look, uuid, position, yaw);
        mob.persistent = persistent;
        mob.gait = pack::Gait::roll(&look.name, &mut self.random);
        if let Some(gait) = mob.gait {
            mob.health = gait.health;
        }
        if look.cube() {
            let size = self.spawn_size();
            mob.resize(size, look);
        }
        if look.name == "minecraft:sheep" {
            // `Sheep.getRandomSheepColor` для умеренных краев
            let roll = self.random.next_int_bounded(1000);
            mob.color = match roll {
                0..50 => 15,
                50..100 => 7,
                100..150 => 8,
                150..180 => 12,
                180..182 => 6,
                _ => 0,
            };
        }
        mob.variant = self.pick_variant(&look.name, position);
        if look.name == villager::VILLAGER {
            let biome = self.biome_at(cell(position));
            mob.villager = Some(Box::new(villager::Villager::native_to(biome)));
        }
        if look.name == villager::TRADER {
            mob.villager = Some(Box::new(villager::Villager::wanderer()));
        }
        let id = shared.entity_id();
        self.mobs.insert(id, mob);
        id
    }

    /// Окрас для места появления.
    fn pick_variant(&mut self, kind: &str, position: [f64; 3]) -> Option<String> {
        let shared = self.shared;
        let biome = self.biome_at(cell(position));
        let registries = &shared.registries;
        let here = registries.id("worldgen/biome", &full_id(biome)).ok();
        let tagged = |tag: &str| {
            let list = registries.tag("worldgen/biome", tag);
            here.is_some_and(|here| list.is_some_and(|list| list.contains(&here)))
        };
        // яркость луны по ее фазе: полнолуние раз в восемь суток
        const MOON: [f64; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];
        let moon = MOON[(self.day_time().div_euclid(24_000).rem_euclid(8)) as usize];
        let found = shared.kinds.variants.matching(kind, biome, tagged, moon);
        if found.is_empty() {
            return None;
        }
        let at = self.random.next_int_bounded(found.len() as i32);
        Some(found[at as usize].to_string())
    }

    /// Существа для селекторов команд.
    pub(super) fn mob_views(&self) -> impl Iterator<Item = (i32, View)> {
        self.mobs.iter().map(|(&id, mob)| {
            let view = View {
                kind: mob.kind,
                uuid: mob.uuid,
                position: mob.position,
                rotation: (mob.yaw, mob.pitch),
                alive: mob.alive(),
                tags: mob.tags.clone(),
                name: mob.name.clone(),
            };
            (id, view)
        })
    }

    /// `/kill`: смерть мимо брони и окна неуязвимости.
    pub(super) fn kill_mob(&mut self, id: i32, service: &ChunkService) {
        let Some(mut mob) = self.mobs.remove(&id) else {
            return;
        };
        let blow = Blow {
            player: None,
            from: None,
            kind: None,
        };
        self.harm_mob(id, &mut mob, f32::MAX, blow, false, service);
        self.mobs.insert(id, mob);
    }

    /// Забирает существо из измерения, убирая его у зрителей.
    pub(super) fn take_mob(&mut self, id: i32) -> Option<Mob> {
        let mut mob = self.mobs.remove(&id)?;
        self.send_to_all(&mob.watchers, &play::remove_entities(&[id]));
        if mob.wither.is_some() {
            self.send_to_all(&mob.watchers, &play::boss_remove(mob.uuid));
        }
        mob.watchers.clear();
        mob.brain = Brain::default();
        Some(mob)
    }

    /// `Entity.load` поверх живого существа (`/data ... entity`): номер, UUID и место в лодке
    /// остаются, клиенты видят его заново.
    pub(super) fn reload_mob(&mut self, id: i32, record: &Tag) -> bool {
        let shared = self.shared;
        let Some(old) = self.mobs.get(&id) else {
            return false;
        };
        let look = shared.kinds.get(old.kind);
        let Some(mut mob) = Mob::load(record, old.kind, look, shared) else {
            return false;
        };
        (mob.uuid, mob.riding, mob.boarding) = (old.uuid, old.riding, old.boarding);
        if let Some([_, Tag::Float(pitch)]) = record.get("Rotation").and_then(Tag::as_list) {
            mob.pitch = *pitch;
        }
        self.take_mob(id);
        self.mobs.insert(id, mob);
        true
    }

    pub(super) fn kin(&self, id: i32) -> Option<Kin> {
        let mob = self.mobs.get(&id)?;
        let leasher = mob.leash.and_then(|leash| match leash.holder {
            leash::Holder::Player(uuid) | leash::Holder::Saved(uuid) => Some(uuid),
            leash::Holder::Mob(_, uuid) => Some(uuid),
            leash::Holder::Knot(_) => None,
        });
        Some(Kin {
            owner: mob.pet.owner,
            leasher,
            target: mob.brain.target,
            attacker: mob.hit_by.map(|(player, _)| player),
        })
    }

    pub(super) fn put_mob(&mut self, id: i32, mut mob: Mob, at: [f64; 3], rotation: (f32, f32)) {
        mob.position = at;
        mob.velocity = [0.0; 3];
        (mob.yaw, mob.head, mob.pitch) = (rotation.0, rotation.0, rotation.1);
        mob.fall = 0.0;
        self.mobs.insert(id, mob);
    }

    /// `convertTo`: на месте прежнего появляется существо вида `into`; вдали оно не пропадает.
    pub(super) fn transform_mob(&mut self, from: &Mob, into: usize) {
        let shared = self.shared;
        let uuid = self.new_uuid();
        let look = shared.kinds.get(into);
        let mut mob = Mob::new(into, look, uuid, from.position, from.yaw);
        mob.persistent = true;
        self.mobs.insert(shared.entity_id(), mob);
    }

    /// `/summon`: вид по имени и начальные поля. `false`, если такое сервер создать не может.
    pub(super) fn summon(&mut self, name: &str, position: [f64; 3], nbt: Option<Tag>) -> bool {
        let shared = self.shared;
        let kind = shared.kinds.find(name);
        let known = kind.is_some()
            || is_boat(name)
            || matches!(
                name,
                "minecraft:tnt"
                    | "minecraft:item"
                    | "minecraft:experience_orb"
                    | "minecraft:item_frame"
                    | "minecraft:glow_item_frame"
                    | "minecraft:painting"
                    | "minecraft:armor_stand"
                    | "minecraft:end_crystal"
                    | DRAGON
                    | CLOUD
            );
        if name == "minecraft:lightning_bolt" {
            self.strike_lightning(position, false);
            return true;
        }
        if !known {
            return false;
        }
        // без доводов существо рождается как в мире: например, овца получает случайный цвет
        if nbt.is_none()
            && let Some(kind) = kind
        {
            let id = self.spawn_mob(kind, position, false);
            if let Some(mob) = self.mobs.get_mut(&id) {
                mob.yaw = 0.0;
                mob.head = 0.0;
            }
            return true;
        }
        let common = Common {
            uuid: self.new_uuid(),
            position,
            velocity: [0.0; 3],
            on_ground: false,
        };
        let mut record = common.write(name, Vec::new());
        if let (Tag::Compound(fields), Some(Tag::Compound(given))) = (&mut record, nbt) {
            for (key, value) in given {
                if key == "id" || key == "Pos" {
                    continue;
                }
                fields.retain(|f| f.0 != key);
                fields.push((key, value));
            }
        }
        if name == "minecraft:tnt"
            && record.get("fuse").is_none()
            && let Tag::Compound(fields) = &mut record
        {
            fields.push(("fuse".into(), Tag::Short(80)));
        }
        self.raise(&record)
    }

    pub(super) fn new_uuid(&mut self) -> u128 {
        (self.random.next_long() as u64 as u128) << 64 | u128::from(self.random.next_long() as u64)
    }

    /// Далекий от всех игроков моб в этот тик не живет (настройка `mob-ai-range`).
    fn resting(&self, id: i32) -> bool {
        let range = self.tuning.mob_ai_range;
        if range <= 0.0 || (self.game_time + i64::from(id)) % self.tuning.distant_mob_period == 0 {
            return false;
        }
        let Some(at) = self.mobs.get(&id).map(|mob| mob.position) else {
            return false;
        };
        self.players.values().all(|p| {
            let square: f64 = (0..3).map(|a| (p.position[a] - at[a]).powi(2)).sum();
            square > range * range
        })
    }

    pub(super) fn tick_mobs(&mut self, service: &ChunkService) {
        if self.mobs.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.mobs.keys().copied().collect();
        for id in ids {
            if self.resting(id) {
                continue;
            }
            let Some(mut mob) = self.mobs.remove(&id) else {
                continue;
            };
            let chunk = chunk_of(mob.position);
            let stays = !self.running
                || !ticking(&self.slots, chunk)
                || self.advance_mob(id, &mut mob, service);
            if !stays && !mob.alive() && mob.size > 1 {
                self.split(&mob);
            }
            // отдача от щита за этот тик
            while let Some(at) = self.recoils.iter().position(|r| r.0 == id) {
                let (_, xd, zd) = self.recoils.swap_remove(at);
                self.shove(id, &mut mob, 0.5, xd, zd);
            }
            if stays {
                self.mobs.insert(id, mob);
            } else {
                self.send_to_all(&mob.watchers, &play::remove_entities(&[id]));
                if mob.wither.is_some() {
                    self.send_to_all(&mob.watchers, &play::boss_remove(mob.uuid));
                }
                self.forget_scores(mob.uuid);
            }
        }
        self.recoils.clear();
        self.crush_players(service);
        self.tick_knots();
        self.sync_mobs();
    }

    /// Тик одного существа; `false`, если оно пропало.
    fn advance_mob(&mut self, id: i32, mob: &mut Mob, service: &ChunkService) -> bool {
        let shared = self.shared;
        let kind = shared.kinds.get(mob.kind);
        mob.age += 1;
        mob.shield = (mob.shield - 1).max(0);
        mob.boarding = (mob.boarding - 1).max(0);
        mob.brain.cooldown = (mob.brain.cooldown - 1).max(0);
        mob.stride = [0.0; 3];
        self.tick_leash(mob, kind);
        let asleep = mob.villager.as_ref().is_some_and(|v| v.sleeping);
        // сидящего несет лодка: сам он никуда не движется
        let seated = mob.riding.is_some();
        if seated {
            mob.velocity = [0.0; 3];
            mob.fall = 0.0;
        }
        if !mob.alive() {
            mob.death += 1;
            if mob.death >= DYING {
                // клуб дыма на месте тела
                self.send_to_all(&mob.watchers, &play::entity_event(id, 60));
                return false;
            }
            if !seated {
                self.drive(mob, kind, &Wish::default());
            }
            return true;
        }
        let wild = kind.monster || swim::swimmer(kind);
        if kind.monster && shared.difficulty() == 0 || wild && self.despawns(mob) {
            return false;
        }
        if !self.soak(mob, kind)
            || !self.acclimate(mob, kind)
            || !self.depart(id, mob)
            || !self.recover(mob)
            || !self.habits(id, mob, service)
            || !self.bee_habits(id, mob, service)
        {
            return false;
        }
        self.ripen(id, mob, kind, service);
        if self.ride_tick(id, mob, kind) {
            // всадник правит: место приходит его пакетами
        } else if mob.inert || kind.anchored() || asleep && !self.restless(id, mob, kind, service) {
            mob.velocity = [0.0; 3];
            if !mob.inert && kind.name == ranged::SHULKER {
                self.shulk(id, mob, kind);
            }
        } else if mob.bee.is_some() && mob.riding.is_none() {
            self.buzz(id, mob, kind, service);
        } else if swim::swimmer(kind) && mob.riding.is_none() {
            self.mutter(mob, kind);
            if !(ranged::guardian(kind) && self.beam(id, mob, kind, service)) {
                self.swim(id, mob, kind, service);
            }
        } else if kind.name == raid::VEX {
            self.vex_flight(id, mob, kind, service);
        } else if kind.name == ranged::PHANTOM && mob.riding.is_none() {
            self.glide(id, mob, kind, service);
        } else if kind.ghast() && mob.riding.is_none() {
            self.float_ghast(id, mob, kind);
        } else {
            let wish = if kind.cube() {
                self.hop(id, mob, kind, service)
            } else if kind.blaze() {
                self.blaze(id, mob, kind, service)
            } else if kind.enderman() {
                self.ender(id, mob, kind, service)
            } else if kind.name == ranged::BREEZE {
                self.breeze(id, mob, kind)
            } else if kind.witch() {
                self.witch(id, mob, kind)
            } else if golem::golem(kind) {
                self.golem_think(id, mob, kind, service)
            } else if mob.wither.is_some() {
                self.wither_think(id, mob, kind, service)
            } else {
                self.think(id, mob, kind, service)
            };
            if mob.brain.swell >= FUSE {
                self.detonate(mob, kind, service);
                return false;
            }
            if !seated {
                self.drive(mob, kind, &wish);
            }
        }
        if !seated && !asleep && mob.rider.is_none() {
            self.crowd(id, mob, kind, service);
        }
        self.suffer(id, mob, kind, service);
        self.golem_care(id, mob, kind, service);
        mob.position[1] > f64::from(self.dimension.vert.min_y) - 64.0
    }

    /// `checkDespawn`: монстр вдали от всех игроков пропадает.
    fn despawns(&mut self, mob: &Mob) -> bool {
        if mob.persistent || mob.riding.is_some() || mob.leash.is_some() || mob.wither.is_some() {
            return false;
        }
        let players = self.players.values().filter(|p| p.game_mode != SPECTATOR);
        let nearest = players
            .map(|p| squared(p.position, mob.position))
            .min_by(f64::total_cmp);
        nearest.is_some_and(|d| {
            d > FAR * FAR
                || d > NEAR * NEAR && mob.age > 600 && self.random.next_int_bounded(800) == 0
        })
    }

    /// Кого монстр может выбрать целью.
    pub(super) fn prey(&self, id: u64) -> Option<[f64; 3]> {
        let player = self.players.get(&id)?;
        let mode = player.game_mode;
        let fits = (mode == SURVIVAL || mode == ADVENTURE)
            && player.vitals.alive()
            && !player.won
            && self.shared.difficulty() > 0;
        fits.then_some(player.position)
    }

    /// Виден ли `to` из `from`: по пути нет формы блока.
    pub(super) fn sees(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        let steps = (squared(from, to).sqrt() / 0.25).ceil().max(1.0) as i32;
        (1..steps).all(|i| {
            let t = f64::from(i) / f64::from(steps);
            let point: [f64; 3] = std::array::from_fn(|a| from[a] + (to[a] - from[a]) * t);
            !self.solid_at(point)
        })
    }

    pub(super) fn solid_at(&self, point: [f64; 3]) -> bool {
        let at = cell(point);
        let boxes = self.shared.world.blocks.collision.boxes(self.block(at), at);
        let local = [
            point[0] - f64::from(at.0),
            point[1] - f64::from(at.1),
            point[2] - f64::from(at.2),
        ];
        boxes
            .iter()
            .any(|b| (0..3).all(|a| local[a] >= b[a] && local[a] <= b[a + 3]))
    }

    fn think(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) -> Wish {
        self.mutter(mob, kind);
        // бросить цель, которая больше не годится или ушла слишком далеко
        if let Some(target) = mob.brain.target {
            let limit = (kind.follow.max(16.0) * 1.5).powi(2);
            let kept = !self.sides_with(mob.uuid, target)
                && self
                    .prey(target)
                    .is_some_and(|at| squared(at, mob.position) <= limit);
            if !kept {
                mob.brain.target = None;
                mob.brain.path.clear();
            }
        }
        let aggressive = matches!(
            kind.temper,
            Temper::Hostile | Temper::Shooting | Temper::Exploding
        );
        let shy = self.shy(id, mob, kind);
        if kind.name == piglin::PIGLIN
            && let Some(wish) = self.piglin_wish(id, mob, kind)
        {
            return wish;
        }
        if mob.villager.is_some() {
            let afraid = shy.is_some() || mob.brain.panic > 0;
            if let Some(wish) = self.villager_wish(id, mob, kind, service, afraid) {
                return wish;
            }
        }
        if let Some(wish) = shy {
            return wish;
        }
        if tame::tameable(kind)
            && let Some(wish) = self.pet_wish(id, mob, kind, service)
        {
            return wish;
        }
        if aggressive && mob.brain.target.is_none() && (mob.age + id) % 10 == 0 {
            mob.brain.target = self.look_for_prey(mob, kind);
        }
        if kind.name == "minecraft:evoker"
            && let Some(wish) = self.evoke(id, mob, kind)
        {
            return wish;
        }
        if let Some(target) = mob.brain.target
            && let Some(at) = self.prey(target)
        {
            return self.hunt(id, mob, kind, target, at, service);
        }
        mob.brain.swell = (mob.brain.swell - 1).max(0);
        mob.brain.draw = None;
        mob.brain.strafe = None;
        if mob.leash.is_some() && mob.brain.panic == 0 {
            return self.heel(mob, kind);
        }
        // чудовище, задетое големом, дерется с ним; зомби и пауки нападают и сами
        if kind.monster {
            if mob.brain.quarry.is_none() && (mob.age + id) % 10 == 0 {
                mob.brain.quarry = self
                    .golem_near(mob, kind)
                    .or_else(|| self.victim_near(mob, kind));
            }
            if let Some(quarry) = mob.brain.quarry {
                match self.maul(id, mob, kind, quarry, service) {
                    Some(wish) => return wish,
                    None => mob.brain.quarry = None,
                }
            }
        }
        if mob.brain.panic == 0
            && let Some(partner) = self.court(id, mob, kind)
        {
            return self.approach(mob, kind, partner);
        }
        if mob.brain.panic == 0
            && let Some(goal) = mob.brain.march
            && squared(goal, mob.position) > 64.0
        {
            return self.approach(mob, kind, goal);
        }
        self.roam(mob, kind)
    }

    /// Голос, который существо подает само по себе (`Mob.baseTick`).
    fn mutter(&mut self, mob: &mut Mob, kind: &Kind) {
        if self.random.next_int_bounded(1000) < mob.brain.ambient {
            mob.brain.ambient = if kind.monster { -80 } else { -120 };
            let angry = kind.enderman() && mob.brain.target.is_some();
            self.voice(mob, kind, if angry { "scream" } else { "ambient" });
        }
        mob.brain.ambient += 1;
    }

    fn voice(&mut self, mob: &Mob, kind: &Kind, what: &str) {
        let pitch = (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0;
        let source = if kind.monster {
            HOSTILE_SOUNDS
        } else {
            NEUTRAL_SOUNDS
        };
        self.sound_from(mob.position, &kind.sound(what), source, 1.0, pitch, None);
    }

    fn look_for_prey(&self, mob: &Mob, kind: &Kind) -> Option<u64> {
        // паук днем на свету никого не трогает
        if kind.name.ends_with("spider") && !self.dark() && self.open_sky(mob.position) {
            return None;
        }
        let range = kind.follow.max(16.0).powi(2);
        let eyes = mob.eyes(kind);
        let mut found: Vec<(f64, u64)> = self
            .players
            .keys()
            .filter_map(|&id| Some((squared(self.prey(id)?, mob.position), id)))
            .filter(|&(distance, id)| distance <= range && !self.sides_with(mob.uuid, id))
            // одетых в золото пиглин не трогает, пока не обидели
            .filter(|&(_, id)| {
                kind.name != piglin::PIGLIN || mob.brain.grudge || !self.wears_gold(id)
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        found.into_iter().map(|(_, id)| id).find(|id| {
            let player = &self.players[id];
            let [x, y, z] = player.position;
            self.sees(eyes, [x, y + player.eye_height(), z])
        })
    }

    /// Нет ли над местом ничего, что закрывает небо. Нужно только днем под открытым небом.
    fn open_sky(&self, position: [f64; 3]) -> bool {
        if !self.dimension.sky_light {
            return false;
        }
        let (x, y, z) = cell(position);
        // колонка короткая: от головы до верха мира, воздух проверяется одним чтением
        let top = self.dimension.vert.min_y + self.dimension.vert.height;
        let air = self.shared.world.blocks.air;
        (y + 1..top).all(|y| self.block((x, y, z)) == air)
    }

    /// Погоня за игроком и удар.
    fn hunt(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        target: u64,
        at: [f64; 3],
        service: &ChunkService,
    ) -> Wish {
        let player = &self.players[&target];
        let eyes = [at[0], at[1] + player.eye_height(), at[2]];
        let (width, height) = player.size();
        let visible = self.sees(mob.eyes(kind), eyes);
        let (yaw, pitch) = facing(mob.eyes(kind), eyes);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        let distance = squared(at, mob.position).sqrt();

        if kind.temper == Temper::Shooting {
            return self.snipe(mob, kind, at, height, visible, yaw);
        }
        if kind.temper == Temper::Exploding {
            let near = if mob.brain.swell > 0 {
                SWELL_UNTIL
            } else {
                SWELL_FROM
            };
            if visible && distance < near {
                if mob.brain.swell == 0 {
                    self.voice_named(mob, "minecraft:entity.creeper.primed", 0.5);
                }
                mob.brain.swell += 1;
                mob.yaw = turn(mob.yaw, yaw, 90.0);
                return Wish::default();
            }
            mob.brain.swell = (mob.brain.swell - 1).max(0);
        } else {
            let [x, y, z] = mob.position;
            let reach = kind.width / 2.0 + MELEE + width / 2.0;
            let close = (at[0] - x).abs() < reach
                && (at[2] - z).abs() < reach
                && at[1] < y + kind.height
                && at[1] + height > y;
            if close && visible && mob.brain.cooldown == 0 {
                mob.brain.cooldown = COOLDOWN;
                self.bite(id, mob, kind, target, service);
            }
            if close {
                mob.yaw = turn(mob.yaw, yaw, 90.0);
                return Wish::default();
            }
        }

        mob.brain.repath -= 1;
        if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
            mob.brain.repath = 10 + self.random.next_int_bounded(5);
            mob.brain.path = self.find_path(mob.position, at, kind);
        }
        mob.brain.pace = 1.0;
        let mut wish = self.follow_path(mob, kind);
        // вплотную идет прямо на цель
        if mob.brain.path.is_empty() && visible {
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            wish.speed = kind.speed;
        }
        wish
    }

    /// `RangedBowAttackGoal`: подходит на выстрел, топчется вбок и стреляет.
    fn snipe(
        &mut self,
        mob: &mut Mob,
        kind: &Kind,
        at: [f64; 3],
        height: f64,
        visible: bool,
        yaw: f32,
    ) -> Wish {
        let difficulty = self.shared.difficulty();
        let distance = squared(at, mob.position);
        let range = SHOT_RANGE * SHOT_RANGE;
        let brain = &mut mob.brain;
        if visible != (brain.seen > 0) {
            brain.seen = 0;
        }
        brain.seen += if visible { 1 } else { -1 };
        brain.strafe = (distance <= range && brain.seen >= 20)
            .then(|| brain.strafe.map_or(0, |ticks| ticks + 1));
        let wish = if let Some(ticks) = brain.strafe {
            if ticks >= 20 {
                if self.random.next_float() < 0.3 {
                    brain.clockwise = !brain.clockwise;
                }
                if self.random.next_float() < 0.3 {
                    brain.backwards = !brain.backwards;
                }
                brain.strafe = Some(0);
            }
            if distance > range * 0.75 {
                brain.backwards = false;
            } else if distance < range * 0.25 {
                brain.backwards = true;
            }
            brain.path.clear();
            let ahead = if brain.backwards { -0.5 } else { 0.5 };
            let side = if brain.clockwise { 0.5 } else { -0.5 };
            mob.yaw = turn(mob.yaw, yaw, 30.0);
            let speed = kind.speed * 0.25;
            Wish {
                speed,
                jump: false,
                strafe: Some(self.sidestep(mob, kind, speed, (ahead, side))),
            }
        } else {
            brain.repath -= 1;
            if brain.repath <= 0 || brain.path.is_empty() {
                brain.repath = 10 + self.random.next_int_bounded(5);
                mob.brain.path = self.find_path(mob.position, at, kind);
            }
            mob.brain.pace = 1.0;
            self.follow_path(mob, kind)
        };
        match mob.brain.draw {
            Some(_) if !visible && mob.brain.seen < -60 => mob.brain.draw = None,
            Some(ticks) if visible && ticks >= 19 => {
                mob.brain.draw = None;
                mob.brain.reload = if difficulty == 3 { 20 } else { 40 };
                let eyes = mob.eyes(kind);
                let curse = match kind.name.as_str() {
                    "minecraft:stray" => Some(("minecraft:slowness", 600)),
                    "minecraft:bogged" => Some(("minecraft:poison", 100)),
                    "minecraft:parched" => Some(("minecraft:weakness", 600)),
                    _ => None,
                };
                self.arrow_from_mob(mob.uuid, eyes, at, height, curse);
                let pitch = 1.0 / (self.random.next_float() * 0.4 + 0.8);
                self.voice_named(mob, "minecraft:entity.skeleton.shoot", pitch);
            }
            Some(ticks) => mob.brain.draw = Some(ticks + 1),
            None => {
                mob.brain.reload -= 1;
                if mob.brain.reload <= 0 && mob.brain.seen >= -60 {
                    mob.brain.draw = Some(0);
                }
            }
        }
        wish
    }

    fn voice_named(&mut self, mob: &Mob, name: &str, pitch: f32) {
        self.sound_from(mob.position, name, HOSTILE_SOUNDS, 1.0, pitch, None);
    }

    /// Удар по игроку (`Mob.doHurtTarget`); сила зависит от сложности.
    fn bite(&mut self, id: i32, mob: &Mob, kind: &Kind, target: u64, service: &ChunkService) {
        let iron = kind.name == golem::IRON;
        let damage = if iron {
            self.golem_swing(id, mob);
            golem::fist(kind, &mut self.random)
        } else {
            self.send_to_all(&mob.watchers, &play::animate(id, 0));
            kind.damage
        };
        let damage = scaled(damage, self.shared.difficulty());
        let attacker = Attacker {
            id: None,
            entity: id,
            position: mob.position,
        };
        self.remember_mob(target, mob.title(kind));
        if self
            .strike(target, Cause::Mob, damage, Some(attacker), service)
            .is_some()
        {
            self.sting(kind, target);
        }
        // железный голем подбрасывает
        if iron && let Some(player) = self.players.get(&target) {
            player
                .out
                .packet(play::set_entity_motion(player.entity_id, [0.0, 0.4, 0.0]));
        }
    }

    /// Кто обидел игрока: для сообщения о смерти.
    fn remember_mob(&mut self, player: u64, name: Text) {
        let now = self.game_time;
        if let Some(player) = self.players.get_mut(&player) {
            player.vitals.remember_named(name, now);
        }
    }

    /// Идет к паре.
    fn approach(&mut self, mob: &mut Mob, kind: &Kind, at: [f64; 3]) -> Wish {
        mob.brain.repath -= 1;
        if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
            mob.brain.repath = 10;
            mob.brain.path = self.find_path(mob.position, at, kind);
        }
        mob.brain.pace = 1.0;
        self.follow_path(mob, kind)
    }

    /// Без цели: убегает, гуляет, оглядывается на игроков.
    fn roam(&mut self, mob: &mut Mob, kind: &Kind) -> Wish {
        if mob.brain.panic > 0 {
            mob.brain.panic -= 1;
            if mob.brain.path.is_empty() {
                mob.brain.path = self.wander(mob, kind, Some(mob.brain.scare));
                if let Temper::Passive(pace) = kind.temper {
                    mob.brain.pace = pace;
                }
            }
        } else if mob.brain.path.is_empty() && self.random.next_int_bounded(120) == 0 {
            mob.brain.path = self.wander(mob, kind, None);
            mob.brain.pace = kind.stroll();
        }
        let wish = self.follow_path(mob, kind);
        self.gaze(mob, kind, wish.speed > 0.0);
        wish
    }

    /// Путь в случайную точку поблизости; `away` задает, от чего уходить.
    fn wander(&mut self, mob: &Mob, kind: &Kind, away: Option<[f64; 3]>) -> Vec<Pos> {
        for _ in 0..10 {
            let dx = self.random.next_int_bounded(21) - 10;
            let dz = self.random.next_int_bounded(21) - 10;
            let dy = self.random.next_int_bounded(15) - 7;
            let [x, y, z] = mob.position;
            let goal = [x + f64::from(dx), y + f64::from(dy), z + f64::from(dz)];
            if away.is_some_and(|from| squared(goal, from) < squared(mob.position, from) + 16.0) {
                continue;
            }
            let (gx, gy, gz) = cell(goal);
            let height = kind.height.ceil() as i32;
            let found = (0..8)
                .map(|down| (gx, gy - down, gz))
                .find(|&at| self.standable(at, height));
            if let Some(at) = found {
                let goal = [
                    f64::from(at.0) + 0.5,
                    f64::from(at.1),
                    f64::from(at.2) + 0.5,
                ];
                return self.find_path(mob.position, goal, kind);
            }
        }
        Vec::new()
    }

    /// Взгляд: на ближнего игрока или по сторонам.
    fn gaze(&mut self, mob: &mut Mob, kind: &Kind, walking: bool) {
        let range: f64 = if kind.monster { 8.0 } else { 6.0 };
        if mob.brain.watch == 0 && self.random.next_float() < 0.02 {
            let near = self
                .players
                .iter()
                .filter(|(_, p)| p.game_mode != SPECTATOR)
                .filter(|(_, p)| squared(p.position, mob.position) <= range * range)
                .min_by(|a, b| {
                    squared(a.1.position, mob.position)
                        .total_cmp(&squared(b.1.position, mob.position))
                });
            mob.brain.watching = near.map(|(&id, _)| id);
            mob.brain.watch = 40 + self.random.next_int_bounded(40);
            if mob.brain.watching.is_none() {
                mob.head = mob.yaw + (self.random.next_float() - 0.5) * 140.0;
                mob.brain.watch = 20 + self.random.next_int_bounded(20);
            }
        }
        mob.brain.watch = (mob.brain.watch - 1).max(0);
        let watched = mob
            .brain
            .watching
            .filter(|_| mob.brain.watch > 0)
            .and_then(|id| self.players.get(&id));
        if let Some(player) = watched {
            let [x, y, z] = player.position;
            let (yaw, pitch) = facing(mob.eyes(kind), [x, y + player.eye_height(), z]);
            mob.head = turn(mob.head, yaw, 10.0);
            mob.pitch = pitch.clamp(-40.0, 40.0);
        } else {
            mob.pitch = 0.0;
            if walking {
                mob.head = turn(mob.head, mob.yaw, 10.0);
            }
        }
        // тело доворачивается за головой, когда шея вывернута
        let neck = (mob.head - mob.yaw + 180.0).rem_euclid(360.0) - 180.0;
        if !walking && neck.abs() > 50.0 {
            mob.yaw = turn(mob.yaw, mob.head, 5.0);
        }
    }

    /// Шаг по пути: поворот к следующей клетке и прыжок, если она выше.
    fn follow_path(&mut self, mob: &mut Mob, kind: &Kind) -> Wish {
        while let Some(&next) = mob.brain.path.last() {
            let goal = [f64::from(next.0) + 0.5, f64::from(next.2) + 0.5];
            let (dx, dz) = (goal[0] - mob.position[0], goal[1] - mob.position[2]);
            let flat = dx.hypot(dz);
            let rise = f64::from(next.1) - mob.position[1];
            if flat < (kind.width / 2.0).max(0.35) && rise.abs() < 1.0 {
                mob.brain.path.pop();
                continue;
            }
            // сбился с пути: клетка уже слишком далеко
            if flat > 4.0 {
                break;
            }
            let yaw = dz.atan2(dx).to_degrees() as f32 - 90.0;
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            if mob.brain.watch == 0 {
                mob.head = turn(mob.head, mob.yaw, 30.0);
            }
            return Wish {
                speed: kind.speed * mob.brain.pace,
                jump: rise > kind.step && flat < 1.5,
                strafe: None,
            };
        }
        mob.brain.path.clear();
        Wish::default()
    }

    /// Можно ли пройти сквозь клетку.
    /// `MoveControl` в боковом шаге: если там нет опоры, идет прямо. Точка проверки взята у
    /// ванили дословно, вместе с поворотом на четверть относительно самого шага.
    fn sidestep(&self, mob: &Mob, kind: &Kind, speed: f64, step: (f64, f64)) -> (f64, f64) {
        let (ahead, side) = step;
        let scale = speed / ahead.hypot(side).max(1.0);
        let (xa, za) = (ahead * scale, side * scale);
        let (sin, cos) = f64::from(mob.yaw).to_radians().sin_cos();
        let at = (
            (mob.position[0] + xa * cos - za * sin).floor() as i32,
            mob.position[1].floor() as i32,
            (mob.position[2] + za * cos + xa * sin).floor() as i32,
        );
        let height = kind.height.ceil().max(1.0) as i32;
        let wet = self.shared.world.blocks.reg.name(self.block(at)) == "minecraft:water";
        if wet || !self.standable(at, height) {
            (1.0, 0.0)
        } else {
            step
        }
    }

    fn passable(&self, at: Pos) -> bool {
        let data = &self.shared.world.blocks;
        let state = self.block(at);
        data.collision.boxes(state, at).is_empty()
            && !matches!(
                data.reg.name(state),
                "minecraft:lava" | "minecraft:fire" | "minecraft:soul_fire"
            )
    }

    /// Стоит ли существо ростом `height` клеток ногами в `at`.
    fn standable(&self, at: Pos, height: i32) -> bool {
        let data = &self.shared.world.blocks;
        if !(0..height).all(|up| self.passable((at.0, at.1 + up, at.2))) {
            return false;
        }
        if data.reg.name(self.block(at)) == "minecraft:water" {
            return true;
        }
        let below = (at.0, at.1 - 1, at.2);
        let boxes = data.collision.boxes(self.block(below), below);
        // забор и стена выше клетки: на них не взойти
        !boxes.is_empty() && boxes.iter().all(|b| b[4] <= 1.0)
    }

    /// Поиск пути по клеткам: шаг вбок и по диагонали, на блок вверх и до трех вниз. Если до
    /// цели не дойти, путь ведет в ближайшую к ней клетку из просмотренных.
    fn find_path(&self, from: [f64; 3], to: [f64; 3], kind: &Kind) -> Vec<Pos> {
        use std::cmp::Reverse;
        use std::collections::{BTreeMap, BinaryHeap};

        let height = kind.height.ceil().max(1.0) as i32;
        let start = cell(from);
        let goal = cell(to);
        let distance = |at: Pos| -> f64 {
            let [dx, dy, dz] = [at.0 - goal.0, at.1 - goal.1, at.2 - goal.2].map(f64::from);
            (dx * dx + dy * dy + dz * dz).sqrt()
        };
        let cost = |value: f64| (value * 1000.0) as i64;
        let mut seen: BTreeMap<Pos, (f64, Pos)> = BTreeMap::from([(start, (0.0, start))]);
        let mut queue = BinaryHeap::from([Reverse((cost(distance(start)), start))]);
        let mut best = (distance(start), start);
        let mut explored = 0;
        while let Some(Reverse((_, at))) = queue.pop() {
            let left = distance(at);
            if left < best.0 {
                best = (left, at);
            }
            explored += 1;
            if at == goal || explored > EXPLORED {
                break;
            }
            let walked = seen[&at].0;
            for (dx, dz) in [
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (1, -1),
                (-1, 1),
                (-1, -1),
            ] {
                let diagonal = dx != 0 && dz != 0;
                // угол не срезают
                if diagonal
                    && !(self.standable((at.0 + dx, at.1, at.2), height)
                        && self.standable((at.0, at.1, at.2 + dz), height))
                {
                    continue;
                }
                let (x, z) = (at.0 + dx, at.2 + dz);
                let level = (x, at.1, z);
                let next = if self.standable(level, height) {
                    Some(level)
                } else if !diagonal
                    && self.standable((x, at.1 + 1, z), height)
                    && self.passable((at.0, at.1 + height, at.2))
                {
                    Some((x, at.1 + 1, z))
                } else if (0..height).all(|up| self.passable((x, at.1 + up, z))) {
                    (1..=3)
                        .map(|down| (x, at.1 - down, z))
                        .find(|&low| self.standable(low, height))
                } else {
                    None
                };
                let Some(next) = next else {
                    continue;
                };
                let step = walked + if diagonal { 1.414 } else { 1.0 };
                if seen.get(&next).is_none_or(|&(old, _)| step < old) {
                    seen.insert(next, (step, at));
                    queue.push(Reverse((cost(step + distance(next)), next)));
                }
            }
        }
        let mut path = Vec::new();
        let mut at = best.1;
        while at != start {
            path.push(at);
            at = seen[&at].1;
        }
        path
    }

    /// `LivingEntity.travel`: разгон, столкновения, подъем на ступеньку, тяжесть и трение.
    fn drive(&mut self, mob: &mut Mob, kind: &Kind, wish: &Wish) {
        let (min, max) = mob.bounds(kind);
        let mut v = mob.velocity.map(|a| if a.abs() < 0.003 { 0.0 } else { a });
        let inner = (min.map(|a| a + 0.001), max.map(|a| a - 0.001));
        let [water, lava] = self.wade_box(inner.0, inner.1, mob.position[1], &mut v);
        let swimming = water.height > 0.0 || lava.height > 0.0;
        if swimming && (water.height > 0.4 || lava.height > 0.4 || wish.jump) {
            // `FloatGoal`: держится на поверхности
            v[1] += f64::from(0.04f32);
        } else if wish.jump && mob.on_ground {
            v[1] = mob.jump_power(kind);
        }

        let friction = if mob.on_ground {
            f64::from(self.friction(mob.position))
        } else {
            1.0
        };
        if wish.speed > 0.0 {
            let accel = if swimming {
                0.02
            } else if mob.on_ground {
                wish.speed * (0.216 / friction.powi(3))
            } else {
                0.02
            };
            // `getInputVector`: вбок и вперед относительно поворота
            let (side, ahead) = match wish.strafe {
                Some((ahead, side)) => (side * 0.98, ahead * 0.98),
                None => (0.0, (wish.speed * 0.98).min(1.0)),
            };
            let (sin, cos) = f64::from(mob.yaw).to_radians().sin_cos();
            v[0] += (side * cos - ahead * sin) * accel;
            v[2] += (ahead * cos + side * sin) * accel;
        }

        let climber = nature::climbs(kind);
        if climber {
            // на стене паук не соскальзывает быстрее и не разбивается
            if v[1] < -0.15 {
                v[1] = -0.15;
            }
        }
        let mut moved = self.collide(min, max, v);
        let blocked = moved[0] != v[0] || moved[2] != v[2];
        let landing = moved[1] != v[1] && v[1] < 0.0;
        if blocked && (mob.on_ground || landing) && kind.step > 0.0 {
            // подъем на ступеньку: вверх, вперед и снова на опору
            let up = self.collide(min, max, [0.0, kind.step, 0.0]);
            let lift =
                |p: [f64; 3], by: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| p[i] + by[i]) };
            let (a, b) = (lift(min, up), lift(max, up));
            let across = self.collide(a, b, [v[0], 0.0, v[2]]);
            let (c, d) = (lift(a, across), lift(b, across));
            let down = self.collide(c, d, [0.0, -up[1], 0.0]);
            let gain = across[0] * across[0] + across[2] * across[2];
            if gain > moved[0] * moved[0] + moved[2] * moved[2] {
                moved = [across[0], up[1] + down[1], across[2]];
            }
        }
        for axis in 0..3 {
            mob.position[axis] += moved[axis];
        }
        mob.stride = moved;
        let wanted_down = v[1] < 0.0;
        mob.on_ground = wanted_down && moved[1] > v[1];
        if moved[0] != v[0] {
            v[0] = 0.0;
        }
        if moved[2] != v[2] {
            v[2] = 0.0;
        }
        if mob.on_ground || (moved[1] != v[1] && v[1] > 0.0) {
            v[1] = 0.0;
        }
        // уперся в стену и лезет по ней
        if climber && blocked && wish.speed > 0.0 {
            v[1] = 0.2;
            mob.fall = 0.0;
        }

        if swimming {
            let drag = if water.height > 0.0 { 0.8 } else { 0.5 };
            v = v.map(|a| a * drag);
            v[1] -= GRAVITY / 16.0;
            mob.fall = 0.0;
        } else {
            v[1] = (v[1] - GRAVITY) * 0.98;
            let drag = friction * 0.91;
            v[0] *= drag;
            v[2] *= drag;
            // курица планирует и не разбивается
            if kind.name == "minecraft:chicken" {
                if v[1] < 0.0 {
                    v[1] *= 0.6;
                }
                mob.fall = 0.0;
            } else if moved[1] < 0.0 {
                mob.fall -= moved[1];
            }
        }
        // прыжок после упора: чтобы перебраться через блок без пути
        if blocked && mob.on_ground && wish.speed > 0.0 && !climber {
            v[1] = JUMP;
        }
        mob.velocity = v;
    }

    /// Урон от окружения: падение, лава, огонь, кактус и солнце.
    fn suffer(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) {
        let around = Blow {
            player: None,
            from: None,
            kind: None,
        };
        if mob.on_ground && mob.fall > 0.0 {
            let damage = (mob.fall - 3.0).ceil();
            mob.fall = 0.0;
            if damage > 0.0 && !kind.light_footed() && self.shared.rules.on(Rule::FallDamage) {
                self.harm_mob(id, mob, damage as f32, around, false, service);
            }
        }
        let (min, max) = mob.bounds(kind);
        let (min, max) = (min.map(|a| a + 1.0e-5), max.map(|a| a - 1.0e-5));
        let [water, lava] = self.wade_box(min, max, mob.position[1], &mut [0.0; 3]);
        if !kind.fire_immune {
            if lava.height > 0.0 {
                mob.fire = mob.fire.max(300);
                self.harm_mob(id, mob, 4.0, around, false, service);
            }
            let touched = self.harm(min, max, true);
            if touched > 0 && lava.height == 0.0 {
                self.harm_mob(id, mob, touched as f32, around, false, service);
                if self.harm(min, max, true) > self.harm(min, max, false) {
                    mob.fire = mob.fire.max(160);
                }
            }
        }
        if water.height > 0.0 {
            mob.fire = 0;
        }
        if mob.fire > 0 {
            let [x, y, z] = mob.position.map(|v| v.floor() as i32);
            let name = self.shared.world.blocks.reg.name(self.block((x, y, z)));
            if matches!(name, "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron") {
                mob.fire = 0;
                self.quench((x, y, z), service);
            }
        }
        if kind.enderman() && self.soaked(mob, kind) {
            self.water_damage(id, mob, service);
        }
        if kind.burns_in_sun()
            && (mob.age + id) % 20 == 0
            && water.height == 0.0
            && !self.dark()
            && self.open_sky(mob.eyes(kind))
        {
            mob.fire = mob.fire.max(160);
        }
        if mob.fire > 0 {
            if mob.fire % 20 == 0 && !kind.fire_immune && mob.brain.fireproof == 0 {
                self.harm_mob(id, mob, 1.0, around, false, service);
            }
            mob.fire -= 1;
        }
    }

    /// Урон существу: броня, окно неуязвимости, отброс, ответ и смерть. `false`, если удар
    /// ничего не дал.
    pub(super) fn harm_mob(
        &mut self,
        id: i32,
        mob: &mut Mob,
        amount: f32,
        blow: Blow,
        armored: bool,
        service: &ChunkService,
    ) -> bool {
        let shared = self.shared;
        let kind = shared.kinds.get(mob.kind);
        // брошенное без урона все равно толкает
        if !mob.alive() || amount < 0.0 || amount == 0.0 && blow.kind.is_none() {
            return false;
        }
        let dealt = amount;
        if wither::shrugs(mob, kind, &blow, amount) {
            return false;
        }
        // закрытый шалкер отбивает стрелы
        let shulker = kind.name == ranged::SHULKER;
        if shulker
            && mob.brain.peek == 0
            && matches!(blow.kind, Some("minecraft:arrow" | "minecraft:trident"))
        {
            return false;
        }
        // бриз отражает все, кроме зарядов ветра
        if kind.name == "minecraft:breeze"
            && matches!(
                blow.kind,
                Some("minecraft:arrow" | "minecraft:trident" | "minecraft:thrown")
            )
        {
            self.sound_at(mob.position, "minecraft:entity.breeze.deflect", 1.0, 1.0, None);
            return false;
        }
        // от стрел и зелий эндермен просто уходит
        if kind.enderman() && blow.kind.is_some_and(ender::dodged) {
            for _ in 0..64 {
                if self.blink(id, mob, kind) {
                    break;
                }
            }
            return false;
        }
        let amount = if armored {
            let by = blow.player.filter(|_| blow.kind.is_none());
            let breach = by.map_or(0.0, |by| self.breach(by));
            let toughness = kind.toughness + mob.plated(self.shared).1;
            after_armor(amount, mob.armor(kind, self.shared), toughness, breach)
        } else {
            amount
        };
        // чары ведьме почти не вредят
        let magic = matches!(
            blow.kind,
            Some("minecraft:magic" | "minecraft:indirect_magic")
        );
        let amount = if kind.witch() && magic {
            amount * 0.15
        } else {
            amount
        };
        // ушибленному не до пары
        mob.love = 0;
        let fresh = mob.shield <= INVULNERABLE / 2;
        let taken = if fresh {
            mob.shield = INVULNERABLE;
            amount
        } else if amount > mob.last_hurt {
            amount - mob.last_hurt
        } else {
            return false;
        };
        mob.last_hurt = amount;
        mob.health -= taken;
        if let Some(player) = blow.player {
            let damage = self.damage_of(blow.player, blow.kind, dealt, false);
            self.achieve(player, Event::Hurt(damage));
        }
        if let Some(wither) = &mut mob.wither {
            wither.bruised();
        }
        self.reflex(mob, kind, &blow, service);
        // ушибленный питомец встает
        mob.pet.sitting = false;
        if let Some(player) = blow.player {
            mob.hit_by = Some((player, self.game_time));
            if fresh && !self.owns(player, mob) {
                self.call_wolves(player, id);
            }
        }
        if fresh {
            let cause = match blow.kind {
                Some(kind) => kind,
                None if blow.player.is_some() => "minecraft:player_attack",
                None => "minecraft:generic",
            };
            if let Ok(cause) = shared.registries.id("damage_type", cause) {
                let source = blow
                    .player
                    .and_then(|p| self.players.get(&p))
                    .map(|p| p.entity_id);
                let packet = play::damage_event(id, cause, source);
                self.send_to_all(&mob.watchers, &packet);
            }
            if let Some(from) = blow.from {
                let (xd, zd) = (from[0] - mob.position[0], from[2] - mob.position[2]);
                self.shove(id, mob, 0.4, xd, zd);
                mob.brain.scare = from;
            }
            if mob.alive() && kind.cube() {
                self.cube_voice(mob, kind, "hurt");
            } else if mob.alive() {
                self.voice(mob, kind, "hurt");
            }
        }
        if !mob.alive() {
            self.slay(id, mob, blow, service);
            return true;
        }
        // соседей чешуйницы будит удар существа и колдовство
        let woken = blow.player.is_some() || blow.from.is_some() || magic;
        if kind.name == pests::SILVERFISH && woken && mob.brain.rally == 0 {
            mob.brain.rally = pests::RALLY;
        }
        if shulker && mob.health < kind.health * 0.5 && self.random.next_int_bounded(4) == 0 {
            self.dodge(mob);
        }
        // не от живого эндермен чаще всего уходит, а удар заводит злость заново
        if kind.enderman() {
            if blow.player.is_some() {
                mob.brain.anger = 0;
            } else if self.random.next_int_bounded(10) != 0 {
                self.blink(id, mob, kind);
            }
        }
        if let (Some(player), true) = (blow.player, mob.bee.is_some()) {
            self.provoke_bee(mob, player);
        }
        match kind.temper {
            Temper::Passive(_) if blow.from.is_some() => {
                mob.brain.panic = 60 + self.random.next_int_bounded(40);
                mob.brain.path.clear();
            }
            Temper::Passive(_) => {}
            _ => {
                if let Some(player) = blow.player
                    && !self.owns(player, mob)
                {
                    mob.brain.target = self.prey(player).map(|_| player);
                    mob.brain.grudge = true;
                    mob.brain.admire = 0;
                    self.call_horde(mob.position, kind, player);
                    if tame::wolf(kind) && mob.pet.owner.is_none() {
                        self.call_pack(mob.position, player);
                    }
                }
            }
        }
        true
    }

    pub(super) fn heal_mob(&mut self, id: i32, amount: f32) {
        if let Some(mob) = self.mobs.get_mut(&id)
            && mob.alive()
        {
            let max = tame::max_health(mob, self.shared.kinds.get(mob.kind));
            mob.health = (mob.health + amount).min(max);
        }
    }

    pub(super) fn mob_by_uuid(&self, uuid: u128) -> Option<i32> {
        let found = self.mobs.iter().find(|(_, mob)| mob.uuid == uuid);
        found.map(|(&id, _)| id)
    }

    pub(super) fn mobs_around(&self, low: [f64; 3], high: [f64; 3]) -> Vec<i32> {
        self.mobs.around(low, high)
    }

    /// Коробка живого существа.
    pub(super) fn mob_box(&self, id: i32) -> Option<([f64; 3], [f64; 3])> {
        let mob = self.mobs.get(&id).filter(|mob| mob.alive())?;
        Some(mob.bounds(self.shared.kinds.get(mob.kind)))
    }

    pub(super) fn mob_uuid(&self, id: i32) -> Option<u128> {
        self.mobs.get(&id).map(|mob| mob.uuid)
    }

    pub(super) fn mob_position(&self, id: i32) -> Option<[f64; 3]> {
        self.mobs.get(&id).map(|mob| mob.position)
    }

    pub(super) fn mob_title(&self, id: i32) -> Option<Text> {
        self.mobs
            .get(&id)
            .map(|mob| mob.title(self.shared.kinds.get(mob.kind)))
    }

    /// Вид, окрас и возраст существа для достижений.
    pub(super) fn seen_mob(&self, id: i32) -> Option<Seen> {
        let mob = self.mobs.get(&id)?;
        Some(Seen {
            kind: self.shared.kinds.get(mob.kind).name.clone(),
            variant: mob.variant.clone(),
            baby: mob.growth < 0,
        })
    }

    pub(super) fn mob_kind_name(&self, id: i32) -> Option<&str> {
        self.mobs
            .get(&id)
            .map(|mob| self.shared.kinds.get(mob.kind).name.as_str())
    }

    /// Урон существу по номеру; `false`, если он не прошел.
    pub(super) fn shot_mob(
        &mut self,
        id: i32,
        amount: f32,
        blow: Blow,
        service: &ChunkService,
    ) -> bool {
        let Some(mut mob) = self.mobs.remove(&id) else {
            return false;
        };
        let hit = self.harm_mob(id, &mut mob, amount, blow, true, service);
        self.mobs.insert(id, mob);
        hit
    }

    pub(super) fn ignite_mob(&mut self, id: i32, ticks: i32) {
        let kinds = &self.shared.kinds;
        if let Some(mob) = self.mobs.get_mut(&id)
            && !kinds.get(mob.kind).fire_immune
            && kinds.get(mob.kind).name != "minecraft:enderman"
        {
            mob.fire = mob.fire.max(ticks);
        }
    }

    pub(super) fn push_mob(&mut self, id: i32, push: [f64; 3]) {
        if let Some(mob) = self.mobs.get_mut(&id) {
            for (v, add) in mob.velocity.iter_mut().zip(push) {
                *v += add;
            }
            let packet = play::set_entity_motion(id, mob.velocity);
            let watchers = mob.watchers.clone();
            self.send_to_all(&watchers, &packet);
        }
    }

    /// Мгновенное зелье на существе; прочие эффекты мобы пока не носят. Нежити вред лечит, а
    /// лечение ранит.
    pub(super) fn splash_mob(
        &mut self,
        id: i32,
        effect: &Instance,
        scale: f64,
        shooter: Option<u64>,
        service: &ChunkService,
    ) {
        let shared = self.shared;
        let Some(mob) = self.mobs.get(&id) else {
            return;
        };
        if Some(effect.effect) == shared.effects.id("minecraft:weakness") {
            if let Some(mob) = self.mobs.get_mut(&id) {
                mob.weakened = mob.weakened.max((scale * f64::from(effect.duration)) as i32);
            }
            return;
        }
        let heals = match shared.effects.get(effect.effect).map(|e| e.work) {
            Some(Work::InstantHealth) => true,
            Some(Work::InstantDamage) => false,
            _ => return,
        };
        let kind = shared.kinds.get(mob.kind);
        let inverted = shared
            .registries
            .tag("entity_type", "minecraft:inverted_healing_and_harm")
            .is_some_and(|tag| tag.contains(&kind.id));
        let base = if heals == inverted { 6 } else { 4 };
        let base = f64::from(base << effect.amplifier.min(20));
        let amount = (scale * base + 0.5) as i32 as f32;
        if heals != inverted {
            if let Some(mob) = self.mobs.get_mut(&id)
                && mob.alive()
            {
                mob.health = (mob.health + amount).min(tame::max_health(mob, kind));
            }
        } else {
            let blow = Blow {
                player: shooter,
                from: None,
                kind: Some("minecraft:indirect_magic"),
            };
            self.shot_mob(id, amount, blow, service);
        }
    }

    /// Сколько существ вида задевает коробку.
    pub(super) fn mobs_of(&self, kind: usize, min: [f64; 3], max: [f64; 3]) -> usize {
        let look = self.shared.kinds.get(kind);
        let low = min.map(|v| v - 2.0);
        let high = max.map(|v| v + 2.0);
        self.mobs
            .around(low, high)
            .into_iter()
            .filter_map(|id| self.mobs.get(&id))
            .filter(|mob| {
                let (low, high) = mob.bounds(look);
                mob.kind == kind && (0..3).all(|a| low[a] < max[a] && high[a] > min[a])
            })
            .count()
    }

    /// Стоит ли в коробке игрок или существо.
    pub(super) fn occupied_by_someone(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        let meets =
            |low: [f64; 3], high: [f64; 3]| (0..3).all(|a| low[a] < max[a] && high[a] > min[a]);
        let player = self.players.values().any(|p| {
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            meets([x - half, y, z - half], [x + half, y + height, z + half])
        });
        let low = min.map(|v| v - 2.0);
        let high = max.map(|v| v + 2.0);
        player
            || self.mobs.around(low, high).into_iter().any(|id| {
                self.mobs.get(&id).is_some_and(|mob| {
                    let (low, high) = mob.bounds(self.shared.kinds.get(mob.kind));
                    meets(low, high)
                })
            })
    }

    /// Есть ли у кровати монстр, при котором не уснуть (`isPreventingPlayerRest`).
    pub(super) fn monsters_near(&self, bed: [f64; 3]) -> bool {
        let reach = [8.0, 5.0, 8.0];
        let low = std::array::from_fn(|i| bed[i] - reach[i]);
        let high = std::array::from_fn(|i| bed[i] + reach[i]);
        self.mobs.around(low, high).into_iter().any(|id| {
            self.mobs.get(&id).is_some_and(|mob| {
                let kind = self.shared.kinds.get(mob.kind);
                let (min, max) = mob.bounds(kind);
                let inside = (0..3).all(|i| min[i] < high[i] && max[i] > low[i]);
                // спокойные нейтралы спать не мешают
                let angry = kind.temper != Temper::Neutral || mob.brain.target.is_some();
                kind.monster && mob.alive() && inside && angry
            })
        })
    }

    /// Существа, которых может задеть взрыв.
    pub(super) fn blast_mobs(&self, low: [f64; 3], high: [f64; 3]) -> Vec<Target> {
        let near = self
            .mobs
            .around(low.map(|v| v - 2.0), high.map(|v| v + 2.0));
        near.into_iter()
            .filter_map(|id| {
                let mob = self.mobs.get(&id)?;
                let kind = self.shared.kinds.get(mob.kind);
                let (min, max) = mob.bounds(kind);
                mob.alive().then_some(Target {
                    body: Body::Mob(id),
                    position: mob.position,
                    eyes: mob.eyes(kind)[1],
                    min,
                    max,
                })
            })
            .collect()
    }

    pub(super) fn blast_mob(
        &mut self,
        id: i32,
        damage: f32,
        knockback: [f64; 3],
        service: &ChunkService,
    ) {
        let Some(mut mob) = self.mobs.remove(&id) else {
            return;
        };
        let sturdy = self.shared.kinds.get(mob.kind).sturdy;
        let blow = Blow {
            player: None,
            from: None,
            kind: None,
        };
        self.harm_mob(id, &mut mob, damage, blow, true, service);
        for (speed, push) in mob.velocity.iter_mut().zip(knockback) {
            *speed += push * (1.0 - sturdy);
        }
        self.mobs.insert(id, mob);
    }

    /// Отброс (`LivingEntity.knockback`).
    pub(super) fn shove(&mut self, id: i32, mob: &mut Mob, power: f64, mut xd: f64, mut zd: f64) {
        let resistance = self.shared.kinds.get(mob.kind).sturdy;
        let power = power * (1.0 - resistance);
        if power <= 0.0 {
            return;
        }
        while xd * xd + zd * zd < 1.0e-5 {
            xd = (self.random.next_double() - self.random.next_double()) * 0.01;
            zd = (self.random.next_double() - self.random.next_double()) * 0.01;
        }
        let toward = normalize([xd, 0.0, zd]);
        let [vx, vy, vz] = mob.velocity;
        let up = if mob.on_ground {
            (vy / 2.0 + power).min(0.4)
        } else {
            vy
        };
        mob.velocity = [
            vx / 2.0 - toward[0] * power,
            up,
            vz / 2.0 - toward[2] * power,
        ];
        let packet = play::set_entity_motion(id, mob.velocity);
        self.send_to_all(&mob.watchers, &packet);
    }

    /// Смерть: голос, падение набок, добыча и опыт.
    fn slay(&mut self, id: i32, mob: &mut Mob, blow: Blow, service: &ChunkService) {
        let shared = self.shared;
        let kind = shared.kinds.get(mob.kind);
        mob.health = 0.0;
        mob.brain = Brain::default();
        if mob.raider {
            self.raider_fell(mob.position, blow.player);
        }
        if mob.captain {
            self.captain_fell(mob.position);
        }
        if kind.cube() {
            self.cube_voice(mob, kind, "death");
        } else {
            self.voice(mob, kind, "death");
        }
        self.send_to_all(&mob.watchers, &play::entity_event(id, 3));
        let credited = mob
            .hit_by
            .filter(|&(_, at)| self.game_time - at <= CREDIT)
            .map(|(player, _)| player);
        self.mourn(mob, kind, blow.player);
        // `killedEntity` у ударившего, `MOB_KILLS` у того, кому зачтена смерть
        if let Some(player) = blow.player
            && let Ok(victim) = shared.registries.id("entity_type", &kind.name)
        {
            self.count_stat(player, super::stats::Kind::Killed, victim, 1);
        }
        if let Some(player) = credited {
            self.award_custom(player, "mob_kills", 1);
            self.score_kill(player, mob.uuid);
            let distance = self.players.get(&player).map_or(0.0, |p| {
                (p.position[0] - mob.position[0]).hypot(p.position[2] - mob.position[2])
            });
            let victim = Subject {
                kind: &kind.name,
                variant: mob.variant.as_deref(),
                baby: mob.growth < 0,
                distance,
                dimension: self.dimension.id,
            };
            let blow = self.damage_of(blow.player, blow.kind, 0.0, false);
            self.achieve(player, Event::Killed { victim, blow });
        }
        if shared.rules.on(Rule::MobDrops) {
            // взрыв заряженного крипера срубает одну голову
            let head = match kind.name.as_str() {
                "minecraft:zombie" => Some("minecraft:zombie_head"),
                "minecraft:skeleton" => Some("minecraft:skeleton_skull"),
                "minecraft:wither_skeleton" => Some("minecraft:wither_skeleton_skull"),
                "minecraft:creeper" => Some("minecraft:creeper_head"),
                "minecraft:piglin" => Some("minecraft:piglin_head"),
                _ => None,
            };
            if let Some(head) = head.filter(|_| std::mem::take(&mut self.beheading))
                && let Some(item) = shared.item_table.id(head)
            {
                self.drop_item(mob.position, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
            }
            self.drop_carried(mob);
            self.drop_pack(mob);
            // звезда Незера не из таблицы добычи
            if mob.wither.is_some()
                && let Ok(star) = shared.registries.id("item", "minecraft:nether_star")
            {
                self.drop_item(mob.position, [0.0, 0.2, 0.0], Stack::new(star, 1), 10);
            }
        }
        // с детенышей ни добычи, ни опыта
        if !shared.rules.on(Rule::MobDrops) || mob.growth < 0 {
            return;
        }
        let weapon = blow
            .player
            .and_then(|p| self.players.get(&p))
            .and_then(|p| p.inventory[super::actions::HOTBAR + p.held].as_ref());
        let enchantments = weapon.map_or_else(Vec::new, |s| shared.loot.enchantments(s));
        let slain = mob.slain(kind, credited.is_some(), enchantments);
        let drops = kind.loot.as_deref().map_or_else(Vec::new, |table| {
            shared
                .loot
                .slay(&shared.item_table, table, &slain, shared.world.seed)
        });
        for (mut stack, smelt) in drops {
            if smelt && let Some(cooked) = shared.recipes.cooking(Cooker::Furnace, &stack) {
                let count = stack.count;
                stack = cooked.result.clone();
                stack.count = count;
            }
            let mut side = || self.random.next_double() * 0.2 - 0.1;
            let velocity = [side(), 0.2, side()];
            self.drop_item(mob.position, velocity, stack, 10);
        }
        if credited.is_some() && !golem::golem(kind) {
            let points = if mob.wither.is_some() {
                50
            } else if kind.cube() {
                i32::from(mob.size)
            } else if kind.monster {
                5
            } else {
                1 + self.random.next_int_bounded(3)
            };
            self.award(mob.position, points);
        }
        let _ = service;
    }

    /// Взрыв крипера.
    fn detonate(&mut self, mob: &Mob, kind: &Kind, service: &ChunkService) {
        let center = [
            mob.position[0],
            mob.position[1] + kind.height / 2.0,
            mob.position[2],
        ];
        let name = mob.title(kind);
        let now = self.game_time;
        for player in self.players.values_mut() {
            if squared(player.position, center) <= 64.0 {
                player.vitals.remember_named(name.clone(), now);
            }
        }
        let boom = Boom {
            center,
            radius: if mob.charged { 6.0 } else { 3.0 },
            fire: false,
            decay: true,
            cause: Cause::Explosion,
            flooded: None,
            harmless: !self.shared.rules.on(Rule::MobGriefing),
            spare_rails: false,
            gust: None,
            skull: None,
        };
        self.beheading = mob.charged;
        self.explode(&boom, service);
        self.beheading = false;
    }

    /// Показывает существ тем, у кого есть их чанк, и рассылает движение.
    fn sync_mobs(&mut self) {
        let shared = self.shared;
        let bow = shared
            .registries
            .id("item", "minecraft:bow")
            .ok()
            .map(|item| Stack::new(item, 1).wire());
        let limit = shared.config.view_distance.max(2);
        let now_tick = self.game_time;
        let leashed = self.mobs.iter().filter(|(_, m)| m.leash.is_some());
        let links: BTreeMap<i32, i32> = leashed.map(|(&id, m)| (id, self.link_of(m))).collect();
        for (&id, mob) in self.mobs.iter_mut() {
            let kind = shared.kinds.get(mob.kind);
            let chunk = chunk_of(mob.position);
            let now: BTreeSet<u64> = self
                .players
                .iter()
                .filter(|(_, p)| {
                    let view = p.view_distance.clamp(2, limit);
                    let range = kind.range.min(f64::from(view * 16));
                    let dx = p.position[0] - mob.position[0];
                    let dz = p.position[2] - mob.position[2];
                    !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
                })
                .map(|(&viewer, _)| viewer)
                .collect();
            let mut updates = Vec::new();
            if mob.age % kind.interval.max(1) == 0 || mob.shield == INVULNERABLE {
                movement(id, mob, &mut updates);
            }
            let burning = mob.fire > 0;
            let swelling = mob.brain.swell > 0;
            let mut data = Vec::new();
            if burning != mob.sent.fire {
                mob.sent.fire = burning;
                data.push(EntityData::SharedFlags(u8::from(burning)));
            }
            if swelling != mob.sent.swelling {
                mob.sent.swelling = swelling;
                data.push(EntityData::SwellDirection(if swelling { 1 } else { -1 }));
            }
            if mob.health != mob.sent.health {
                mob.sent.health = mob.health;
                data.push(EntityData::Health(mob.health));
            }
            // стрелок с целью держит лук поднятым, а натягивая, отводит тетиву
            let shoots = kind.temper == Temper::Shooting;
            let aiming = shoots && mob.brain.target.is_some();
            let drawing = mob.brain.draw.is_some();
            if aiming != mob.sent.aiming {
                mob.sent.aiming = aiming;
                data.push(EntityData::MobFlags(if aiming { 4 } else { 0 }));
            }
            if drawing != mob.sent.drawing {
                mob.sent.drawing = drawing;
                data.push(EntityData::Living(u8::from(drawing)));
            }
            if mob.charged != mob.sent.charged {
                mob.sent.charged = mob.charged;
                data.push(EntityData::Powered(mob.charged));
            }
            let saddle_changed = mob.saddled != mob.sent.saddled;
            mob.sent.saddled = mob.saddled;
            if mob.tamed != mob.sent.tamed {
                mob.sent.tamed = mob.tamed;
                data.push(EntityData::HorseFlags(if mob.tamed { 2 } else { 0 }));
            }
            if mob.chest.is_some() != mob.sent.chested {
                mob.sent.chested = mob.chest.is_some();
                data.push(EntityData::Chested(mob.sent.chested));
            }
            if mob.brain.peek.min(100) != mob.sent.peek {
                mob.sent.peek = mob.brain.peek.min(100);
                data.push(EntityData::Peek(mob.sent.peek));
            }
            if mob.brain.lit_on != mob.sent.beam {
                mob.sent.beam = mob.brain.lit_on;
                data.push(EntityData::Beam(mob.sent.beam));
            }
            let converting = nature::soaks(kind) && mob.converting > 0;
            if converting != mob.sent.converting {
                mob.sent.converting = converting;
                data.push(EntityData::Converting(converting));
            }
            let lit = lit(mob, kind);
            if lit != mob.sent.lit {
                mob.sent.lit = lit;
                data.push(glow(kind, lit));
            }
            if kind.enderman() {
                let creepy = mob.brain.target.is_some();
                if creepy != mob.sent.creepy {
                    mob.sent.creepy = creepy;
                    data.push(EntityData::Creepy(creepy));
                }
                if mob.brain.stared != mob.sent.stared {
                    mob.sent.stared = mob.brain.stared;
                    data.push(EntityData::StaredAt(mob.brain.stared));
                }
                if mob.carried != mob.sent.carried {
                    mob.sent.carried = mob.carried;
                    data.push(EntityData::Carried(mob.carried.map_or(0, i32::from)));
                }
            }
            let drinking = mob.brain.drinking.is_some();
            let sipped = drinking != mob.sent.drinking;
            if sipped {
                mob.sent.drinking = drinking;
                data.push(EntityData::Drinking(drinking));
            }
            if mob.size != mob.sent.size {
                mob.sent.size = mob.size;
                data.push(EntityData::CubeSize(i32::from(mob.size)));
            }
            let max = tame::max_health(mob, kind);
            if mob.pet.flags() != mob.sent.pet {
                mob.sent.pet = mob.pet.flags();
                data.push(EntityData::TameFlags(mob.sent.pet));
            }
            if mob.pet.owner != mob.sent.owner {
                mob.sent.owner = mob.pet.owner;
                data.push(EntityData::Owner(mob.pet.owner));
                if tame::wolf(kind) {
                    updates.push(health_limit(shared, id, max));
                }
            }
            if mob.pet.collar != mob.sent.collar {
                mob.sent.collar = mob.pet.collar;
                let field = collar_field(kind);
                data.push(EntityData::Collar(field, i32::from(mob.pet.collar)));
            }
            if let Some((flags, angry)) = mob.bee.as_deref_mut().and_then(bees::Bee::changed) {
                data.extend(flags.map(EntityData::BeeFlags));
                data.extend(angry.map(|a| EntityData::BeeAnger(bee_anger(a, now_tick))));
            }
            let angry = tame::wolf(kind)
                && mob.pet.owner.is_none()
                && (mob.brain.target.is_some() || mob.brain.quarry.is_some());
            if angry != mob.sent.angry {
                mob.sent.angry = angry;
                data.push(anger(angry, now_tick));
            }
            if mob.name != mob.sent.name {
                mob.sent.name = mob.name.clone();
                data.push(EntityData::CustomName(mob.name.clone()));
            }
            let baby = mob.growth < 0;
            if baby != mob.sent.baby {
                mob.sent.baby = baby;
                data.push(young(kind, baby));
            }
            if kind.name == pests::BOGGED && mob.sheared != mob.sent.shorn {
                mob.sent.shorn = mob.sheared;
                data.push(EntityData::Sheared(mob.sheared));
            }
            let entity_of = |viewer| self.players.get(&viewer).map_or(0, |p| p.entity_id);
            wither::news(mob, kind, entity_of, &mut data, &mut updates);
            if golem::golem(kind) && golem::flags(mob, kind) != mob.sent.golem {
                mob.sent.golem = golem::flags(mob, kind);
                data.push(EntityData::GolemFlags(mob.sent.golem));
            }
            let sheep = kind.name == "minecraft:sheep";
            if sheep && husbandry::wool(mob) != mob.sent.wool {
                mob.sent.wool = husbandry::wool(mob);
                data.push(EntityData::Wool(mob.sent.wool));
            }
            if mob.brain.puff != mob.sent.puff {
                mob.sent.puff = mob.brain.puff;
                data.push(EntityData::PuffState(i32::from(mob.sent.puff)));
            }
            if (mob.curing > 0) != mob.sent.curing {
                mob.sent.curing = mob.curing > 0;
                data.push(EntityData::Curing(mob.sent.curing));
            }
            if let Some(villager) = &mob.villager {
                let trade = Some((villager.profession.clone(), villager.level));
                if !villager.trader() && trade != mob.sent.trade {
                    mob.sent.trade = trade;
                    data.push(villager.look(shared));
                }
                let unhappy = villager.unhappy > 0;
                if unhappy != mob.sent.unhappy {
                    mob.sent.unhappy = unhappy;
                    data.push(EntityData::Unhappy(villager.unhappy));
                }
            }
            if !data.is_empty() {
                updates.push(play::set_entity_data(id, &data));
            }
            let link = links.get(&id).copied().unwrap_or(0);
            if link != mob.sent.link {
                mob.sent.link = link;
                updates.push(play::set_entity_link(id, link));
            }
            if sipped {
                let held = [(0, witch::held(shared, mob))];
                updates.push(play::set_equipment(id, &held));
            }
            let saddle = shared
                .item_table
                .id("minecraft:saddle")
                .filter(|_| mob.saddled)
                .map(|item| Stack::new(item, 1).wire());
            if saddle_changed {
                updates.push(play::set_equipment(id, &[(SADDLE_SLOT, saddle.clone())]));
            }
            if mob.body != mob.sent.body {
                mob.sent.body = mob.body.clone();
                let worn = mob.body.as_ref().map(Stack::wire);
                updates.push(play::set_equipment(id, &[(BODY_SLOT, worn)]));
            }
            let riders: Vec<i32> = mob
                .rider
                .and_then(|r| self.players.get(&r))
                .map(|p| p.entity_id)
                .into_iter()
                .collect();
            if mob.rider != mob.sent.ridden {
                mob.sent.ridden = mob.rider;
                updates.push(play::set_passengers(id, &riders));
            }
            for viewer in mob.watchers.difference(&now) {
                if let Some(other) = self.players.get(viewer) {
                    other.out.packet(play::remove_entities(&[id]));
                    if mob.wither.is_some() {
                        other.out.packet(play::boss_remove(mob.uuid));
                    }
                }
            }
            for viewer in &now {
                let Some(other) = self.players.get(viewer) else {
                    continue;
                };
                if mob.watchers.contains(viewer) {
                    for packet in &updates {
                        other.out.packet(packet.clone());
                    }
                    continue;
                }
                other.out.packet(play::bundle_delimiter());
                // место то, от которого считаются следующие смещения
                other.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: mob.uuid,
                    kind: kind.id,
                    position: mob.sent.position,
                    velocity: mob.velocity,
                    pitch: mob.sent.pitch,
                    yaw: mob.sent.yaw,
                    head_yaw: mob.sent.head,
                    data: 0,
                }));
                let mut data = Vec::new();
                if burning {
                    data.push(EntityData::SharedFlags(1));
                }
                if let Some(name) = &mob.name {
                    data.push(EntityData::CustomName(Some(name.clone())));
                }
                if mob
                    .record
                    .iter()
                    .any(|f| f.0 == "CustomNameVisible" && f.1.as_int().is_some_and(|v| v != 0))
                {
                    data.push(EntityData::NameVisible(true));
                }
                if mob.health != kind.health || mob.pet.owner.is_some() {
                    data.push(EntityData::Health(mob.health));
                }
                if mob.tamed && (mount::horse(kind) || pack::llama(kind)) {
                    data.push(EntityData::HorseFlags(2));
                }
                if pack::llama(kind) {
                    data.push(EntityData::Strength(i32::from(mob.strength)));
                }
                if mob.chest.is_some() {
                    data.push(EntityData::Chested(true));
                }
                if let Some(painted) = painted(shared, kind, mob) {
                    data.push(painted);
                }
                if mob.pet.flags() != 0 {
                    data.push(EntityData::TameFlags(mob.pet.flags()));
                }
                if let Some(owner) = mob.pet.owner {
                    data.push(EntityData::Owner(Some(owner)));
                }
                if mob.pet.collar != tame::RED {
                    let field = collar_field(kind);
                    data.push(EntityData::Collar(field, i32::from(mob.pet.collar)));
                }
                if let Some(bee) = &mob.bee {
                    let (flags, angry) = bee.look();
                    if flags != 0 {
                        data.push(EntityData::BeeFlags(flags));
                    }
                    if angry {
                        data.push(EntityData::BeeAnger(bee_anger(true, now_tick)));
                    }
                }
                if mob.sent.angry {
                    data.push(anger(true, now_tick));
                }
                if let Some(wither) = &mob.wither {
                    wither.introduce(&mut data);
                }
                if golem::golem(kind) && golem::flags(mob, kind) != golem::plain_flags(kind) {
                    data.push(EntityData::GolemFlags(golem::flags(mob, kind)));
                }
                if sheep {
                    data.push(EntityData::Wool(husbandry::wool(mob)));
                }
                if kind.name == pests::BOGGED && mob.sheared {
                    data.push(EntityData::Sheared(true));
                }
                if let Some(former) = &mob.former
                    && let EntityData::Villager {
                        kind,
                        profession,
                        level,
                    } = former.look(shared)
                {
                    data.push(EntityData::ZombieVillager {
                        kind,
                        profession,
                        level,
                    });
                }
                if mob.curing > 0 {
                    data.push(EntityData::Curing(true));
                }
                if mob.brain.puff > 0 {
                    data.push(EntityData::PuffState(i32::from(mob.brain.puff)));
                }
                if let Some(villager) = mob.villager.as_ref().filter(|v| !v.trader()) {
                    data.push(villager.look(shared));
                    if let Some(bed) = villager.lying() {
                        data.push(EntityData::Pose(villager::SLEEPING));
                        data.push(EntityData::SleepingPos(Some(bed)));
                    }
                }
                if baby {
                    data.push(young(kind, true));
                }
                if mob.charged {
                    data.push(EntityData::Powered(true));
                }
                if nature::soaks(kind) && mob.converting > 0 {
                    data.push(EntityData::Converting(true));
                }
                if kind.cube() {
                    data.push(EntityData::CubeSize(i32::from(mob.size)));
                }
                if mob.sent.lit {
                    data.push(glow(kind, true));
                }
                if mob.sent.creepy {
                    data.push(EntityData::Creepy(true));
                }
                if mob.sent.stared {
                    data.push(EntityData::StaredAt(true));
                }
                if let Some(state) = mob.sent.carried {
                    data.push(EntityData::Carried(i32::from(state)));
                }
                if mob.sent.drinking {
                    data.push(EntityData::Drinking(true));
                }
                if swelling {
                    data.push(EntityData::SwellDirection(1));
                }
                if aiming {
                    data.push(EntityData::MobFlags(4));
                }
                if drawing {
                    data.push(EntityData::Living(1));
                }
                if !data.is_empty() {
                    other.out.packet(play::set_entity_data(id, &data));
                }
                if shoots {
                    let held = [(0, bow.clone())];
                    other.out.packet(play::set_equipment(id, &held));
                } else if mob.sent.drinking {
                    let held = [(0, witch::held(shared, mob))];
                    other.out.packet(play::set_equipment(id, &held));
                }
                let armed = match kind.name.as_str() {
                    raid::PILLAGER => Some("minecraft:crossbow"),
                    raid::VINDICATOR => Some("minecraft:iron_axe"),
                    _ => None,
                };
                if let Some(item) = armed.and_then(|name| shared.item_table.id(name)) {
                    let held = [(0, Some(Stack::new(item, 1).wire()))];
                    other.out.packet(play::set_equipment(id, &held));
                }
                if saddle.is_some() {
                    other.out.packet(play::set_equipment(id, &[(SADDLE_SLOT, saddle.clone())]));
                }
                if let Some(body) = &mob.body {
                    let worn = [(BODY_SLOT, Some(body.wire()))];
                    other.out.packet(play::set_equipment(id, &worn));
                }
                if mob.captain
                    && let Some(banner) = shared.item_table.ominous_banner()
                {
                    let worn = [(HEAD_SLOT, Some(banner.wire()))];
                    other.out.packet(play::set_equipment(id, &worn));
                }
                if !riders.is_empty() {
                    other.out.packet(play::set_passengers(id, &riders));
                }
                if link != 0 {
                    other.out.packet(play::set_entity_link(id, link));
                }
                if let Some(gait) = &mob.gait {
                    other.out.packet(gait.packet(shared, id));
                }
                if tame::wolf(kind) && mob.pet.owner.is_some() {
                    let max = tame::max_health(mob, kind);
                    other.out.packet(health_limit(shared, id, max));
                }
                other.out.packet(play::bundle_delimiter());
                if let (Some(wither), name) = (&mob.wither, &mob.name) {
                    let progress = wither.progress(mob.health, kind);
                    other.out.packet(wither::bar(mob.uuid, name.as_ref(), progress));
                }
            }
            mob.watchers = now;
        }
    }
}

/// Новый предел здоровья прирученного волка: по нему клиент держит хвост.
fn health_limit(shared: &Shared, id: i32, max: f32) -> Vec<u8> {
    let attribute = shared.registries.id("attribute", "minecraft:max_health");
    let value = play::Attribute {
        id: attribute.unwrap_or(0),
        base: f64::from(max),
        modifiers: Vec::new(),
    };
    play::update_attributes(id, &[value])
}

fn collar_field(kind: &Kind) -> u8 {
    if tame::cat(kind) { 23 } else { 21 }
}

/// Злым клиент видит волка, пока не вышел срок обиды.
fn bee_anger(angry: bool, now: i64) -> i64 {
    if angry { now + 600 } else { -1 }
}

fn anger(angry: bool, now: i64) -> EntityData {
    EntityData::AngerEnd(if angry { now + 24_000 } else { -1 })
}

/// Поле окраса: номер поля и сериализатора у каждого вида свои.
fn painted(shared: &Shared, kind: &Kind, mob: &Mob) -> Option<EntityData> {
    let name = kind.name.strip_prefix("minecraft:")?;
    let (field, serializer) = match name {
        "cat" => (20, 21),
        "chicken" => (18, 30),
        "cow" => (18, 23),
        "frog" => (18, 27),
        "pig" => (19, 28),
        "wolf" => (23, 25),
        _ => return None,
    };
    let registry = format!("{name}_variant");
    let id = shared
        .registries
        .id(&registry, mob.variant.as_deref()?)
        .ok()?;
    Some(EntityData::Variant {
        field,
        serializer,
        id,
    })
}

fn lit(mob: &Mob, kind: &Kind) -> bool {
    if kind.blaze() {
        mob.brain.volley > 0
    } else {
        kind.ghast() && mob.brain.volley > 10
    }
}

/// Признак детеныша.
fn young(kind: &Kind, baby: bool) -> EntityData {
    if kind.name == piglin::PIGLIN {
        EntityData::PiglinBaby(baby)
    } else {
        EntityData::Baby(baby)
    }
}

/// Поле, которым клиенту показывают заряд.
fn glow(kind: &Kind, lit: bool) -> EntityData {
    if kind.blaze() {
        EntityData::BlazeFlags(u8::from(lit))
    } else {
        EntityData::Charging(lit)
    }
}

/// Сдвиг и поворот с прошлой рассылки.
fn movement(id: i32, mob: &mut Mob, out: &mut Vec<Vec<u8>>) {
    let (yaw, pitch, head) = (angle(mob.yaw), angle(mob.pitch), angle(mob.head));
    let sent = &mut mob.sent;
    let turned = yaw != sent.yaw || pitch != sent.pitch;
    let moved = squared(mob.position, sent.position) >= 1.0 / (128.0 * 128.0);
    sent.since_sync += 1;
    let step = delta(sent.position, mob.position);
    let sync = step.is_none() || sent.since_sync > 100 || sent.on_ground != mob.on_ground;
    if sync {
        sent.since_sync = 0;
        out.push(play::entity_position_sync(
            id,
            mob.position,
            mob.velocity,
            (mob.yaw, mob.pitch),
            mob.on_ground,
        ));
    } else if moved || turned {
        out.push(play::move_entity(
            id,
            step.filter(|_| moved),
            turned.then_some((yaw, pitch)),
            mob.on_ground,
        ));
    }
    if sync || moved {
        sent.position = mob.position;
    }
    if head != sent.head {
        out.push(play::rotate_head(id, head));
    }
    (sent.yaw, sent.pitch, sent.head, sent.on_ground) = (yaw, pitch, head, mob.on_ground);
}

/// Урон от монстра при сложности `difficulty` (`Player.hurtServer`).
pub(super) fn scaled(amount: f32, difficulty: u8) -> f32 {
    match difficulty {
        0 => 0.0,
        1 => (amount / 2.0 + 1.0).min(amount),
        3 => amount * 1.5,
        _ => amount,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobs_turn_the_short_way() {
        assert_eq!(turn(170.0, -170.0, 90.0), 190.0);
        assert_eq!(turn(0.0, 100.0, 30.0), 30.0);
        let (yaw, pitch) = facing([0.0; 3], [0.0, 0.0, 5.0]);
        assert_eq!((yaw, pitch), (0.0, -0.0));
        assert_eq!(facing([0.0; 3], [-5.0, 0.0, 0.0]).0, 90.0);
    }

    #[test]
    fn monster_damage_follows_difficulty() {
        assert_eq!(scaled(3.0, 1), 2.5);
        assert_eq!(scaled(3.0, 2), 3.0);
        assert_eq!(scaled(3.0, 3), 4.5);
    }
}
