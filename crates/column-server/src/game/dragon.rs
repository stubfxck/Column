//! Дракон Края (`EnderDragon`): полет к цели своей фазы, восемь частей тела, по которым его бьют
//! и которыми бьет он сам, лечение от кристаллов и гибель с россыпью опыта. Сами фазы лежат в
//! `dragon_phases.rs`.

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::features::level::Heightmap;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::jmath;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::dragon_path::{NODES, Route, spots};
use super::health::{Attacker, Cause};
use super::mobs::Blow;
use super::stored::{self, Common};
use super::survival::{CREATIVE, SPECTATOR};
use super::{Game, chunk_of, ticking};
use crate::placement::{self, Pos};
use crate::rules::Rule;

pub(super) const DRAGON: &str = "minecraft:ender_dragon";
const MAX_HEALTH: f32 = 200.0;
/// Ширина и высота самого дракона.
pub(super) const SIZE: (f64, f64) = (16.0, 8.0);
/// Части по порядку их номеров: голова, шея, тело, три куска хвоста и крылья.
pub(super) const PARTS: [(f64, f64); 8] = [
    (1.0, 1.0),
    (3.0, 3.0),
    (5.0, 3.0),
    (2.0, 2.0),
    (2.0, 2.0),
    (2.0, 2.0),
    (4.0, 2.0),
    (4.0, 2.0),
];
pub(super) const HEAD: usize = 0;
const NECK: usize = 1;
pub(super) const BODY: usize = 2;
const TAIL: usize = 3;
const WINGS: [usize; 2] = [6, 7];
/// Расстояние, дальше которого клиенту дракона не шлют.
const TRACKING: f64 = 160.0;
/// Раз в столько тиков клиентам уходит новое место.
const SYNC_EVERY: i32 = 3;
/// Урон, после которого сидящий дракон взлетает (четверть здоровья).
const PERCH_LIMIT: f32 = MAX_HEALTH / 4.0;
const HOSTILE_SOUNDS: i32 = 5;
/// Событие мира о гибели, слышное всему серверу.
const DEATH_EVENT: i32 = 1028;
/// Событие сущности о смерти.
const DIED: u8 = 3;
/// Разрушенные драконом блоки: дым в случайной клетке.
const SMASHED: i32 = 2008;

/// Фаза под своим номером (`EnderDragonPhase`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Holding,
    Strafe,
    Approach,
    Landing,
    Takeoff,
    Flaming,
    Scanning,
    Attacking,
    Charging,
    Dying,
    Hover,
}

const PHASES: [Phase; 11] = [
    Phase::Holding,
    Phase::Strafe,
    Phase::Approach,
    Phase::Landing,
    Phase::Takeoff,
    Phase::Flaming,
    Phase::Scanning,
    Phase::Attacking,
    Phase::Charging,
    Phase::Dying,
    Phase::Hover,
];

impl Phase {
    pub(super) fn id(self) -> i32 {
        self as i32
    }

    fn from_id(id: i32) -> Self {
        usize::try_from(id)
            .ok()
            .and_then(|i| PHASES.get(i).copied())
            .unwrap_or(Phase::Holding)
    }

    /// Сидит на подиуме или висит на месте.
    pub(super) fn sitting(self) -> bool {
        matches!(
            self,
            Phase::Flaming | Phase::Scanning | Phase::Attacking | Phase::Hover
        )
    }

    fn fly_speed(self) -> f32 {
        match self {
            Phase::Landing => 1.5,
            Phase::Charging | Phase::Dying => 3.0,
            Phase::Hover => 1.0,
            _ => 0.6,
        }
    }
}

/// Чем ударили дракона: от этого зависит, пройдет ли урон.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Harm {
    /// Игрок сам или его снаряд, кроме стрел.
    Player,
    /// Стрела игрока или трезубец: сидящего они не берут.
    Arrow,
    Explosion,
    /// Все прочее: дракону нипочем.
    Other,
}

/// Последние 64 положения по высоте и повороту (`DragonFlightHistory`).
struct History {
    samples: [(f64, f32); 64],
    head: Option<usize>,
}

impl History {
    fn record(&mut self, y: f64, yaw: f32) {
        let head = match self.head {
            Some(head) => (head + 1) & 63,
            None => {
                self.samples = [(y, yaw); 64];
                0
            }
        };
        self.head = Some(head);
        self.samples[head] = (y, yaw);
    }

    fn get(&self, back: usize) -> (f64, f32) {
        self.samples[(self.head.unwrap_or(63) + 64 - back) & 63]
    }
}

