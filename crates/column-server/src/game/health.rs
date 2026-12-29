//! Здоровье, голод, воздух и огонь игрока, урон и смерть
//! (`LivingEntity`, `Player`, `ServerPlayer`, `FoodData`).

use column_protocol::clientbound::play::{self, EntityData};
use column_protocol::text::{Link, Text};
use column_worldgen::features::level::flag;
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use crate::advancements::Event;
use super::mobs::CREDIT;
use super::Game;
use super::actions::HOTBAR;
use super::stats::Kind;
use super::combat::Foe;
use super::survival::{CREATIVE, SPECTATOR};
use crate::damage::DamageType;
use crate::effects::Instance;
use crate::items::Stack;
use crate::placement::Pos;
use crate::rules::Rule;

pub(crate) const PEACEFUL: u8 = 0;
const NORMAL: u8 = 2;
const HARD: u8 = 3;
/// Имена сложностей по номерам.
pub(crate) const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];

pub(super) const MAX_HEALTH: f32 = 20.0;
pub(super) const MAX_FOOD: i32 = 20;
const MAX_AIR: i32 = 300;
/// Столько тиков после удара слабые удары не проходят.
const INVULNERABLE: i32 = 20;
/// Огонь берет игрока не сразу (`getFireImmuneTicks`).
const FIRE_GRACE: i32 = 20;
/// Клиент после входа мир еще грузит: столько тиков он неуязвим, если не доложит раньше.
pub(super) const LOADING: i32 = 60;
/// Ячейки брони: голова, грудь, ноги, ступни.
pub(super) const ARMOR: std::ops::RangeInclusive<usize> = 5..=8;
const HALF_WIDTH: f64 = 0.3;
/// С такой высоты смерть считают падением, а не ударом.
const DEADLY_FALL: f64 = 5.0;
const SAFE_FALL: f64 = 3.0;
/// Через столько тиков без урона прежние удары в сообщении о смерти не учитываются.
const COMBAT_FORGOTTEN: i64 = 100;
/// Куда ведет приписка в сообщении о смерти от взрыва кровати.
const DESIGN_BUG: Link = Link {
    url: "https://bugs.mojang.com/browse/MCPE-28723",
    hint: "MCPE-28723",
};
/// Событие сущности: смерть.
const DEATH_EVENT: u8 = 3;
/// Вспышка тотема бессмертия у всех, кто видит спасенного.
const TOTEM_EVENT: u8 = 35;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cause {
    Fall,
    Stalagmite,
    Drown,
    Lava,
    InFire,
    Campfire,
    OnFire,
    HotFloor,
    Cactus,
    BerryBush,
    InWall,
    OutOfWorld,
    Starve,
    Kill,
    Explosion,
    BadRespawn,
    /// Яд и зелья вреда.
    Magic,
    Wither,
    /// Удар другого игрока и шипы на нем.
    Attack,
    /// Удар существа.
    Mob,
    Arrow,
    Fireball,
    Trident,
    /// Копье другого игрока.
    Spear,
    EnderPearl,
    Thorns,
    Lightning,
    /// Давка в толпе.
    Cramming,
    /// Тип из данных, названный командой; `true`, если у удара есть обидчик.
    Typed(&'static DamageType, bool),
}

/// Кто ударил: номер его сущности и где он стоит.
#[derive(Clone, Copy)]
pub(super) struct Attacker {
    /// Ключ игрока (нет, если бьет существо) и номер его сущности.
    pub id: Option<u64>,
    pub entity: i32,
    pub position: [f64; 3],
}

impl Cause {
    /// Имя в реестре `damage_type`.
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Fall => "minecraft:fall",
            Self::Stalagmite => "minecraft:stalagmite",
            Self::Drown => "minecraft:drown",
            Self::Lava => "minecraft:lava",
            Self::InFire => "minecraft:in_fire",
            Self::Campfire => "minecraft:campfire",
            Self::OnFire => "minecraft:on_fire",
            Self::HotFloor => "minecraft:hot_floor",
            Self::Cactus => "minecraft:cactus",
            Self::BerryBush => "minecraft:sweet_berry_bush",
            Self::InWall => "minecraft:in_wall",
            Self::OutOfWorld => "minecraft:out_of_world",
            Self::Starve => "minecraft:starve",
            Self::Kill => "minecraft:generic_kill",
            Self::Explosion => "minecraft:explosion",
            Self::BadRespawn => "minecraft:bad_respawn_point",
            Self::Magic => "minecraft:magic",
            Self::Wither => "minecraft:wither",
            Self::Attack => "minecraft:player_attack",
            Self::Mob => "minecraft:mob_attack",
            Self::Arrow => "minecraft:arrow",
            Self::Fireball => "minecraft:fireball",
            Self::Trident => "minecraft:trident",
            Self::Spear => "minecraft:spear",
            Self::EnderPearl => "minecraft:ender_pearl",
            Self::Thorns => "minecraft:thorns",
            Self::Lightning => "minecraft:lightning_bolt",
            Self::Cramming => "minecraft:cramming",
            Self::Typed(kind, _) => &kind.name,
        }
    }

    /// Причина для названного типа: знакомые серверу сохраняют свои особенности.
    pub(super) fn named(kind: &'static DamageType, attacked: bool) -> Self {
        let known = OWN
            .into_iter()
            .find(|c| c.kind() == kind.name && c.has_killer() == attacked);
        known.unwrap_or(Self::Typed(kind, attacked))
    }

    /// `message_id` типа урона.
    fn message(self) -> &'static str {
        match self {
            Self::Fall | Self::EnderPearl => "fall",
            Self::Stalagmite => "stalagmite",
            Self::Drown => "drown",
            Self::Lava => "lava",
            Self::InFire | Self::Campfire => "inFire",
            Self::OnFire => "onFire",
            Self::HotFloor => "hotFloor",
            Self::Cactus => "cactus",
            Self::BerryBush => "sweetBerryBush",
            Self::InWall => "inWall",
            Self::OutOfWorld => "outOfWorld",
            Self::Starve => "starve",
            Self::Kill => "genericKill",
            Self::Explosion => "explosion",
            Self::BadRespawn => "badRespawnPoint",
            Self::Magic => "magic",
            Self::Wither => "wither",
            Self::Attack => "player",
            Self::Mob => "mob",
            Self::Arrow => "arrow",
            Self::Fireball => "fireball",
            Self::Trident => "trident",
            Self::Spear => "spear",
            Self::Thorns => "thorns",
            Self::Lightning => "lightningBolt",
            Self::Cramming => "cramming",
            Self::Typed(kind, _) => &kind.message,
        }
    }

    fn exhaustion(self) -> f32 {
        match self {
            Self::Lava
            | Self::InFire
            | Self::Campfire
            | Self::HotFloor
            | Self::Cactus
            | Self::BerryBush
            | Self::Explosion
            | Self::BadRespawn
            | Self::Attack
            | Self::Mob
            | Self::Arrow
            | Self::Fireball
            | Self::Trident
            | Self::Spear
            | Self::Thorns
            | Self::Lightning => 0.1,
            Self::Typed(kind, _) => kind.exhaustion,
            _ => 0.0,
        }
    }

    fn bypasses_armor(self) -> bool {
        if let Self::Typed(kind, _) = self {
            return kind.bypasses_armor;
        }
        matches!(
            self,
            Self::OnFire
                | Self::InWall
                | Self::Drown
                | Self::Starve
                | Self::Fall
                | Self::EnderPearl
                | Self::Stalagmite
                | Self::OutOfWorld
                | Self::Kill
                | Self::Magic
                | Self::Wither
                | Self::Cramming
        )
    }

    fn bypasses_invulnerability(self) -> bool {
        match self {
            Self::Typed(kind, _) => kind.bypasses_invulnerability,
            _ => matches!(self, Self::OutOfWorld | Self::Kill),
        }
    }

    fn bypasses_resistance(self) -> bool {
        match self {
            Self::Typed(kind, _) => kind.bypasses_resistance || kind.bypasses_invulnerability,
            _ => self == Self::Starve || self.bypasses_invulnerability(),
        }
    }

    fn bypasses_enchantments(self) -> bool {
        match self {
            Self::Typed(kind, _) => kind.bypasses_enchantments,
            _ => self == Self::Starve,
        }
    }

    fn is_explosion(self) -> bool {
        match self {
            Self::Typed(kind, _) => kind.explosion,
            _ => matches!(self, Self::Explosion | Self::BadRespawn),
        }
    }

    /// Метка `is_projectile`.
    fn is_projectile(self) -> bool {
        matches!(
            self.kind(),
            "minecraft:arrow"
                | "minecraft:trident"
                | "minecraft:mob_projectile"
                | "minecraft:unattributed_fireball"
                | "minecraft:fireball"
                | "minecraft:wither_skull"
                | "minecraft:thrown"
                | "minecraft:wind_charge"
        )
    }

    fn is_drowning(self) -> bool {
        match self {
            Self::Typed(kind, _) => kind.drowning,
            _ => self == Self::Drown,
        }
    }

    fn is_fall(self) -> bool {
        match self {
            Self::Typed(kind, _) => kind.fall,
            _ => matches!(self, Self::Fall | Self::Stalagmite | Self::EnderPearl),
        }
    }

    /// Сообщение о смерти называет того, кто это сделал.
    fn has_killer(self) -> bool {
        if let Self::Typed(_, attacked) = self {
            return attacked;
        }
        matches!(
            self,
            Self::Attack
                | Self::Mob
                | Self::Thorns
                | Self::Arrow
                | Self::Fireball
                | Self::Trident
                | Self::Spear
        )
    }

    fn is_fire(self) -> bool {
        if let Self::Typed(kind, _) = self {
            return kind.fire;
        }
        matches!(
            self,
            Self::Lava
                | Self::InFire
                | Self::Campfire
                | Self::OnFire
                | Self::HotFloor
                | Self::Fireball
        )
    }
}

