//! Облака эффектов (`AreaEffectCloud`): дыхание дракона, взрыв его огненного шара и туманные
//! зелья. Здесь же сам огненный шар (`DragonFireball`) и пузырек дыхания из облака.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::features::level::flag;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkService;

use super::actions::{HOTBAR, OFFHAND};
use super::dragon::{Dragon, HEAD, cos, sin, squared};
use super::projectiles::{Target, enters};
use super::stored::Common;
use super::survival::SPECTATOR;
use super::{Game, chunk_of, ticking};
use crate::effects::Instance;
use crate::items::Stack;
use crate::placement::ray;

pub(super) const CLOUD: &str = "minecraft:area_effect_cloud";
pub(super) const FIREBALL: &str = "minecraft:dragon_fireball";
const CLOUD_HEIGHT: f64 = 0.5;
/// Раз в столько тиков облако накладывает эффекты.
const APPLY_EVERY: i32 = 5;
/// Мгновенный эффект из облака вдвое слабее.
const CLOUD_STRENGTH: f64 = 0.5;
/// Клиент шара и облака не видит дальше этих расстояний.
const CLOUD_TRACKING: f64 = 160.0;
const FIREBALL_TRACKING: f64 = 64.0;
/// Всплеск дыхания при ударе шара.
const BURST_EVENT: i32 = 2006;
const NEUTRAL_SOUNDS: i32 = 6;

pub(super) struct Cloud {
    uuid: u128,
    position: [f64; 3],
    radius: f32,
    age: i32,
    /// Тиков действия, -1 без конца.
    duration: i32,
    wait: i32,
    reapply: i32,
    per_tick: f32,
    on_use: f32,
    duration_on_use: i32,
    effects: Vec<Instance>,
    /// Доля длительности эффектов.
    scale: f32,
    /// Цвет частиц зелья; без него частицы дыхания дракона.
    color: Option<i32>,
    /// Облако дракона: из него набирают дыхание.
    breath: bool,
    owner: Option<u128>,
    /// Кого уже задело и до какого тика не трогать.
    victims: FxHashMap<i32, i32>,
    pub(super) watchers: BTreeSet<u64>,
    /// Радиус и ожидание, что знают клиенты.
    sent: (f32, bool),
}

pub(super) type Clouds = BTreeMap<i32, Cloud>;

pub(super) struct Fireball {
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    owner: Option<u128>,
    age: i32,
    pub(super) watchers: BTreeSet<u64>,
}

pub(super) type Fireballs = BTreeMap<i32, Fireball>;

impl Cloud {
    fn new(uuid: u128, position: [f64; 3], radius: f32, duration: i32) -> Self {
        Self {
            uuid,
            position,
            radius,
            age: 0,
            duration,
            wait: 20,
            reapply: 20,
            per_tick: 0.0,
            on_use: 0.0,
            duration_on_use: 0,
            effects: Vec::new(),
            scale: 1.0,
            color: None,
            breath: false,
            owner: None,
            victims: FxHashMap::default(),
            watchers: BTreeSet::new(),
            sent: (radius, false),
        }
    }

    pub(super) fn position(&self) -> [f64; 3] {
        self.position
    }

    fn waiting(&self) -> bool {
        self.age < self.wait
    }

    fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let r = f64::from(self.radius);
        let [x, y, z] = self.position;
        ([x - r, y, z - r], [x + r, y + CLOUD_HEIGHT, z + r])
    }

    pub(super) fn save(&self, name: impl Fn(i32) -> Option<String>) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: [0.0; 3],
            on_ground: false,
        };
        let mut fields = vec![
            ("Age", Tag::Int(self.age)),
            ("Duration", Tag::Int(self.duration)),
            ("WaitTime", Tag::Int(self.wait)),
            ("ReapplicationDelay", Tag::Int(self.reapply)),
            ("DurationOnUse", Tag::Int(self.duration_on_use)),
            ("RadiusOnUse", Tag::Float(self.on_use)),
            ("RadiusPerTick", Tag::Float(self.per_tick)),
            ("Radius", Tag::Float(self.radius)),
        ];
        if self.breath {
            let particle = Tag::Compound(vec![
                ("type".into(), Tag::String("minecraft:dragon_breath".into())),
                ("power".into(), Tag::Float(1.0)),
            ]);
            fields.push(("custom_particle", particle));
        }
        if let Some(owner) = self.owner {
            let words = [96, 64, 32, 0].map(|shift| (owner >> shift) as i32);
            fields.push(("Owner", Tag::IntArray(words.to_vec())));
        }
        if !self.effects.is_empty() {
            let list = self
                .effects
                .iter()
                .map(|e| e.save(name(e.effect).as_deref()))
                .collect();
            let contents = Tag::Compound(vec![("custom_effects".into(), Tag::List(list))]);
            fields.push(("potion_contents", contents));
        }
        if self.scale != 1.0 {
            fields.push(("potion_duration_scale", Tag::Float(self.scale)));
        }
        common.write(CLOUD, fields)
    }

    /// `effect` дает номер эффекта по имени.
    pub(super) fn load(
        record: &Tag,
        effect: impl Fn(&str) -> Option<i32>,
        color: impl Fn(&[Instance]) -> i32,
    ) -> Option<Self> {
        let common = Common::read(record)?;
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        let float = |name: &str| match record.get(name) {
            Some(&Tag::Float(v)) => Some(v),
            _ => None,
        };
        let radius = float("Radius").unwrap_or(3.0).clamp(0.0, 32.0);
        let duration = number("Duration").unwrap_or(-1);
        let mut cloud = Self::new(common.uuid, common.position, radius, duration);
        cloud.age = number("Age").unwrap_or(0);
        cloud.wait = number("WaitTime").unwrap_or(20);
        cloud.reapply = number("ReapplicationDelay").unwrap_or(20);
        cloud.duration_on_use = number("DurationOnUse").unwrap_or(0);
        cloud.on_use = float("RadiusOnUse").unwrap_or(0.0);
        cloud.per_tick = float("RadiusPerTick").unwrap_or(0.0);
        cloud.scale = float("potion_duration_scale").unwrap_or(1.0);
        cloud.breath = record
            .get("custom_particle")
            .and_then(|p| p.get("type"))
            .and_then(Tag::as_str)
            == Some("minecraft:dragon_breath");
        cloud.owner = match record.get("Owner") {
            Some(Tag::IntArray(words)) if words.len() == 4 => Some(
                words
                    .iter()
                    .fold(0, |all, &word| all << 32 | u128::from(word as u32)),
            ),
            _ => None,
        };
        let list = record
            .get("potion_contents")
            .and_then(|c| c.get("custom_effects"))
            .and_then(Tag::as_list);
        cloud.effects = list
            .into_iter()
            .flatten()
            .filter_map(|tag| {
                let id = effect(tag.get("id")?.as_str()?)?;
                Some(Instance::load(id, tag))
            })
            .collect();
        if !cloud.breath {
            cloud.color = Some(color(&cloud.effects));
        }
        cloud.sent = (cloud.radius, cloud.waiting());
        Some(cloud)
    }
}

impl Fireball {
    pub(super) fn position(&self) -> [f64; 3] {
        self.position
    }

    pub(super) fn watchers(&self) -> &BTreeSet<u64> {
        &self.watchers
    }

    fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let [x, y, z] = self.position;
        ([x - 0.5, y, z - 0.5], [x + 0.5, y + 1.0, z + 0.5])
    }

    pub(super) fn save(&self) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: false,
        };
        let mut fields = vec![("acceleration_power", Tag::Double(0.1))];
        if let Some(owner) = self.owner {
            let words = [96, 64, 32, 0].map(|shift| (owner >> shift) as i32);
            fields.push(("Owner", Tag::IntArray(words.to_vec())));
        }
        common.write(FIREBALL, fields)
    }

    pub(super) fn load(record: &Tag) -> Option<Self> {
        let common = Common::read(record)?;
        let owner = match record.get("Owner") {
            Some(Tag::IntArray(words)) if words.len() == 4 => Some(
                words
                    .iter()
                    .fold(0, |all, &word| all << 32 | u128::from(word as u32)),
            ),
            _ => None,
        };
        Some(Self {
            uuid: common.uuid,
            position: common.position,
            velocity: common.velocity,
            owner,
            age: 0,
            watchers: BTreeSet::new(),
        })
    }
}