pub(super) struct Dragon {
    pub uuid: u128,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f32,
    /// Метки `/tag`.
    pub tags: BTreeSet<String>,
    /// Скорость разворота (`yRotA`).
    pub turn: f32,
    pub health: f32,
    hurt_time: i32,
    shield: i32,
    last_hurt: f32,
    pub death: i32,
    pub age: i32,
    pub phase: Phase,
    /// Куда лететь; у каждой фазы свое.
    pub target: Option<[f64; 3]>,
    pub route: Option<Route>,
    /// Направление круга в ожидании и при обстреле запоминаются порознь.
    pub circling: [bool; 2],
    /// Кого обстреливает.
    pub foe: Option<u64>,
    /// Заряд огненного шара.
    pub charge: i32,
    /// Часы фазы.
    pub timer: i32,
    /// Сколько раз за посадку дышал огнем.
    pub flames: i32,
    perch_damage: f32,
    /// Первый тик взлета.
    pub rising: bool,
    history: History,
    pub parts: [[f64; 3]; 8],
    in_wall: bool,
    pub nodes: Option<Box<[Pos; NODES]>>,
    /// Кристалл, что лечит.
    crystal: Option<i32>,
    ambient: i32,
    /// Кого и когда задели крылья: не чаще раза в три тика.
    bumped: FxHashMap<i32, i32>,
    /// Облако дыхания на подиуме.
    pub flame: Option<i32>,
    pub watchers: BTreeSet<u64>,
    sent: [f64; 3],
    /// Здоровье или фаза изменились: разослать.
    changed: bool,
}

/// `Mth.wrapDegrees`.
pub(super) fn wrap(degrees: f32) -> f32 {
    let turned = degrees % 360.0;
    if turned >= 180.0 {
        turned - 360.0
    } else if turned < -180.0 {
        turned + 360.0
    } else {
        turned
    }
}

pub(super) fn sin(degrees: f32) -> f32 {
    jmath::mth_sin(f64::from(degrees * (std::f32::consts::PI / 180.0)))
}

pub(super) fn cos(degrees: f32) -> f32 {
    jmath::mth_cos(f64::from(degrees * (std::f32::consts::PI / 180.0)))
}

pub(super) fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = v.iter().map(|a| a * a).sum::<f64>().sqrt();
    if length < 1.0e-5 {
        [0.0; 3]
    } else {
        v.map(|a| a / length)
    }
}

pub(super) fn squared(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum()
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

fn boxed(at: [f64; 3], (width, height): (f64, f64)) -> ([f64; 3], [f64; 3]) {
    let half = width / 2.0;
    (
        [at[0] - half, at[1], at[2] - half],
        [at[0] + half, at[1] + height, at[2] + half],
    )
}

fn overlap(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|i| a.0[i] < b.1[i] && a.1[i] > b.0[i])
}

impl Dragon {
    pub(super) fn new(uuid: u128, position: [f64; 3], yaw: f32, phase: Phase) -> Self {
        Self {
            uuid,
            position,
            velocity: [0.0; 3],
            yaw,
            turn: 0.0,
            health: MAX_HEALTH,
            hurt_time: 0,
            shield: 0,
            last_hurt: 0.0,
            death: 0,
            age: 0,
            phase,
            target: None,
            route: None,
            circling: [false; 2],
            foe: None,
            charge: 0,
            timer: 0,
            flames: 0,
            perch_damage: 0.0,
            tags: BTreeSet::new(),
            rising: true,
            history: History {
                samples: [(0.0, 0.0); 64],
                head: None,
            },
            parts: [position; 8],
            in_wall: false,
            nodes: None,
            crystal: None,
            ambient: -80,
            bumped: FxHashMap::default(),
            flame: None,
            watchers: BTreeSet::new(),
            sent: position,
            changed: false,
        }
    }

    /// `setPhase`: у новой фазы все свое с начала.
    pub(super) fn set_phase(&mut self, phase: Phase) {
        if phase == self.phase {
            return;
        }
        self.phase = phase;
        self.changed = true;
        self.target = None;
        self.route = None;
        self.foe = None;
        self.charge = 0;
        self.timer = 0;
        self.rising = true;
        if phase == Phase::Flaming {
            self.flames += 1;
        }
    }

    pub(super) fn alive(&self) -> bool {
        self.health > 0.0
    }

    /// Лечится ли он от этого кристалла.
    pub(super) fn heals_from(&self, crystal: i32) -> bool {
        self.crystal == Some(crystal)
    }

    /// Доля здоровья для полосы босса.
    pub(super) fn portion(&self) -> f32 {
        self.health / MAX_HEALTH
    }