/// Причины, которые сервер наносит сам.
const OWN: [Cause; 27] = {
    use Cause::*;
    [
        Fall, Stalagmite, Drown, Lava, InFire, Campfire, OnFire, HotFloor, Cactus, BerryBush,
        InWall, OutOfWorld, Starve, Kill, Explosion, BadRespawn, Magic, Wither, Attack, Mob, Arrow,
        Fireball, Trident, Spear, EnderPearl, Thorns, Lightning,
    ]
};

/// Еда во рту: из какой ячейки, что именно и сколько тиков осталось.
#[derive(Clone, Copy)]
pub(super) struct Eating {
    pub slot: usize,
    pub item: i32,
    pub left: i32,
}

pub(super) struct Vitals {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub exhaustion: f32,
    pub food_timer: i32,
    pub air: i32,
    pub fire: i32,
    invulnerable: i32,
    last_hurt: f32,
    /// Пролетено вниз без опоры.
    pub fall: f64,
    /// Где был на прошлом тике.
    last: [f64; 3],
    age: u32,
    /// Недавние удары: причина и высота падения на тот миг.
    log: Vec<(Cause, f64)>,
    hit_at: i64,
    /// Кто из игроков бил последним.
    pub foe: Option<Foe>,
    /// Ник ударившего игрока и тик удара: кому засчитать убийство (`lastHurtByPlayer`).
    pub credit: Option<(String, i64)>,
    /// Сущность, что ударила последней, и когда.
    struck: Option<(i32, i64)>,
    /// Что уже записано в табло о здоровье, еде, воздухе, броне и опыте.
    pub scored: Option<[i32; 6]>,
    pub eating: Option<Eating>,
    /// Тиков до конца загрузки мира клиентом.
    pub loading: i32,
    /// Сколько тиков прошло со смерти; `None` у живого.
    pub dead: Option<u32>,
    /// Что клиент знает о здоровье, еде и пустоте насыщения.
    sent: Option<(f32, i32, bool)>,
    /// Что клиент знает о своем воздухе и о том, горит ли он.
    sent_air: (i32, bool),
    pub effects: Vec<Instance>,
    /// Желтые сердца.
    pub absorption: f32,
    /// Пределы из атрибутов.
    pub max_health: f32,
    pub max_absorption: f32,
    pub safe_fall: f64,
    /// Подброшен ветром или булавой: высота того места и тики до того, как это забудется
    /// (`currentImpulseImpactPos` с отсрочкой).
    pub impulse: Option<(f64, i32)>,
    pub soul: super::soul::Soul,
    /// Атрибуты, которые уже меняли эффекты: об их возвращении тоже надо сказать.
    pub touched: Vec<i32>,
    /// Что клиент знает о себе из-за эффектов.
    pub sent_effects: SentEffects,
    /// Тиков жизни: по ним тикают бесконечные эффекты.
    pub lived: i32,
    /// Вещи и бег, с которыми считались атрибуты.
    pub gear: super::entities::Gear,
    pub sprinting: bool,
    /// Что клиент знает о своих атрибутах: номер и добавки.
    pub sent_attributes: Vec<(i32, f64, Modifiers)>,
    /// Доля времени горения (`burning_time`).
    pub burning: f64,
    /// Частицы эффектов и флаги невидимости и свечения: пересчитываются при смене эффектов.
    pub haze: super::effects::Haze,
    pub aura: u8,
}

/// Добавки атрибута в том виде, в каком они уходят клиенту: имя, величина, действие.
pub(super) type Modifiers = Vec<(String, f64, u8)>;

/// Разосланное клиенту о нем самом.
#[derive(Default)]
pub(super) struct SentEffects {
    pub haze: super::effects::Haze,
    pub absorption: f32,
    pub flags: u8,
}

impl Vitals {
    /// Толчок порывом ветра на высоте `at`: ближайшие 40 тиков падение считается оттуда.
    pub(super) fn shield_fall(&mut self, at: f64) {
        let grace = self.impulse.map_or(0, |i| i.1).max(IMPULSE_GRACE);
        self.impulse = Some((at, grace));
    }
}

const IMPULSE_GRACE: i32 = 40;