impl Game<'_> {
    /// Дракон плюется шаром из пасти в направлении `aim`.
    pub(super) fn spit_fireball(&mut self, dragon: &Dragon, from: [f64; 3], aim: [f64; 3]) {
        let fireball = Fireball {
            uuid: self.new_uuid(),
            position: from,
            velocity: aim.map(|v| v * 0.1),
            owner: Some(dragon.uuid),
            age: 0,
            watchers: BTreeSet::new(),
        };
        let id = self.shared.entity_id();
        self.fireballs.insert(id, fireball);
    }

    /// Дыхание на подиуме: облако перед головой, опущенное до пола.
    pub(super) fn dragon_breathes(&mut self, dragon: &mut Dragon) {
        let head = dragon.parts[HEAD];
        let (dx, dz) = (head[0] - dragon.position[0], head[2] - dragon.position[2]);
        let length = dx.hypot(dz);
        let (dx, dz) = if length < 1.0e-5 {
            (f64::from(sin(dragon.yaw)), f64::from(-cos(dragon.yaw)))
        } else {
            (dx / length, dz / length)
        };
        let (x, z) = (head[0] + dx * 5.0 / 2.0, head[2] + dz * 5.0 / 2.0);
        let start = head[1] + 0.5;
        let data = &self.shared.world.blocks;
        let mut y = start;
        loop {
            let cell = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
            if !data.is_air_state(self.block(cell)) {
                break;
            }
            y -= 1.0;
            if y < 0.0 {
                y = start;
                break;
            }
        }
        let mut cloud = Cloud::new(self.new_uuid(), [x, y.floor() + 1.0, z], 5.0, 200);
        cloud.breath = true;
        cloud.owner = Some(dragon.uuid);
        cloud.scale = 0.25;
        if let Some(harm) = self.shared.effects.id("minecraft:instant_damage") {
            cloud.effects.push(Instance::new(harm, 0, 0));
        }
        dragon.flame = Some(self.add_cloud(cloud));
    }

    fn add_cloud(&mut self, cloud: Cloud) -> i32 {
        let id = self.shared.entity_id();
        self.clouds.insert(id, cloud);
        id
    }

    pub(super) fn remove_cloud(&mut self, id: i32) {
        if let Some(cloud) = self.clouds.remove(&id) {
            self.send_to_all(&cloud.watchers, &play::remove_entities(&[id]));
        }
    }

    /// Туманное зелье разбилось (`ThrownLingeringPotion`).
    pub(super) fn linger(&mut self, at: [f64; 3], owner: Option<u128>, item: &Stack) {
        let mut cloud = Cloud::new(self.new_uuid(), at, 3.0, 600);
        cloud.owner = owner;
        cloud.wait = 10;
        cloud.on_use = -0.5;
        cloud.per_tick = -3.0 / 600.0;
        cloud.effects = self.potion_effects(item);
        // `potion_duration_scale` туманного зелья
        cloud.scale = 0.25;
        cloud.color = Some(self.potion_color(item));
        self.add_cloud(cloud);
    }

    pub(super) fn tick_clouds(&mut self, service: &ChunkService) {
        if self.clouds.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.clouds.keys().copied().collect();
        for id in ids {
            let Some(mut cloud) = self.clouds.remove(&id) else {
                continue;
            };
            let live = self.running && ticking(&self.slots, chunk_of(cloud.position));
            if live && !self.tick_cloud(&mut cloud, service) {
                self.send_to_all(&cloud.watchers, &play::remove_entities(&[id]));
                continue;
            }
            self.sync_cloud(id, &mut cloud);
            self.clouds.insert(id, cloud);
        }
    }

    /// `false`, когда облако рассеялось.
    fn tick_cloud(&mut self, cloud: &mut Cloud, service: &ChunkService) -> bool {
        cloud.age += 1;
        if cloud.duration != -1 && cloud.age - cloud.wait >= cloud.duration {
            return false;
        }
        if cloud.waiting() {
            return true;
        }
        if cloud.per_tick != 0.0 {
            cloud.radius += cloud.per_tick;
            if cloud.radius < 0.5 {
                return false;
            }
        }
        if cloud.age % APPLY_EVERY != 0 {
            return true;
        }
        let age = cloud.age;
        cloud.victims.retain(|_, until| age < *until);
        if cloud.effects.is_empty() {
            cloud.victims.clear();
            return true;
        }
        let (low, high) = cloud.bounds();
        let mut near: Vec<(i32, Target, [f64; 3])> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let (width, height) = p.size();
                let half = width / 2.0;
                let [x, y, z] = p.position;
                p.game_mode != SPECTATOR
                    && !p.won
                    && p.vitals.alive()
                    && x - half < high[0]
                    && x + half > low[0]
                    && y < high[1]
                    && y + height > low[1]
                    && z - half < high[2]
                    && z + half > low[2]
            })
            .map(|(&key, p)| (p.entity_id, Target::Player(key), p.position))
            .collect();
        for mob in self.mobs_around(low, high) {
            let meets = self
                .mob_box(mob)
                .is_some_and(|(min, max)| (0..3).all(|a| min[a] < high[a] && max[a] > low[a]));
            if let Some(at) = self.mob_position(mob).filter(|_| meets) {
                near.push((mob, Target::Mob(mob), at));
            }
        }
        for (entity, target, at) in near {
            let (dx, dz) = (at[0] - cloud.position[0], at[2] - cloud.position[2]);
            if cloud.victims.contains_key(&entity)
                || dx * dx + dz * dz > f64::from(cloud.radius * cloud.radius)
            {
                continue;
            }
            cloud.victims.insert(entity, age + cloud.reapply);
            self.douse(cloud, target, service);
            if cloud.on_use != 0.0 {
                cloud.radius += cloud.on_use;
                if cloud.radius < 0.5 {
                    return false;
                }
            }
            if cloud.duration_on_use != 0 && cloud.duration != -1 {
                cloud.duration += cloud.duration_on_use;
                if cloud.duration <= 0 {
                    return false;
                }
            }
        }
        true
    }

    fn douse(&mut self, cloud: &Cloud, target: Target, service: &ChunkService) {
        let shooter = cloud.owner.and_then(|uuid| self.player_by_uuid(uuid));
        for effect in &cloud.effects {
            let instant = self.instant(effect.effect);
            let mut effect = effect.clone();
            if !instant && effect.duration > 0 {
                let scaled = f64::from(effect.duration) * f64::from(cloud.scale);
                effect.duration = (scaled.floor() as i32).max(1);
            }
            match target {
                Target::Player(id) if instant => {
                    self.splash_effect(id, effect, CLOUD_STRENGTH, service);
                }
                Target::Player(id) => {
                    self.add_effect(id, effect);
                }
                Target::Mob(id) => {
                    self.splash_mob(id, &effect, CLOUD_STRENGTH, shooter, service);
                }
                Target::Crystal(_) | Target::Dragon(_) => {}
            }
        }
    }

    fn sync_cloud(&mut self, id: i32, cloud: &mut Cloud) {
        let shared = self.shared;
        let now = self.viewers_within(cloud.position, CLOUD_TRACKING);
        for viewer in cloud.watchers.difference(&now) {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(play::remove_entities(&[id]));
            }
        }
        let Ok(kind) = shared.registries.id("entity_type", CLOUD) else {
            return;
        };
        let number = |name| shared.registries.id("particle_type", name).unwrap_or(0);
        let kind_of_dust = match cloud.color {
            Some(_) => number("minecraft:entity_effect"),
            None => number("minecraft:dragon_breath"),
        };
        let color = cloud.color.map(|color| color | -0x0100_0000);
        let particle = || EntityData::CloudParticle {
            kind: kind_of_dust,
            color,
            power: color.is_none().then_some(1.0),
        };
        let state = (cloud.radius, cloud.waiting());
        let changed = state != cloud.sent;
        for viewer in &now {
            let Some(player) = self.players.get(viewer) else {
                continue;
            };
            let data = [
                EntityData::CloudRadius(state.0),
                EntityData::CloudWaiting(state.1),
                particle(),
            ];
            if !cloud.watchers.contains(viewer) {
                player.out.packet(play::bundle_delimiter());
                player.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: cloud.uuid,
                    kind,
                    position: cloud.position,
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }));
                player.out.packet(play::set_entity_data(id, &data));
                player.out.packet(play::bundle_delimiter());
            } else if changed {
                player.out.packet(play::set_entity_data(id, &data[..2]));
            }
        }
        cloud.sent = state;
        cloud.watchers = now;
    }

    /// Кому из игроков виден предмет в этой точке.
    fn viewers_within(&self, at: [f64; 3], tracking: f64) -> BTreeSet<u64> {
        let limit = self.shared.config.view_distance.max(2);
        let chunk = chunk_of(at);
        self.players
            .iter()
            .filter(|(_, p)| {
                let range = tracking.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - at[0];
                let dz = p.position[2] - at[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&viewer, _)| viewer)
            .collect()
    }

    pub(super) fn tick_fireballs(&mut self, service: &ChunkService) {
        if self.fireballs.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.fireballs.keys().copied().collect();
        for id in ids {
            let Some(mut ball) = self.fireballs.remove(&id) else {
                continue;
            };
            let live = self.running && ticking(&self.slots, chunk_of(ball.position));
            if live && !self.fly_fireball(&mut ball, service) {
                self.send_to_all(&ball.watchers, &play::remove_entities(&[id]));
                continue;
            }
            self.sync_fireball(id, &mut ball);
            self.fireballs.insert(id, ball);
        }
    }

    /// Разгон по направлению и столкновение; `false`, когда шар лопнул или пропал.
    fn fly_fireball(&mut self, ball: &mut Fireball, service: &ChunkService) -> bool {
        ball.age += 1;
        let data = &self.shared.world.blocks;
        let cell = |p: [f64; 3]| {
            (
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            )
        };
        let wet = data.has(self.block(cell(ball.position)), flag::WATER);
        let speed = ball.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
        if speed > 1.0e-5 {
            let inertia = f64::from(if wet { 0.8f32 } else { 0.95 });
            ball.velocity = ball.velocity.map(|v| (v + v / speed * 0.1) * inertia);
        }
        let from = ball.position;
        let to: [f64; 3] = std::array::from_fn(|a| from[a] + ball.velocity[a]);
        let wall = ray::impact(data, |pos| self.block(pos), from, to);
        let end = wall.map_or(to, |(at, _)| {
            std::array::from_fn(|a| from[a] + (to[a] - from[a]) * at)
        });
        let hit = self.fireball_hits(ball, from, end);
        ball.position = match hit {
            Some(at) => std::array::from_fn(|a| from[a] + (end[a] - from[a]) * at),
            None => end,
        };
        if hit.is_some() || wall.is_some() {
            self.burst_fireball(ball, service);
            return false;
        }
        ball.position[1] > f64::from(self.dimension.vert.min_y - 64)
    }

    /// Доля пути, на которой шар задел кого-то.
    fn fireball_hits(&self, ball: &Fireball, from: [f64; 3], to: [f64; 3]) -> Option<f64> {
        let margin = (f64::from(ball.age - 2) / 20.0).clamp(0.0, 0.3);
        let mut best: Option<f64> = None;
        let mut offer = |min: [f64; 3], max: [f64; 3]| {
            let min = min.map(|v| v - margin);
            let max = max.map(|v| v + margin);
            if let Some(at) = enters(from, to, min, max)
                && best.is_none_or(|b| at < b)
            {
                best = Some(at);
            }
        };
        for p in self.players.values() {
            if p.won || !p.vitals.alive() || p.game_mode == SPECTATOR {
                continue;
            }
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            offer([x - half, y, z - half], [x + half, y + height, z + half]);
        }
        let low: [f64; 3] = std::array::from_fn(|a| from[a].min(to[a]) - 3.0);
        let high: [f64; 3] = std::array::from_fn(|a| from[a].max(to[a]) + 3.0);
        for mob in self.mobs_around(low, high) {
            if let Some((min, max)) = self.mob_box(mob) {
                offer(min, max);
            }
        }
        for (_, min, max) in self.crystals_around(low, high) {
            offer(min, max);
        }
        best
    }

    /// Шар лопается облаком, которое растет; задетый вблизи притягивает его к себе.
    fn burst_fireball(&mut self, ball: &Fireball, _service: &ChunkService) {
        let (min, max) = ball.bounds();
        let low = [min[0] - 4.0, min[1] - 2.0, min[2] - 4.0];
        let high = [max[0] + 4.0, max[1] + 2.0, max[2] + 4.0];
        let meets = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| a[i] < high[i] && b[i] > low[i]);
        let mut near: Vec<[f64; 3]> = self
            .players
            .values()
            .filter(|p| {
                let (width, height) = p.size();
                let [x, y, z] = p.position;
                let half = width / 2.0;
                p.game_mode != SPECTATOR
                    && meets([x - half, y, z - half], [x + half, y + height, z + half])
            })
            .map(|p| p.position)
            .collect();
        for mob in self.mobs_around(low, high) {
            if self.mob_box(mob).is_some_and(|(a, b)| meets(a, b)) {
                near.extend(self.mob_position(mob));
            }
        }
        let mut cloud = Cloud::new(self.new_uuid(), ball.position, 3.0, 600);
        cloud.breath = true;
        cloud.owner = ball.owner;
        cloud.per_tick = (7.0 - 3.0) / 600.0;
        cloud.scale = 0.25;
        if let Some(harm) = self.shared.effects.id("minecraft:instant_damage") {
            cloud.effects.push(Instance::new(harm, 1, 1));
        }
        if let Some(&at) = near.iter().find(|&&at| squared(at, ball.position) < 16.0) {
            cloud.position = at;
        }
        let block = ball.position.map(|v| v.floor() as i32);
        let event = play::level_event(BURST_EVENT, (block[0], block[1], block[2]), 1);
        self.send_near(ball.position, 64.0, &event);
        self.add_cloud(cloud);
    }

    fn sync_fireball(&mut self, id: i32, ball: &mut Fireball) {
        let now = self.viewers_within(ball.position, FIREBALL_TRACKING);
        for viewer in ball.watchers.difference(&now) {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(play::remove_entities(&[id]));
            }
        }
        let owner = self
            .dragons
            .iter()
            .find(|(_, d)| Some(d.uuid) == ball.owner)
            .map_or(0, |(&dragon, _)| dragon);
        let Ok(kind) = self.shared.registries.id("entity_type", FIREBALL) else {
            return;
        };
        for viewer in &now {
            let Some(player) = self.players.get(viewer) else {
                continue;
            };
            if !ball.watchers.contains(viewer) {
                player.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: ball.uuid,
                    kind,
                    position: ball.position,
                    velocity: ball.velocity,
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: owner,
                }));
            } else if ball.age % 10 == 0 {
                player.out.packet(play::entity_position_sync(
                    id,
                    ball.position,
                    ball.velocity,
                    (0.0, 0.0),
                    false,
                ));
            }
        }
        ball.watchers = now;
    }

    /// Пустой пузырек набирает дыхание из облака дракона или воду из источника
    /// (`BottleItem.use`).
    pub(super) fn use_bottle(&mut self, id: u64, hand: i32) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let slot = if hand == 0 {
            HOTBAR + player.held
        } else {
            OFFHAND
        };
        let shared = self.shared;
        let glass = shared.registries.id("item", "minecraft:glass_bottle").ok();
        if player.game_mode == SPECTATOR
            || player.inventory[slot].as_ref().map(|s| Some(s.item)) != Some(glass)
        {
            return false;
        }
        let at = player.position;
        let (width, height) = player.size();
        let reach = width / 2.0 + 2.0;
        let low = [at[0] - reach, at[1] - 2.0, at[2] - reach];
        let high = [at[0] + reach, at[1] + height + 2.0, at[2] + reach];
        let breath = self.clouds.iter_mut().find(|(_, cloud)| {
            let (min, max) = cloud.bounds();
            cloud.breath
                && cloud.owner.is_some()
                && (0..3).all(|a| min[a] < high[a] && max[a] > low[a])
        });
        let (filled, sound) = if let Some((_, cloud)) = breath {
            cloud.radius = (cloud.radius - 0.5).max(0.0);
            let Ok(item) = shared.registries.id("item", "minecraft:dragon_breath") else {
                return false;
            };
            (
                Stack::new(item, 1),
                "minecraft:item.bottle.fill_dragonbreath",
            )
        } else {
            let eyes = super::actions::eye_position(player);
            let look = ray::view_vector(player.rotation.0, player.rotation.1);
            let distance = if player.creative() { 5.0 } else { 4.5 };
            let end = std::array::from_fn(|a| eyes[a] + look[a] * distance);
            let data = &shared.world.blocks;
            let Some(pos) = ray::source(data, |pos| self.block(pos), eyes, end) else {
                return false;
            };
            if !data.has(self.block(pos), flag::WATER) {
                return false;
            }
            let water = shared.recipes.brewing.water_bottle(&shared.item_table);
            (water, "minecraft:item.bottle.fill")
        };
        self.sound_from(at, sound, NEUTRAL_SOUNDS, 1.0, 1.0, None);
        self.used_slot(id, slot);
        self.turn_into(id, slot, filled);
        true
    }
}