    /// Коробка части тела.
    pub(super) fn part_box(&self, part: usize) -> ([f64; 3], [f64; 3]) {
        boxed(self.parts[part], PARTS[part])
    }

    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        boxed(self.position, SIZE)
    }

    pub(super) fn eyes(&self) -> [f64; 3] {
        let [x, y, z] = self.position;
        [x, y + SIZE.1 * 0.85, z]
    }

    /// Взгляд при наклоне `pitch` (`getViewVector`).
    pub(super) fn view(&self, pitch: f32) -> [f64; 3] {
        [
            f64::from(sin(-self.yaw) * cos(pitch)),
            f64::from(-sin(pitch)),
            f64::from(cos(-self.yaw) * cos(pitch)),
        ]
    }

    pub(super) fn save(&self) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: false,
        };
        let mut own = vec![
            ("Health", Tag::Float(self.health)),
            ("DragonPhase", Tag::Int(self.phase.id())),
            ("DragonDeathTime", Tag::Int(self.death)),
            ("sitting_damage_received", Tag::Float(self.perch_damage)),
            ("PersistenceRequired", Tag::Byte(1)),
        ];
        if !self.tags.is_empty() {
            own.push(("Tags", stored::tag_list(&self.tags)));
        }
        let mut tag = common.write(DRAGON, own);
        if let Tag::Compound(fields) = &mut tag
            && let Some(rotation) = fields.iter_mut().find(|f| f.0 == "Rotation")
        {
            rotation.1 = Tag::List(vec![Tag::Float(self.yaw), Tag::Float(0.0)]);
        }
        tag
    }

    pub(super) fn load(record: &Tag) -> Option<Self> {
        let common = Common::read(record)?;
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        let float = |name: &str| match record.get(name) {
            Some(&Tag::Float(v)) => Some(v),
            _ => None,
        };
        let yaw = match record.get("Rotation").and_then(Tag::as_list) {
            Some([Tag::Float(yaw), _]) => *yaw,
            _ => 0.0,
        };
        let phase = number("DragonPhase").map_or(Phase::Hover, Phase::from_id);
        let mut dragon = Self::new(common.uuid, common.position, yaw, phase);
        dragon.velocity = common.velocity;
        dragon.tags = stored::read_tags(record);
        dragon.health = float("Health").unwrap_or(MAX_HEALTH).min(MAX_HEALTH);
        dragon.death = number("DragonDeathTime").unwrap_or(0);
        dragon.perch_damage = float("sitting_damage_received").unwrap_or(0.0);
        Some(dragon)
    }

    fn data(&self) -> [EntityData; 2] {
        [
            EntityData::Health(self.health),
            EntityData::DragonPhase(self.phase.id()),
        ]
    }

    /// `LivingEntity.knockback` для дракона: в воздухе толчок только в плане.
    fn shove(&mut self, from: [f64; 3], power: f64) {
        let (x, z) = (from[0] - self.position[0], from[2] - self.position[2]);
        let length = (x * x + z * z).sqrt();
        if length < 1.0e-5 {
            return;
        }
        self.velocity[0] = self.velocity[0] / 2.0 - x / length * power;
        self.velocity[2] = self.velocity[2] / 2.0 - z / length * power;
    }
}