impl Default for Vitals {
    fn default() -> Self {
        Self {
            health: MAX_HEALTH,
            food: MAX_FOOD,
            saturation: 5.0,
            exhaustion: 0.0,
            food_timer: 0,
            air: MAX_AIR,
            fire: -FIRE_GRACE,
            invulnerable: 0,
            last_hurt: 0.0,
            fall: 0.0,
            last: [0.0; 3],
            age: 0,
            log: Vec::new(),
            hit_at: 0,
            foe: None,
            credit: None,
            struck: None,
            scored: None,
            eating: None,
            loading: LOADING,
            dead: None,
            sent: None,
            sent_air: (MAX_AIR, false),
            effects: Vec::new(),
            absorption: 0.0,
            max_health: MAX_HEALTH,
            max_absorption: 0.0,
            safe_fall: SAFE_FALL,
            impulse: None,
            soul: Default::default(),
            touched: Vec::new(),
            sent_effects: SentEffects::default(),
            lived: 0,
            gear: Default::default(),
            sprinting: false,
            sent_attributes: Vec::new(),
            burning: 1.0,
            haze: (Vec::new(), false),
            aura: 0,
        }
    }
}

impl Vitals {
    pub(super) fn alive(&self) -> bool {
        self.dead.is_none()
    }

    pub(super) fn on_fire(&self) -> bool {
        self.fire > 0 && self.alive()
    }

    /// Клиенту пора прислать здоровье заново.
    pub(super) fn forget_sent(&mut self) {
        self.sent = None;
        self.sent_effects = SentEffects::default();
        self.sent_attributes.clear();
    }

    /// Поджечь не короче чем на `ticks`.
    pub(super) fn ignite(&mut self, ticks: i32) {
        self.fire = self.fire.max(self.ignited(ticks));
    }

    /// `igniteForTicks`: чары укорачивают горение.
    fn ignited(&self, ticks: i32) -> i32 {
        (f64::from(ticks) * self.burning).ceil() as i32
    }

    pub(super) fn needs_food(&self) -> bool {
        self.food < MAX_FOOD
    }

    pub(super) fn exhaust(&mut self, amount: f32) {
        self.exhaustion = (self.exhaustion + amount).min(40.0);
    }

    /// `FoodData.add`: насыщение не выше сытости.
    pub(super) fn eat(&mut self, nutrition: i32, saturation: f32) {
        self.food = (self.food + nutrition).clamp(0, MAX_FOOD);
        self.saturation = (self.saturation + saturation).clamp(0.0, self.food as f32);
    }

    pub(super) fn heal(&mut self, amount: f32) {
        self.health = (self.health + amount).min(self.max_health);
    }

    /// Расход еды и лечение за тик; `true`, если пора получить урон от голода. `regenerates` это
    /// правило `natural_health_regeneration`.
    fn hunger(&mut self, difficulty: u8, regenerates: bool) -> bool {
        if self.exhaustion > 4.0 {
            self.exhaustion -= 4.0;
            if self.saturation > 0.0 {
                self.saturation = (self.saturation - 1.0).max(0.0);
            } else if difficulty != PEACEFUL {
                self.food = (self.food - 1).max(0);
            }
        }
        let hurt = regenerates && self.health < self.max_health;
        if self.saturation > 0.0 && hurt && self.food >= MAX_FOOD {
            self.food_timer += 1;
            if self.food_timer >= 10 {
                let spent = self.saturation.min(6.0);
                self.heal(spent / 6.0);
                self.exhaust(spent);
                self.food_timer = 0;
            }
        } else if self.food >= 18 && hurt {
            self.food_timer += 1;
            if self.food_timer >= 80 {
                self.heal(1.0);
                self.exhaust(6.0);
                self.food_timer = 0;
            }
        } else if self.food <= 0 {
            self.food_timer += 1;
            if self.food_timer >= 80 {
                self.food_timer = 0;
                return self.health > 10.0
                    || difficulty == HARD
                    || self.health > 1.0 && difficulty == NORMAL;
            }
        } else {
            self.food_timer = 0;
        }
        false
    }

    /// Мирная сложность сама возвращает здоровье и сытость.
    fn pamper(&mut self) {
        self.age += 1;
        if self.age.is_multiple_of(20) {
            self.heal(1.0);
            if self.saturation < 20.0 {
                self.saturation += 1.0;
            }
        }
        if self.age.is_multiple_of(10) && self.needs_food() {
            self.food += 1;
        }
    }

    /// Последним обидел игрока тот, чье имя под ключом перевода `key`.
    pub(super) fn remember(&mut self, key: &str, now: i64) {
        self.remember_named(Text::translate(key, Vec::new()), now);
    }

    /// Обидчик с готовым именем: существо с биркой.
    pub(super) fn remember_named(&mut self, name: Text, now: i64) {
        self.foe = Some(Foe {
            name,
            weapon: None,
            at: now,
        });
    }

    /// Ключ сообщения о смерти и подстановки после имени погибшего
    /// (`CombatTracker.getDeathMessage`).
    fn epitaph(&self, cause: Cause, now: i64) -> (String, Vec<Text>) {
        let foe = self.foe.as_ref().filter(|f| now - f.at <= COMBAT_FORGOTTEN);
        // имя обидчика и, если оно подписано, его оружие
        let named = |key: String, foe: &Foe| {
            let mut parts = vec![foe.name.clone()];
            let key = match &foe.weapon {
                Some(weapon) => {
                    parts.push(weapon.clone());
                    format!("{key}.item")
                }
                None => key,
            };
            (key, parts)
        };
        let plain = |key: String| match foe {
            Some(foe) => (format!("{key}.player"), vec![foe.name.clone()]),
            None => (key, Vec::new()),
        };
        if cause != Cause::Fall {
            let key = format!("death.attack.{}", cause.message());
            return match foe {
                Some(foe) if cause.has_killer() => named(key, foe),
                _ => plain(key),
            };
        }
        // самое высокое падение и то, что было перед ним
        let mut highest = 0.0;
        let mut before = None;
        for (i, &(hit, fall)) in self.log.iter().enumerate() {
            if hit.is_fall() && fall > highest {
                highest = fall;
                before = Some(self.log[i.saturating_sub(1)].0);
            }
        }
        match before {
            Some(push) if highest > DEADLY_FALL && push.is_fall() => {
                ("death.fell.accident.generic".into(), Vec::new())
            }
            Some(push) if highest > DEADLY_FALL => match foe {
                Some(foe) if push.has_killer() => named("death.fell.assist".into(), foe),
                _ => ("death.fell.killer".into(), Vec::new()),
            },
            _ => plain("death.attack.fall".into()),
        }
    }
}

/// `CombatRules.getDamageAfterAbsorb`.
pub(super) fn after_armor(damage: f32, armor: f32, toughness: f32, breach: f32) -> f32 {
    let weakening = 2.0 + toughness / 4.0;
    let armor = (armor - damage / weakening).clamp(armor * 0.2, 20.0);
    damage * (1.0 - (armor / 25.0 + breach).clamp(0.0, 1.0))
}

/// `CombatRules.getDamageAfterMagicAbsorb`.
fn after_protection(damage: f32, protection: f32) -> f32 {
    damage * (1.0 - protection.clamp(0.0, 20.0) / 25.0)
}

/// Что вокруг тела игрока.
#[derive(Default)]
pub(super) struct Surroundings {
    pub water: bool,
    lava: bool,
    /// Урон огня и костра в клетках тела.
    fire: Option<f32>,
    campfire: Option<f32>,
    cactus: bool,
    bush: bool,
    suffocating: bool,
    hot_floor: bool,
    /// Котел с водой или снегом под ногами: горящего он тушит.
    cauldron: Option<(i32, i32, i32)>,
}