impl Game<'_> {
    /// Заводит дракона в мир; части тела получают номера сразу за ним.
    pub(super) fn add_dragon(&mut self, dragon: Dragon) -> i32 {
        let id = self.shared.entity_ids(1 + PARTS.len() as i32);
        self.dragons.insert(id, Box::new(dragon));
        id
    }

    /// Номер, uuid, место и поворот каждого: для селекторов команд.
    pub(super) fn dragon_views(
        &self,
    ) -> impl Iterator<Item = (i32, u128, [f64; 3], f32, &BTreeSet<String>)> {
        let all = self.dragons.iter().filter(|(_, d)| d.alive());
        all.map(|(&id, d)| (id, d.uuid, d.position, d.yaw, &d.tags))
    }

    pub(super) fn move_dragon(&mut self, id: i32, position: [f64; 3], yaw: f32) {
        if let Some(dragon) = self.dragons.get_mut(&id) {
            dragon.position = position;
            dragon.velocity = [0.0; 3];
            dragon.yaw = yaw;
        }
    }

    /// `/kill`: дракона не ранят, а убирают сразу, и бой считается выигранным.
    pub(super) fn kill_dragon(&mut self, id: i32, service: &ChunkService) {
        let Some(uuid) = self.dragons.get(&id).map(|d| d.uuid) else {
            return;
        };
        self.discard_dragon(id);
        self.dragon_killed(uuid, service);
    }

    pub(super) fn discard_dragon(&mut self, id: i32) {
        if let Some(dragon) = self.dragons.remove(&id) {
            if let Some(cloud) = dragon.flame {
                self.remove_cloud(cloud);
            }
            self.send_to_all(&dragon.watchers, &play::remove_entities(&[id]));
        }
    }

    pub(super) fn tick_dragons(&mut self, service: &ChunkService) {
        if self.dragons.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.dragons.keys().copied().collect();
        for id in ids {
            let Some(mut dragon) = self.dragons.remove(&id) else {
                continue;
            };
            let live = self.running && ticking(&self.slots, chunk_of(dragon.position));
            if live && !self.tick_dragon(id, &mut dragon, service) {
                self.send_to_all(&dragon.watchers, &play::remove_entities(&[id]));
                continue;
            }
            self.sync_dragon(id, &mut dragon);
            self.dragons.insert(id, dragon);
        }
    }

    /// Один тик; `false`, когда дракона не стало.
    fn tick_dragon(&mut self, id: i32, dragon: &mut Dragon, service: &ChunkService) -> bool {
        dragon.age += 1;
        dragon.hurt_time = (dragon.hurt_time - 1).max(0);
        dragon.shield = (dragon.shield - 1).max(0);
        if !dragon.alive() {
            return self.dragon_dies(dragon, service);
        }
        self.fight_progress(dragon);
        if self.random.next_int_bounded(1000) < dragon.ambient {
            dragon.ambient = -80;
            self.dragon_sound(dragon.position, "minecraft:entity.ender_dragon.ambient");
        } else {
            dragon.ambient += 1;
        }
        self.dragon_heals(dragon);
        dragon.history.record(dragon.position[1], dragon.yaw);
        dragon.yaw = wrap(dragon.yaw);
        let phase = dragon.phase;
        self.dragon_phase(dragon);
        if dragon.phase != phase {
            self.dragon_phase(dragon);
        }
        // облако дыхания живет, пока дракон дышит
        if dragon.phase != Phase::Flaming
            && let Some(cloud) = dragon.flame.take()
        {
            self.remove_cloud(cloud);
        }
        self.dragon_flies(dragon);
        self.dragon_body(id, dragon, service);
        true
    }

    fn dragon_sound(&mut self, at: [f64; 3], name: &str) {
        let pitch = (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0;
        self.sound_from(at, name, HOSTILE_SOUNDS, 5.0, pitch, None);
    }

    /// Лечение от ближайшего кристалла (`checkCrystals`).
    fn dragon_heals(&mut self, dragon: &mut Dragon) {
        if let Some(crystal) = dragon.crystal {
            if self.decor_position(crystal).is_none() {
                dragon.crystal = None;
            } else if dragon.age % 10 == 0 && dragon.health < MAX_HEALTH {
                dragon.health = (dragon.health + 1.0).min(MAX_HEALTH);
                dragon.changed = true;
            }
        }
        if self.random.next_int_bounded(10) == 0 {
            let (low, high) = dragon.bounds();
            let (low, high) = (low.map(|v| v - 32.0), high.map(|v| v + 32.0));
            let gap = |id: i32| {
                let at = self.decor_position(id)?;
                Some((squared(at, dragon.position), id))
            };
            let nearest = self
                .crystals_around(low, high)
                .into_iter()
                .filter_map(|(crystal, _, _)| gap(crystal))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            dragon.crystal = nearest.map(|(_, id)| id);
        }
    }

    /// Полет к цели фазы: разворот, разгон по взгляду и торможение.
    fn dragon_flies(&mut self, dragon: &mut Dragon) {
        // сидящие фазы цели не ставят, кроме зависания на месте
        let Some(target) = dragon.target else {
            return;
        };
        let [mut xdd, mut ydd, mut zdd] = [0.0; 3];
        for (i, v) in [&mut xdd, &mut ydd, &mut zdd].into_iter().enumerate() {
            *v = target[i] - dragon.position[i];
        }
        let distance = xdd * xdd + ydd * ydd + zdd * zdd;
        let steepest = f64::from(dragon.phase.fly_speed());
        let across = (xdd * xdd + zdd * zdd).sqrt();
        if across > 0.0 {
            ydd = (ydd / across).clamp(-steepest, steepest);
        }
        dragon.velocity[1] += ydd * 0.01;
        let aim = normalize([xdd, target[1] - dragon.position[1], zdd]);
        let ahead = normalize([
            f64::from(sin(dragon.yaw)),
            dragon.velocity[1],
            f64::from(-cos(dragon.yaw)),
        ]);
        let facing = (((dot(ahead, aim) as f32) + 0.5) / 1.5).max(0.0);
        if xdd.abs() > f64::from(1.0e-5f32) || zdd.abs() > f64::from(1.0e-5f32) {
            let heading =
                180.0 - (jmath::mth_atan2(xdd, zdd) as f32) * (180.0 / std::f32::consts::PI);
            let wanted = wrap(heading - dragon.yaw).clamp(-50.0, 50.0);
            let flat = dragon.velocity[0].hypot(dragon.velocity[2]) as f32 + 1.0;
            let speed = if dragon.phase == Phase::Landing {
                flat.min(40.0) / flat
            } else {
                0.7 / flat.min(40.0) / flat
            };
            dragon.turn *= 0.8;
            dragon.turn += wanted * speed;
            dragon.yaw += dragon.turn * 0.1;
        }
        let span = (2.0 / (distance + 1.0)) as f32;
        let thrust = f64::from(0.06f32 * (facing * span + (1.0 - span)));
        // `moveRelative` вперед по взгляду: вектор (0, 0, -1)
        dragon.velocity[0] += thrust * f64::from(sin(dragon.yaw));
        dragon.velocity[2] -= thrust * f64::from(cos(dragon.yaw));
        let slow = if dragon.in_wall {
            f64::from(0.8f32)
        } else {
            1.0
        };
        for i in 0..3 {
            dragon.position[i] += dragon.velocity[i] * slow;
        }
        let actual = normalize(dragon.velocity);
        let slide = 0.8 + 0.15 * (dot(actual, ahead) + 1.0) / 2.0;
        dragon.velocity[0] *= slide;
        dragon.velocity[1] *= f64::from(0.91f32);
        dragon.velocity[2] *= slide;
    }

    /// Части тела встают на места, крылья отбрасывают, голова кусает, стены крушатся.
    fn dragon_body(&mut self, id: i32, dragon: &mut Dragon, service: &ChunkService) {
        let at = dragon.position;
        let offset =
            |x: f32, y: f64, z: f32| [at[0] + f64::from(x), at[1] + y, at[2] + f64::from(z)];
        let lean = ((dragon.history.get(5).0 - dragon.history.get(10).0) as f32) * 10.0;
        let (lean_cos, lean_sin) = (cos(lean), sin(lean));
        let (side_sin, side_cos) = (sin(dragon.yaw), cos(dragon.yaw));
        dragon.parts[BODY] = offset(side_sin * 0.5, 0.0, -side_cos * 0.5);
        dragon.parts[WINGS[0]] = offset(side_cos * 4.5, 2.0, side_sin * 4.5);
        dragon.parts[WINGS[1]] = offset(side_cos * -4.5, 2.0, side_sin * -4.5);
        if dragon.hurt_time == 0 {
            for wing in WINGS {
                let (mut low, mut high) = dragon.part_box(wing);
                low = [low[0] - 4.0, low[1] - 4.0, low[2] - 4.0];
                high = [high[0] + 4.0, high[1], high[2] + 4.0];
                self.dragon_buffets(id, dragon, (low, high), service);
            }
            for part in [HEAD, NECK] {
                let (low, high) = dragon.part_box(part);
                let reach = (low.map(|v| v - 1.0), high.map(|v| v + 1.0));
                self.dragon_bites(id, dragon, reach, service);
            }
        }
        // голова и шея чуть отстают от поворота
        let yaw = dragon.yaw - dragon.turn * 0.01 * (180.0 / std::f32::consts::PI);
        let (head_sin, head_cos) = (sin(yaw), cos(yaw));
        let drop = if dragon.phase.sitting() {
            -1.0
        } else {
            (dragon.history.get(5).0 - dragon.history.get(0).0) as f32
        };
        for (part, reach) in [(HEAD, 6.5f32), (NECK, 5.5)] {
            dragon.parts[part] = offset(
                head_sin * reach * lean_cos,
                f64::from(drop + lean_sin * reach),
                -head_cos * reach * lean_cos,
            );
        }
        let near = dragon.history.get(5);
        for i in 0..3 {
            let far = dragon.history.get(12 + i * 2);
            let yaw = dragon.yaw + wrap(far.1 - near.1);
            let (tail_sin, tail_cos) = (sin(yaw), cos(yaw));
            let reach = (i + 1) as f32 * 2.0;
            dragon.parts[TAIL + i] = offset(
                -(side_sin * 1.5 + tail_sin * reach) * lean_cos,
                far.0 - near.0 - f64::from((reach + 1.5) * lean_sin) + 1.5,
                (side_cos * 1.5 + tail_cos * reach) * lean_cos,
            );
        }
        dragon.in_wall = false;
        for part in [HEAD, NECK, BODY] {
            let (low, high) = dragon.part_box(part);
            dragon.in_wall |= self.dragon_smashes(low, high, service);
        }
    }

    /// Крылья: всех рядом отбрасывает от тела, живых вне творческого еще и ранит.
    fn dragon_buffets(
        &mut self,
        id: i32,
        dragon: &mut Dragon,
        area: ([f64; 3], [f64; 3]),
        service: &ChunkService,
    ) {
        let middle = dragon.parts[BODY];
        let push = |at: [f64; 3]| {
            let (x, z) = (at[0] - middle[0], at[2] - middle[2]);
            let square = (x * x + z * z).max(0.1);
            [x / square * 4.0, f64::from(0.2f32), z / square * 4.0]
        };
        let harms = !dragon.phase.sitting();
        for (victim, entity) in self.dragon_players(area) {
            let Some(at) = self.players.get(&victim).map(|p| p.position) else {
                continue;
            };
            self.push_player(victim, push(at));
            let last = dragon.bumped.get(&entity).copied();
            if harms && last.is_none_or(|age| dragon.age - age > 2) {
                dragon.bumped.insert(entity, dragon.age);
                self.dragon_hits(id, dragon, victim, 5.0, service);
            }
        }
        for mob in self.dragon_mobs(area) {
            let Some(at) = self.mob_position(mob) else {
                continue;
            };
            self.push_mob(mob, push(at));
            let last = dragon.bumped.get(&mob).copied();
            if harms && last.is_none_or(|age| dragon.age - age > 2) {
                dragon.bumped.insert(mob, dragon.age);
                self.dragon_wounds_mob(mob, 5.0, dragon.position, service);
            }
        }
    }

    /// Голова и шея ранят все, что задевают.
    fn dragon_bites(
        &mut self,
        id: i32,
        dragon: &mut Dragon,
        area: ([f64; 3], [f64; 3]),
        service: &ChunkService,
    ) {
        for (victim, _) in self.dragon_players(area) {
            self.dragon_hits(id, dragon, victim, 10.0, service);
        }
        for mob in self.dragon_mobs(area) {
            self.dragon_wounds_mob(mob, 10.0, dragon.position, service);
        }
    }

    /// Живые игроки вне творческого и наблюдения в коробке: ключ и номер сущности.
    fn dragon_players(&self, area: ([f64; 3], [f64; 3])) -> Vec<(u64, i32)> {
        self.players
            .iter()
            .filter(|(_, p)| {
                let (width, height) = p.size();
                !matches!(p.game_mode, CREATIVE | SPECTATOR)
                    && !p.won
                    && p.vitals.alive()
                    && overlap(boxed(p.position, (width, height)), area)
            })
            .map(|(&key, p)| (key, p.entity_id))
            .collect()
    }

    fn dragon_mobs(&self, (low, high): ([f64; 3], [f64; 3])) -> Vec<i32> {
        self.mobs_around(low, high)
            .into_iter()
            .filter(|&mob| {
                self.mob_box(mob)
                    .is_some_and(|own| overlap(own, (low, high)))
            })
            .collect()
    }

    fn dragon_hits(
        &mut self,
        id: i32,
        dragon: &Dragon,
        victim: u64,
        damage: f32,
        service: &ChunkService,
    ) {
        let attacker = Attacker {
            id: None,
            entity: id,
            position: dragon.position,
        };
        let now = self.game_time;
        if let Some(player) = self.players.get_mut(&victim) {
            player.vitals.remember("entity.minecraft.ender_dragon", now);
        }
        let damage = super::mobs::scaled(damage, self.shared.difficulty());
        if self.strike(victim, Cause::Mob, damage, Some(attacker), service) == Some(true) {
            self.send_motion(victim);
        }
    }

    /// `checkWalls`: ломает все, что дракону по силам. `true`, если уперся в неприступное.
    fn dragon_smashes(&mut self, low: [f64; 3], high: [f64; 3], service: &ChunkService) -> bool {
        let from = low.map(jmath::floor);
        let to = high.map(jmath::floor);
        let data = &self.shared.world.blocks;
        let griefs = self.shared.rules.on(Rule::MobGriefing);
        let (mut blocked, mut doomed) = (false, Vec::new());
        for x in from[0]..=to[0] {
            for y in from[1]..=to[1] {
                for z in from[2]..=to[2] {
                    let state = self.block((x, y, z));
                    if data.is_air_state(state)
                        || placement::tagged(data, "minecraft:dragon_transparent", state)
                    {
                        continue;
                    }
                    if griefs && !placement::tagged(data, "minecraft:dragon_immune", state) {
                        doomed.push((x, y, z));
                    } else {
                        blocked = true;
                    }
                }
            }
        }
        if doomed.is_empty() {
            return blocked;
        }
        let random = &mut self.random;
        let center = (from[0] >> 4, from[2] >> 4);
        let result = service.edit(center, |view| {
            for &pos in &doomed {
                placement::remove(data, view, pos, false, random);
            }
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
            let spot: Pos = std::array::from_fn::<i32, 3, _>(|i| {
                from[i] + self.random.next_int_bounded(to[i] - from[i] + 1)
            })
            .into();
            let event = play::level_event(SMASHED, spot, 0);
            self.send_to_viewers((spot.0 >> 4, spot.2 >> 4), &event, None);
        }
        blocked
    }

    fn dragon_wounds_mob(&mut self, mob: i32, damage: f32, from: [f64; 3], service: &ChunkService) {
        let Some(mut hit) = self.mobs.remove(&mob) else {
            return;
        };
        let blow = Blow {
            player: None,
            from: Some(from),
            kind: Some("minecraft:mob_attack"),
        };
        self.harm_mob(mob, &mut hit, damage, blow, true, service);
        self.mobs.insert(mob, hit);
    }

    /// Урон по части тела `part` (`EnderDragon.hurt`). `false`, если он не прошел.
    pub(super) fn hurt_dragon(
        &mut self,
        id: i32,
        part: usize,
        amount: f32,
        harm: Harm,
        from: Option<[f64; 3]>,
    ) -> bool {
        let Some(mut dragon) = self.dragons.remove(&id) else {
            return false;
        };
        let hurt = self.wound_dragon(id, &mut dragon, part, amount, harm, from);
        self.dragons.insert(id, dragon);
        hurt
    }

    pub(super) fn wound_dragon(
        &mut self,
        id: i32,
        dragon: &mut Dragon,
        part: usize,
        amount: f32,
        harm: Harm,
        from: Option<[f64; 3]>,
    ) -> bool {
        if dragon.phase == Phase::Dying || !dragon.alive() {
            return false;
        }
        // сидящего стрелы не берут
        let mut damage =
            if dragon.phase.sitting() && dragon.phase != Phase::Hover && harm == Harm::Arrow {
                0.0
            } else {
                amount
            };
        if part != HEAD {
            damage = damage / 4.0 + damage.min(1.0);
        }
        if damage < 0.01 {
            return false;
        }
        if harm == Harm::Other {
            return true;
        }
        let before = dragon.health;
        let fresh = dragon.shield <= 10;
        let taken = if fresh {
            dragon.shield = 20;
            damage
        } else if damage > dragon.last_hurt {
            damage - dragon.last_hurt
        } else {
            return true;
        };
        dragon.last_hurt = damage;
        dragon.health = (dragon.health - taken).max(0.0);
        dragon.changed = true;
        if fresh {
            dragon.hurt_time = 10;
            let cause = if harm == Harm::Explosion {
                "minecraft:explosion"
            } else {
                "minecraft:player_attack"
            };
            if let Ok(cause) = self.shared.registries.id("damage_type", cause) {
                let packet = play::damage_event(id, cause, None);
                self.send_to_all(&dragon.watchers, &packet);
            }
            if let Some(from) = from
                && !dragon.phase.sitting()
            {
                dragon.shove(from, f64::from(0.4f32));
            }
            let sound = if dragon.alive() {
                "minecraft:entity.ender_dragon.hurt"
            } else {
                "minecraft:entity.generic.death"
            };
            self.dragon_sound(dragon.position, sound);
        }
        if dragon.health <= 0.0 {
            let packet = play::entity_event(id, DIED);
            self.send_to_all(&dragon.watchers, &packet);
            // в полете добитый еще долетает до подиума
            if !dragon.phase.sitting() {
                dragon.health = 1.0;
                dragon.set_phase(Phase::Dying);
            }
        }
        if dragon.phase.sitting() {
            dragon.perch_damage += before - dragon.health;
            if dragon.perch_damage > PERCH_LIMIT {
                dragon.perch_damage = 0.0;
                dragon.set_phase(Phase::Takeoff);
            }
        }
        true
    }

    /// Гибель: двести тиков вверх с опытом, потом портал и шлюз.
    fn dragon_dies(&mut self, dragon: &mut Dragon, service: &ChunkService) -> bool {
        let first = self.fight_previously_killed() == Some(false);
        let points: f32 = if first { 12_000.0 } else { 500.0 };
        self.fight_progress(dragon);
        dragon.death += 1;
        let drops = self.shared.rules.on(Rule::MobDrops);
        if dragon.death > 150 && dragon.death % 5 == 0 && drops {
            self.award(dragon.position, (points * 0.08).floor() as i32);
        }
        if dragon.death == 1 {
            let [x, y, z] = dragon.position.map(jmath::floor);
            self.heard.push((DEATH_EVENT, (x, y, z)));
        }
        let rise = f64::from(0.1f32);
        dragon.position[1] += rise;
        for part in &mut dragon.parts {
            part[1] += rise;
        }
        if dragon.death < 200 {
            return true;
        }
        if drops {
            self.award(dragon.position, (points * 0.2).floor() as i32);
        }
        self.dragon_killed(dragon.uuid, service);
        false
    }

    /// Поверхность над колонкой (0, 0): подиум.
    pub(super) fn podium_top(&self, map: Heightmap, x: i32, z: i32) -> i32 {
        let floor = self.dimension.vert.min_y;
        self.column_top(map, x, z).unwrap_or(floor)
    }

    /// Узлы дорожек: считаются один раз, когда понадобились.
    pub(super) fn dragon_nodes(&self, dragon: &mut Dragon) -> Box<[Pos; NODES]> {
        if let Some(nodes) = &dragon.nodes {
            return nodes.clone();
        }
        let mut loaded = true;
        let spots = spots();
        let nodes = Box::new(std::array::from_fn(|i| {
            let (x, z, lift) = spots[i];
            let top = self.column_top(Heightmap::MotionBlockingNoLeaves, x, z);
            loaded &= top.is_some();
            let floor = self.dimension.vert.min_y;
            (x, (top.unwrap_or(floor) + lift).max(73), z)
        }));
        // с незагруженными краями высоты неверны: в другой раз пересчитаются
        if loaded {
            dragon.nodes = Some(nodes.clone());
        }
        nodes
    }

    /// Кто видит дракона и что ему слать.
    fn sync_dragon(&mut self, id: i32, dragon: &mut Dragon) {
        let shared = self.shared;
        let limit = shared.config.view_distance.max(2);
        let chunk = chunk_of(dragon.position);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let range = TRACKING.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - dragon.position[0];
                let dz = p.position[2] - dragon.position[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        for viewer in dragon.watchers.difference(&now) {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(play::remove_entities(&[id]));
            }
        }
        let Ok(kind) = shared.registries.id("entity_type", DRAGON) else {
            return;
        };
        let yaw = super::entities::angle(dragon.yaw);
        let moved = dragon.age % SYNC_EVERY == 0 && dragon.sent != dragon.position;
        for viewer in &now {
            let Some(player) = self.players.get(viewer) else {
                continue;
            };
            if !dragon.watchers.contains(viewer) {
                player.out.packet(play::bundle_delimiter());
                player.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: dragon.uuid,
                    kind,
                    position: dragon.position,
                    velocity: dragon.velocity,
                    pitch: 0,
                    yaw,
                    head_yaw: yaw,
                    data: 0,
                }));
                player.out.packet(play::set_entity_data(id, &dragon.data()));
                player.out.packet(play::bundle_delimiter());
                continue;
            }
            if dragon.changed {
                player.out.packet(play::set_entity_data(id, &dragon.data()));
            }
            if moved {
                player.out.packet(play::entity_position_sync(
                    id,
                    dragon.position,
                    dragon.velocity,
                    (dragon.yaw, 0.0),
                    false,
                ));
            }
        }
        if moved {
            dragon.sent = dragon.position;
        }
        dragon.watchers = now;
        dragon.changed = false;
    }

    /// Дракон и номер части по номеру сущности, по которой щелкнули.
    pub(super) fn dragon_part(&self, entity: i32) -> Option<(i32, usize)> {
        let (&id, _) = self.dragons.range(..entity).next_back()?;
        let part = usize::try_from(entity - id - 1).ok()?;
        (part < PARTS.len()).then_some((id, part))
    }

    /// Части драконов, что задевают коробку: номер части и ее коробка.
    pub(super) fn dragon_parts_around(
        &self,
        low: [f64; 3],
        high: [f64; 3],
    ) -> Vec<(i32, [f64; 3], [f64; 3])> {
        let mut found = Vec::new();
        for (&id, dragon) in &self.dragons {
            if !dragon.alive() {
                continue;
            }
            for part in 0..PARTS.len() {
                let (min, max) = dragon.part_box(part);
                if overlap((min, max), (low, high)) {
                    found.push((id + 1 + part as i32, min, max));
                }
            }
        }
        found
    }
}