impl Game<'_> {
    /// Уязвим ли игрок сейчас (`Player.isInvulnerableTo`).
    fn vulnerable(&self, id: u64, cause: Cause) -> bool {
        let rules = &self.shared.rules;
        let allowed = match cause {
            _ if cause.is_drowning() => rules.on(Rule::DrowningDamage),
            _ if cause.is_fall() => rules.on(Rule::FallDamage),
            Cause::Campfire | Cause::HotFloor if self.cool_soles(id) => false,
            _ if cause.is_fire() => rules.on(Rule::FireDamage),
            _ => true,
        };
        allowed
            && self.players.get(&id).is_some_and(|p| {
                let immortal = matches!(p.game_mode, CREATIVE | SPECTATOR);
                p.vitals.alive()
                    && !p.won
                    && (cause.bypasses_invulnerability() || !immortal && p.vitals.loading == 0)
            })
    }

    /// Урон без обидчика; `true`, если он прошел.
    pub(super) fn hurt(
        &mut self,
        id: u64,
        cause: Cause,
        amount: f32,
        service: &ChunkService,
    ) -> bool {
        let Some(fresh) = self.strike(id, cause, amount, None, service) else {
            return false;
        };
        // `markHurt`: клиент получает скорость, которую сервер за ним числит. Толчок взрыва
        // уходит своим пакетом, захлебывание не толкает вовсе
        if fresh && cause != Cause::Drown && !cause.is_explosion() {
            self.send_motion(id);
        }
        true
    }

    /// `hurtServer`: урон с учетом передышки после прошлого удара. `None`, если он не прошел,
    /// иначе был ли это новый удар, а не добавка к прошлому. Скорость после толчка рассылает
    /// зовущий.
    pub(super) fn strike(
        &mut self,
        id: u64,
        cause: Cause,
        amount: f32,
        attacker: Option<Attacker>,
        service: &ChunkService,
    ) -> Option<bool> {
        if !self.vulnerable(id, cause) {
            return None;
        }
        if let Some(by) = attacker.and_then(|a| a.id)
            && !self.may_harm(by, id)
        {
            return None;
        }
        // волки заступаются за хозяина перед тем, кто его бьет
        if let Some(foe) = attacker.filter(|a| a.id.is_none()) {
            self.call_wolves(id, foe.entity);
        }
        let fireproof =
            |p: &super::Player| self.amplifier(p, "minecraft:fire_resistance").is_some();
        if cause.is_fire() && self.players.get(&id).is_some_and(fireproof) {
            return None;
        }
        // урон будит
        self.wake(id, true, service);
        if let Some(attacker) = attacker
            && let Some(player) = self.players.get_mut(&id)
        {
            player.vitals.struck = Some((attacker.entity, self.game_time));
        }
        let by = attacker.and_then(|a| a.id).and_then(|by| self.players.get(&by));
        if let Some(by) = by.map(|p| p.name.clone())
            && let Some(player) = self.players.get_mut(&id)
        {
            player.vitals.credit = Some((by, self.game_time));
        }
        let amount = amount.max(0.0);
        let parried = self.parry(id, cause, amount, attacker);
        self.damage_stat(id, "damage_blocked_by_shield", parried);
        let by = attacker.and_then(|a| a.id);
        let damage = self.damage_of(by, Some(cause.kind()), amount, parried > 0.0);
        self.achieve(id, Event::Harmed(damage));
        if let Some(by) = by.filter(|&by| by != id) {
            let damage = self.damage_of(Some(by), Some(cause.kind()), amount, parried > 0.0);
            self.achieve(by, Event::Hurt(damage));
        }
        let amount = amount - parried;
        // принятый щитом целиком удар не считается ударом: ни боли, ни толчка клиенту
        let landed = parried <= 0.0 || amount > 0.0;
        let player = self.players.get_mut(&id)?;
        let vitals = &mut player.vitals;
        let fresh = vitals.invulnerable <= INVULNERABLE / 2;
        let amount = if fresh {
            vitals.last_hurt = amount;
            vitals.invulnerable = INVULNERABLE;
            amount
        } else {
            if amount <= vitals.last_hurt {
                return None;
            }
            let more = amount - vitals.last_hurt;
            vitals.last_hurt = amount;
            more
        };
        if amount > 0.0 || parried <= 0.0 {
            // пролом есть только у оружия в руке бьющего
            let by = attacker.and_then(|a| a.id).filter(|_| cause == Cause::Attack);
            let breach = by.map_or(0.0, |by| self.breach(by));
            self.wound(id, cause, amount, breach);
        }
        let dead = self
            .players
            .get(&id)
            .is_some_and(|p| p.vitals.health <= 0.0);
        if fresh {
            if parried > 0.0 {
                self.shield_thud(id);
            } else {
                self.show_damage(id, cause, attacker.map(|a| a.entity));
            }
            if let Some(attacker) = attacker {
                self.repel(id, attacker.position, parried <= 0.0);
            }
        }
        // спасенный тотемом не кричит и не умирает
        let saved = dead && !cause.bypasses_invulnerability() && self.cheat_death(id);
        if fresh && !saved {
            self.cry(id, cause, dead);
        }
        if dead && !saved {
            self.die(id, cause);
        }
        landed.then_some(fresh)
    }

    /// `checkTotemDeathProtection`: тотем в любой руке тратится вместо жизни.
    fn cheat_death(&mut self, id: u64) -> bool {
        let shared = self.shared;
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let hands = [HOTBAR + player.held, super::actions::OFFHAND];
        let found = hands.into_iter().find_map(|slot| {
            let item = player.inventory[slot].as_ref()?.item;
            shared
                .item_table
                .protection(item)
                .map(|list| (slot, list))
        });
        let Some((slot, list)) = found else {
            return false;
        };
        let totem = player.inventory[slot].as_ref().map_or(0, |s| s.item);
        player.vitals.health = 1.0;
        let entity = player.entity_id;
        // тратится и в творческом
        let stack = player.inventory[slot].take();
        player.inventory[slot] = stack.filter(|s| s.count > 1).map(|mut s| {
            s.count -= 1;
            s
        });
        self.send_inventory(id);
        self.apply_consumes(id, list);
        let packet = play::entity_event(entity, TOTEM_EVENT);
        if let Some(player) = self.players.get(&id) {
            player.out.packet(packet.clone());
        }
        self.send_to_watchers(id, &packet);
        self.achieve(id, Event::UsedTotem(totem));
        true
    }

    /// `actuallyHurt`: броня и зачарования смягчают удар, остаток отнимает здоровье.
    fn wound(&mut self, id: u64, cause: Cause, mut amount: f32, breach: f32) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let shared = self.shared;
        let mut armor = 0.0;
        let mut toughness = 0.0;
        let mut protection = 0;
        let mut worn = Vec::new();
        for slot in ARMOR {
            let Some(stack) = &player.inventory[slot] else {
                continue;
            };
            if let Some(guard) = shared.item_table.armor(stack.item)
                && guard.slot == slot
            {
                armor += guard.armor;
                toughness += guard.toughness;
                if guard.wears {
                    worn.push(slot);
                }
            }
            let enchantments = shared.loot.enchantments(stack);
            for (name, level) in enchantments
                .into_iter()
                .filter(|_| !cause.bypasses_enchantments())
            {
                protection += match name.as_str() {
                    "minecraft:protection" if !cause.bypasses_invulnerability() => level,
                    "minecraft:fire_protection" if cause.is_fire() => level * 2,
                    "minecraft:blast_protection" if cause.is_explosion() => level * 2,
                    "minecraft:projectile_protection" if cause.is_projectile() => level * 2,
                    "minecraft:feather_falling" if cause.is_fall() => level * 3,
                    _ => 0,
                };
            }
        }
        if !cause.bypasses_armor() {
            let lost = (amount / 4.0).max(1.0) as i32;
            for slot in worn {
                self.wear(id, slot, lost);
            }
            amount = after_armor(amount, armor, toughness, breach);
        }
        // голод мимо эффектов и чар
        if cause != Cause::Starve {
            let resistance = self
                .players
                .get(&id)
                .and_then(|p| self.amplifier(p, "minecraft:resistance"));
            if let Some(level) = resistance.filter(|_| !cause.bypasses_resistance()) {
                let left = 25 - 5 * (level + 1);
                let before = amount;
                amount = (amount * left as f32 / 25.0).max(0.0);
                self.damage_stat(id, "damage_resisted", before - amount);
            }
            amount = after_protection(amount, protection as f32);
        }
        let now = self.game_time;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let vitals = &mut player.vitals;
        // сначала тратятся желтые сердца
        let absorbed = amount.min(vitals.absorption);
        vitals.absorption -= absorbed;
        amount -= absorbed;
        if amount == 0.0 {
            return self.damage_stat(id, "damage_absorbed", absorbed);
        }
        vitals.exhaust(cause.exhaustion());
        if now - vitals.hit_at > COMBAT_FORGOTTEN {
            vitals.log.clear();
        }
        vitals.hit_at = now;
        vitals.log.push((cause, vitals.fall));
        vitals.health = (vitals.health - amount).max(0.0);
        self.damage_stat(id, "damage_absorbed", absorbed);
        self.damage_stat(id, "damage_taken", amount);
    }

    /// Крик боли или смерти для окружающих: у себя клиент играет его сам по `damage_event`.
    fn cry(&mut self, id: u64, cause: Cause, dead: bool) {
        let Some(at) = self.players.get(&id).map(|p| p.position) else {
            return;
        };
        let sound = match cause {
            _ if dead => "minecraft:entity.player.death",
            Cause::Drown => "minecraft:entity.player.hurt_drown",
            Cause::BerryBush => "minecraft:entity.player.hurt_sweet_berry_bush",
            Cause::Thorns => "minecraft:enchant.thorns.hit",
            _ if cause.is_fire() => "minecraft:entity.player.hurt_on_fire",
            _ => "minecraft:entity.player.hurt",
        };
        let pitch = (self.random.next_float() - self.random.next_float()) * 0.2 + 1.0;
        self.sound_at(at, sound, 1.0, pitch, Some(id));
    }

    /// Вспышка и звук боли у самого игрока и у зрителей.
    fn show_damage(&self, id: u64, cause: Cause, source: Option<i32>) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Ok(kind) = self.shared.registries.id("damage_type", cause.kind()) else {
            return;
        };
        let packet = play::damage_event(player.entity_id, kind, source);
        player.out.packet(packet.clone());
        self.send_to_watchers(id, &packet);
    }

    /// `ServerPlayer.die`: сообщение, вещи на землю, экран смерти.
    fn die(&mut self, id: u64, cause: Cause) {
        // открытое окно закрывается раньше, чтобы вещи из него тоже выпали
        self.drop_window(id);
        let now = self.game_time;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let block = player.position.map(|v| v.floor() as i32);
        player.death = Some((self.dimension.id, (block[0], block[1], block[2])));
        player.vitals.dead = Some(0);
        player.vitals.health = 0.0;
        player.vitals.fire = -FIRE_GRACE;
        player.vitals.eating = None;
        player.digging = Default::default();
        let (mut key, extra) = player.vitals.epitaph(cause, now);
        let (name, uuid) = (player.name.clone(), player.uuid);
        let shown_name = self.team_name(&name, Text::literal(name.clone()));
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let mut parts: Vec<Text> = vec![shown_name];
        // у этой смерти особое сообщение с припиской в скобках
        if cause == Cause::BadRespawn {
            let link = Text::translate(format!("{key}.link"), Vec::new());
            key.push_str(".message");
            let link = Text::translate("chat.square_brackets", vec![link]);
            parts.push(link.linked(&DESIGN_BUG));
        } else {
            parts.extend(extra);
        }
        let shown = self.shared.rules.on(Rule::ShowDeathMessages);
        let message = if shown {
            Text::translate(key, parts)
        } else {
            Text::literal("")
        };
        let entity = player.entity_id;
        player
            .out
            .packet(play::player_combat_kill(entity, &message));
        let carried = player.carried.take();
        // итог крафта не вещь: он появляется из сетки
        player.inventory[0] = None;
        let mut spilled: Vec<Stack> = Vec::new();
        if !self.shared.rules.on(Rule::KeepInventory) {
            let loot = &self.shared.loot;
            // проклятые утратой исчезают вместе с хозяином
            let vanishes = |stack: &Stack| {
                let curse = "minecraft:vanishing_curse";
                loot.enchantments(stack)
                    .iter()
                    .any(|(name, _)| name == curse)
            };
            spilled.extend(player.inventory.iter_mut().filter_map(Option::take));
            spilled.retain(|stack| !vanishes(stack));
        }
        spilled.extend(carried);
        for stack in spilled {
            self.scatter(id, stack);
        }
        if !self.shared.rules.on(Rule::KeepInventory)
            && let Some(player) = self.players.get(&id)
            && player.game_mode != SPECTATOR
        {
            let (at, reward) = (player.position, player.xp.reward());
            self.award(at, reward);
        }
        self.send_inventory(id);
        let fallen = play::entity_event(entity, DEATH_EVENT);
        self.send_to_watchers(id, &fallen);
        if shown {
            self.announce_death(&name, uuid, &message);
        }
        let killer = self.players.get(&id).and_then(|p| p.vitals.credit.as_ref());
        let killer = killer
            .filter(|(_, at)| now - at <= CREDIT)
            .map(|(by, _)| by.clone());
        self.score_death(&name, killer.as_deref());
        let struck = self.players.get(&id).and_then(|p| p.vitals.struck);
        let recent = struck.filter(|(_, at)| now - at <= CREDIT);
        self.death_stats(id, killer.as_deref(), recent.map(|(entity, _)| entity));
        if let Some(seen) = struck
            .filter(|(_, at)| now - at <= CREDIT)
            .and_then(|(entity, _)| self.seen_mob(entity))
        {
            self.achieve(id, Event::KilledBy(seen.subject()));
        }
        self.report_vitals(id);
    }

    /// Вода, лава, огонь и колючки вокруг тела.
    pub(super) fn surroundings(&self, id: u64) -> Surroundings {
        let mut around = Surroundings::default();
        let Some(player) = self.players.get(&id) else {
            return around;
        };
        let blocks = &self.shared.world.blocks;
        let [x, y, z] = player.position;
        let (width, height) = player.size();
        let half = width / 2.0;
        let cell = |v: f64| v.floor() as i32;
        let span = |low: f64, high: f64| cell(low + 0.001)..=cell(high - 0.001);
        for cx in span(x - half, x + half) {
            for cz in span(z - half, z + half) {
                for cy in span(y, y + height) {
                    let state = self.block((cx, cy, cz));
                    if let Some(fluid) = Fluid::of(blocks, state) {
                        let above = Fluid::of(blocks, self.block((cx, cy + 1, cz)));
                        let level = if above.is_some_and(|a| a.lava == fluid.lava) {
                            1.0
                        } else {
                            f64::from(f32::from(fluid.amount) / 9.0)
                        };
                        if f64::from(cy) + level > y + 0.001 {
                            around.lava |= fluid.lava;
                            around.water |= !fluid.lava;
                        }
                    }
                    let lit = || blocks.reg.property(state, "lit") == Some("true");
                    match blocks.reg.name(state) {
                        "minecraft:fire" => around.fire = around.fire.or(Some(1.0)),
                        "minecraft:soul_fire" => around.fire = Some(2.0),
                        "minecraft:campfire" if lit() => {
                            around.campfire = around.campfire.or(Some(1.0));
                        }
                        "minecraft:soul_campfire" if lit() => around.campfire = Some(2.0),
                        "minecraft:cactus" => around.cactus = true,
                        "minecraft:lava_cauldron" => around.lava = true,
                        "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
                            around.cauldron = Some((cx, cy, cz));
                        }
                        "minecraft:sweet_berry_bush" => {
                            around.bush |= blocks.reg.property(state, "age") != Some("0");
                        }
                        _ => {}
                    }
                }
            }
        }
        if player.on_ground && !player.sneaking {
            let under = self.block((cell(x), cell(y - 0.2), cell(z)));
            around.hot_floor = blocks.reg.name(under) == "minecraft:magma_block";
        }
        // спящий в стене не задыхается (`isInWall`)
        if player.lying() {
            return around;
        }
        let eyes = y + player.eye_height();
        let reach = 0.8 * HALF_WIDTH;
        for cx in cell(x - reach)..=cell(x + reach) {
            for cz in cell(z - reach)..=cell(z + reach) {
                let state = self.block((cx, cell(eyes), cz));
                around.suffocating |= blocks.flags(state) & flag::SUFFOCATING != 0;
            }
        }
        around
    }

    /// Раз в тик для каждого живого игрока: воздух, огонь, колючки, голод и еда.
    pub(super) fn tick_vitals(&mut self, service: &ChunkService) {
        let ids: Vec<u64> = self.players.keys().copied().collect();
        for id in ids {
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            if let Some(since) = &mut player.vitals.dead {
                *since += 1;
                // вошедший мертвым должен увидеть экран смерти
                self.report_vitals(id);
                self.score_vitals(id);
                continue;
            }
            if player.won || player.teleport.is_some() {
                continue;
            }
            let vitals = &mut player.vitals;
            vitals.loading = (vitals.loading - 1).max(0);
            vitals.invulnerable = (vitals.invulnerable - 1).max(0);
            if let Some((_, grace)) = &mut vitals.impulse {
                *grace = (*grace - 1).max(0);
            }
            if player.game_mode != SPECTATOR {
                self.breathe(id, service);
                self.burn(id, service);
                self.starve(id, service);
                self.tick_effects(id, service);
                self.soul_tick(id);
                self.chew(id, service);
            }
            self.fall_out(id, service);
            self.border_damage(id, service);
            self.combat_tick(id);
            self.crossbow_tick(id);
            self.brush_tick(id, service);
            self.spy_tick(id);
            self.spin_tick(id, service);
            self.charge_tick(id, service);
            self.watch_gear(id);
            self.report_vitals(id);
            self.score_vitals(id);
        }
    }

    fn breathe(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let [x, y, z] = player.position;
        let eyes = y + player.eye_height();
        let at = (x.floor() as i32, eyes.floor() as i32, z.floor() as i32);
        let under_water = self.eyes_in_water(player)
            && self.shared.world.blocks.reg.name(self.block(at)) != "minecraft:bubble_column";
        let respiration = player.inventory[*ARMOR.start()].as_ref().map_or(0, |s| {
            let all = self.shared.loot.enchantments(s);
            all.iter()
                .find(|e| e.0 == "minecraft:respiration")
                .map_or(0, |e| e.1)
        });
        let saved = respiration > 0 && {
            let kept = f64::from(respiration + 1);
            self.random.next_double() >= 1.0 / kept
        };
        let lungs = ["minecraft:water_breathing", "minecraft:conduit_power"]
            .iter()
            .any(|name| self.amplifier(player, name).is_some());
        let nautilus = self
            .amplifier(player, "minecraft:breath_of_the_nautilus")
            .is_some();
        let immortal = player.game_mode == CREATIVE;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let vitals = &mut player.vitals;
        if under_water && !immortal && !lungs && !nautilus {
            if !saved {
                vitals.air -= 1;
            }
            if vitals.air <= -20 {
                vitals.air = 0;
                self.hurt(id, Cause::Drown, 2.0, service);
            }
        } else if vitals.air < MAX_AIR && (!nautilus || lungs || !under_water) {
            vitals.air = (vitals.air + 4).min(MAX_AIR);
        }
    }

    /// Огонь на игроке и все, что жжет и колет его из клеток вокруг.
    fn burn(&mut self, id: u64, service: &ChunkService) {
        let around = self.surroundings(id);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let creative = player.game_mode == CREATIVE;
        let at = player.position;
        let vitals = &mut player.vitals;
        // куст колет только идущих
        let moved =
            (at[0] - vitals.last[0]).abs() >= 0.003 || (at[2] - vitals.last[2]).abs() >= 0.003;
        vitals.last = at;
        if creative {
            vitals.fire = -FIRE_GRACE;
        } else if vitals.fire > 0 {
            let flare = vitals.fire % 20 == 0 && !around.lava;
            vitals.fire -= 1;
            if flare {
                self.hurt(id, Cause::OnFire, 1.0, service);
            }
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let vitals = &mut player.vitals;
        let touched = around.lava || around.fire.is_some();
        if around.water {
            vitals.fire = vitals.fire.min(0);
        } else if around.lava && !creative {
            vitals.fire = vitals.fire.max(vitals.ignited(15 * 20));
        } else if around.fire.is_some() && !creative {
            if vitals.fire < 0 {
                vitals.fire += 1;
            } else {
                vitals.fire += self.random.next_int_between_inclusive(1, 2);
            }
            if vitals.fire >= 0 {
                vitals.fire = vitals.fire.max(vitals.ignited(8 * 20));
            }
        }
        if !touched && vitals.fire <= 0 {
            vitals.fire = -FIRE_GRACE;
        }
        if let Some(pos) = around.cauldron.filter(|_| vitals.fire > 0) {
            vitals.fire = -FIRE_GRACE;
            self.quench(pos, service);
        }
        let contacts = [
            around.lava.then_some((Cause::Lava, 4.0)),
            around.fire.map(|d| (Cause::InFire, d)),
            around.campfire.map(|d| (Cause::Campfire, d)),
            around.cactus.then_some((Cause::Cactus, 1.0)),
            (around.bush && moved).then_some((Cause::BerryBush, 1.0)),
            around.hot_floor.then_some((Cause::HotFloor, 1.0)),
            around.suffocating.then_some((Cause::InWall, 1.0)),
        ];
        for (cause, amount) in contacts.into_iter().flatten() {
            self.hurt(id, cause, amount, service);
        }
    }

    fn starve(&mut self, id: u64, service: &ChunkService) {
        let difficulty = self.shared.difficulty();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if !player.vitals.alive() {
            return;
        }
        let regenerates = self.shared.rules.on(Rule::NaturalHealthRegeneration);
        if difficulty == PEACEFUL && regenerates {
            player.vitals.pamper();
        }
        if player.vitals.hunger(difficulty, regenerates) {
            self.hurt(id, Cause::Starve, 1.0, service);
        }
    }

    /// Ниже мира на 64 блока начинается пустота.
    fn fall_out(&mut self, id: u64, service: &ChunkService) {
        let floor = f64::from(self.dimension.vert.min_y - 64);
        if self.players.get(&id).is_some_and(|p| p.position[1] < floor) {
            self.hurt(id, Cause::OutOfWorld, 4.0, service);
        }
    }

    pub(super) fn report_vitals(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        super::experience::report(player);
        let flags = super::entities::flags(player);
        let vitals = &mut player.vitals;
        let now = (vitals.health, vitals.food, vitals.saturation == 0.0);
        if vitals.sent != Some(now) {
            vitals.sent = Some(now);
            player
                .out
                .packet(play::set_health(now.0, now.1, vitals.saturation));
        }
        let now = (vitals.air, vitals.on_fire());
        if vitals.sent_air != now {
            vitals.sent_air = now;
            let data = [EntityData::Air(now.0), EntityData::SharedFlags(flags)];
            player
                .out
                .packet(play::set_entity_data(player.entity_id, &data));
        }
        self.report_effects(id);
    }

    /// Игрок пришел ногами в `to` из `from`: копится или кончается падение и тратится еда.
    pub(super) fn moved(
        &mut self,
        id: u64,
        from: [f64; 3],
        was_on_ground: bool,
        service: &ChunkService,
    ) {
        self.glide_into_wall(id, from, service);
        let cell = |at: [f64; 3]| at.map(|v| v.floor() as i32);
        if self
            .players
            .get(&id)
            .is_some_and(|p| cell(p.position) != cell(from))
        {
            self.frost_walk(id, service);
        }
        let around = self.surroundings(id);
        let under_water = self.players.get(&id).is_some_and(|p| self.eyes_in_water(p));
        self.movement_stats(id, from, was_on_ground, (around.water, under_water));
        let lift = self.players.get(&id).map(|p| {
            let boost = self.amplifier(p, "minecraft:jump_boost");
            0.42 + 0.1 * boost.map_or(0.0, |a| f64::from(a + 1))
        });
        if let Some(player) = self.players.get_mut(&id) {
            let (to, on_ground) = (player.position, player.on_ground);
            let held = player.flying || around.water;
            player.combat.travel(from, to, on_ground, held);
            if was_on_ground && !on_ground && to[1] > from[1] {
                let yaw = player.sprinting.then_some(player.rotation.0);
                player.combat.jump(lift.unwrap_or(0.42), yaw);
            }
        }
        let floating = self.players.get(&id).is_some_and(|p| {
            ["minecraft:slow_falling", "minecraft:levitation"]
                .iter()
                .any(|name| self.amplifier(p, name).is_some())
        });
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if matches!(player.game_mode, CREATIVE | SPECTATOR) || !player.vitals.alive() {
            player.vitals.fall = 0.0;
            return;
        }
        let to = player.position;
        let [dx, dy, dz] = [0, 1, 2].map(|i| to[i] - from[i]);
        let on_ground = player.on_ground;
        let vitals = &mut player.vitals;

        // `checkMovementStatistics`: плавание и бег тратят еду
        let flat = (dx * dx + dz * dz).sqrt() as f32;
        if under_water {
            vitals.exhaust(0.01 * (dx * dx + dy * dy + dz * dz).sqrt() as f32);
        } else if around.water {
            vitals.exhaust(0.01 * flat);
        } else if on_ground && player.sprinting {
            vitals.exhaust(0.1 * flat);
        }
        if was_on_ground && !on_ground && dy > 0.0 {
            vitals.exhaust(if player.sprinting { 0.2 } else { 0.05 });
        }

        if around.water {
            vitals.fall = 0.0;
            return;
        }
        if floating {
            vitals.fall = 0.0;
        }
        if dy < 0.0 && !floating {
            vitals.fall -= dy;
        }
        // пологий полет не копит высоту (`checkFallDistanceAccumulation`)
        if player.gliding && dy > -0.5 && vitals.fall > 1.0 {
            vitals.fall = 1.0;
        }
        if around.lava {
            vitals.fall *= 0.5;
        }
        if on_ground && vitals.fall > 0.0 {
            self.land(id, service);
        }
        let held = on_ground || dy > 0.0 || self.climbable(to);
        if held && let Some(player) = self.players.get_mut(&id) {
            player.vitals.fall = 0.0;
        }
    }

    pub(super) fn climbable(&self, [x, y, z]: [f64; 3]) -> bool {
        let at = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        matches!(
            self.shared.world.blocks.reg.name(self.block(at)),
            "minecraft:ladder"
                | "minecraft:vine"
                | "minecraft:weeping_vines"
                | "minecraft:weeping_vines_plant"
                | "minecraft:twisting_vines"
                | "minecraft:twisting_vines_plant"
                | "minecraft:cave_vines"
                | "minecraft:cave_vines_plant"
                | "minecraft:scaffolding"
                | "minecraft:cobweb"
        )
    }

    /// Клетка, на которой стоят ноги.
    pub(super) fn footing(&self, [x, y, z]: [f64; 3]) -> Pos {
        let y = (y - 0.2).floor() as i32;
        let centre = (x.floor() as i32, y, z.floor() as i32);
        let corners = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(sx, sz)| {
            let x = (x + sx * HALF_WIDTH).floor() as i32;
            (x, y, (z + sz * HALF_WIDTH).floor() as i32)
        });
        let blocks = &self.shared.world.blocks;
        std::iter::once(centre)
            .chain(corners)
            .find(|&pos| !blocks.is_air_state(self.block(pos)))
            .unwrap_or(centre)
    }

    /// `Block.fallOn`: приземление, смягченное или усиленное блоком под ногами.
    fn land(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let fall = player.vitals.fall;
        let sneaking = player.sneaking;
        let pos = self.footing(player.position);
        let state = self.block(pos);
        let reg = &self.shared.world.blocks.reg;
        let name = reg.name(state);
        let tip_up = || {
            reg.property(state, "vertical_direction") == Some("up")
                && reg.property(state, "thickness") == Some("tip")
        };
        let (cause, fall, scale) = match name {
            "minecraft:hay_block" | "minecraft:honey_block" => (Cause::Fall, fall, 0.2),
            "minecraft:slime_block" if !sneaking => return,
            "minecraft:powder_snow" => return,
            "minecraft:pointed_dripstone" if tip_up() => (Cause::Stalagmite, fall + 2.5, 2.0),
            _ if name.ends_with("_bed") => (Cause::Fall, fall * 0.5, 1.0),
            _ => (Cause::Fall, fall, 1.0),
        };
        // `causeFallDamage`: высота от двух блоков идет в статистику
        let height = fall;
        let mut fall = fall;
        // подброшенному засчитывается только то, что ниже места толчка
        let mut spent = false;
        if let Some((at, grace)) = player.vitals.impulse {
            fall = fall.min(at - player.position[1]);
            spent = fall <= 0.0 || grace == 0;
        }
        let damage = ((fall + 1.0e-6 - player.vitals.safe_fall) * scale).floor();
        if (spent || damage > 0.0)
            && let Some(player) = self.players.get_mut(&id)
        {
            player.vitals.impulse = None;
        }
        if height >= 2.0 {
            self.award_custom(id, "fall_one_cm", (height * 100.0).round() as i32);
        }
        if damage > 0.0 {
            self.hurt(id, cause, damage as f32, service);
        }
    }

    /// Поджигает игрока на `ticks` тиков (`igniteForTicks`).
    pub(super) fn ignite_player(&mut self, id: u64, ticks: i32) {
        if let Some(player) = self.players.get_mut(&id)
            && !matches!(player.game_mode, CREATIVE | SPECTATOR)
        {
            let lit = player.vitals.ignited(ticks);
            player.vitals.fire = player.vitals.fire.max(lit);
        }
    }

    /// Щелчок едой: можно ли начать есть и чем.
    pub(super) fn start_eating(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(stack) = &player.inventory[slot] else {
            return false;
        };
        let Some(meal) = self.shared.item_table.meal(stack.item) else {
            return false;
        };
        let hungry = player.game_mode == CREATIVE || player.vitals.needs_food();
        if !(meal.food.is_none() || meal.always || hungry) || !player.vitals.alive() {
            return false;
        }
        // пока идет перезарядка, щелчок пропадает
        if player.combat.cooling(stack.item) {
            return true;
        }
        let eating = Eating {
            slot,
            item: stack.item,
            left: meal.ticks,
        };
        if let Some(player) = self.players.get_mut(&id) {
            player.vitals.eating = Some(eating);
        }
        true
    }

    /// Жует дальше, а дожевав, получает сытость, эффекты и остатки посуды.
    fn chew(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(mut eating) = player.vitals.eating else {
            return;
        };
        let held = HOTBAR + player.held;
        // сменил предмет в руке: есть перестал
        let same = player.inventory[eating.slot]
            .as_ref()
            .is_some_and(|s| s.item == eating.item);
        if !same || eating.slot != held && eating.slot != super::actions::OFFHAND {
            player.vitals.eating = None;
            return;
        }
        eating.left -= 1;
        player.vitals.eating = Some(eating);
        if eating.left > 0 {
            return;
        }
        player.vitals.eating = None;
        let Some(meal) = self.shared.item_table.meal(eating.item) else {
            return;
        };
        if let Some((nutrition, saturation)) = meal.food {
            player.vitals.eat(nutrition, saturation);
        }
        // `ITEM_USE_FINISHED`: клиент доигрывает поедание
        player.out.packet(play::entity_event(player.entity_id, 9));
        let creative = player.game_mode == CREATIVE;
        if let Some(stack) = player.inventory[eating.slot].clone() {
            self.consumed(id, &stack, service);
        }
        if meal.cooldown > 0
            && let Some(player) = self.players.get_mut(&id)
        {
            player.combat.cool(eating.item, meal.cooldown);
            let group = self.shared.item_table.name(eating.item);
            player.out.packet(play::cooldown(group, meal.cooldown));
        }
        // `Consumable.onConsume`
        self.count_stat(id, Kind::Used, eating.item, 1);
        if creative {
            return;
        }
        self.consume(id, eating.slot);
        if let Some(remainder) = meal.remainder {
            self.give_back(id, eating.slot, Stack::new(remainder, 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armor_and_protection_follow_vanilla_formulas() {
        // полный алмазный доспех: 20 брони и 8 прочности
        assert!((after_armor(10.0, 20.0, 8.0, 0.0) - 3.0).abs() < 1e-6);
        // пролом 4 уровня оставляет броне на 60 долей меньше
        assert!((after_armor(10.0, 20.0, 8.0, -0.6) - 9.0).abs() < 1e-5);
        assert!((after_armor(100.0, 20.0, 8.0, 0.0) - 84.0).abs() < 1e-4);
        assert!((after_protection(10.0, 16.0) - 3.6).abs() < 1e-6);
        assert!((after_protection(10.0, 40.0) - 2.0).abs() < 1e-6);
        // защита от снарядов берет свое только со снарядов
        assert!(Cause::Arrow.is_projectile() && Cause::Trident.is_projectile());
        assert!(!Cause::Fall.is_projectile() && !Cause::Attack.is_projectile());
    }

    #[test]
    fn hunger_heals_and_starves() {
        let mut vitals = Vitals {
            health: 10.0,
            ..Vitals::default()
        };
        for _ in 0..10 {
            assert!(!vitals.hunger(NORMAL, true));
        }
        assert_eq!(vitals.health, 10.0 + 5.0 / 6.0);
        let mut starving = Vitals {
            food: 0,
            saturation: 0.0,
            health: 2.0,
            ..Vitals::default()
        };
        let hits = (0..160).filter(|_| starving.hunger(NORMAL, true)).count();
        assert_eq!(hits, 2);
        starving.health = 1.0;
        assert_eq!(
            (0..160).filter(|_| starving.hunger(NORMAL, true)).count(),
            0
        );
    }

    #[test]
    fn a_long_fall_gets_its_own_epitaph() {
        let mut vitals = Vitals {
            log: vec![(Cause::Fall, 30.0)],
            ..Default::default()
        };
        let key = |vitals: &Vitals, cause| vitals.epitaph(cause, 0).0;
        assert_eq!(key(&vitals, Cause::Fall), "death.fell.accident.generic");
        vitals.log = vec![(Cause::Cactus, 0.0), (Cause::Fall, 30.0)];
        assert_eq!(key(&vitals, Cause::Fall), "death.fell.killer");
        vitals.log = vec![(Cause::Fall, 4.0)];
        assert_eq!(key(&vitals, Cause::Fall), "death.attack.fall");
        assert_eq!(key(&vitals, Cause::Lava), "death.attack.lava");
        vitals.foe = Some(Foe {
            name: "Alex".into(),
            weapon: None,
            at: 0,
        });
        assert_eq!(key(&vitals, Cause::Lava), "death.attack.lava.player");
        assert_eq!(key(&vitals, Cause::Attack), "death.attack.player");
        vitals.log = vec![(Cause::Attack, 0.0), (Cause::Fall, 30.0)];
        assert_eq!(key(&vitals, Cause::Fall), "death.fell.assist");
        // давний обидчик забыт
        assert_eq!(
            vitals.epitaph(Cause::Lava, COMBAT_FORGOTTEN + 1).0,
            "death.attack.lava"
        );
    }
}
