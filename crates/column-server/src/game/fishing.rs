//! Удочка и поплавок (`FishingRodItem`, `FishingHook`): заброс, поклевка, подсечка и добыча.

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::features::level::flag;
use column_worldgen::random::Random;

use crate::advancements::Event;
use super::actions::{HOTBAR, OFFHAND, eye_position};
use super::containers::SEEN;
use super::projectiles::enters;
use super::{Game, chunk_of, ticking};
use crate::placement::Pos;

pub(super) type Hooks = BTreeMap<i32, Hook>;

/// Половина ширины и высота поплавка.
const HALF: f64 = 0.125;
const TALL: f64 = 0.25;
/// Дальше этого леска рвется.
const LINE: f64 = 1024.0;
/// Лежащий на земле поплавок пропадает через минуту.
const ABANDONED: i32 = 1200;
/// Событие сущности: зацепленный игрок притягивается сам.
const REEL: u8 = 31;
/// `SoundSource.NEUTRAL`.
const NEUTRAL_SOUNDS: i32 = 6;

/// Что сидит на крючке.
#[derive(Clone, Copy, PartialEq)]
enum Caught {
    Player(u64),
    Mob(i32),
    Item(i32),
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Stage {
    #[default]
    Flying,
    Hooked,
    Bobbing,
}

pub(super) struct Hook {
    pub owner: u64,
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    on_ground: bool,
    stage: Stage,
    caught: Option<Caught>,
    /// Сколько тиков лежит на земле.
    life: i32,
    /// Сколько тиков длится поклевка, до крючка и до появления рыбы.
    nibble: i32,
    hooking: i32,
    lured: i32,
    /// Откуда плывет рыба.
    angle: f32,
    open_water: bool,
    out_of_water: i32,
    biting: bool,
    /// Уровень "Везучего рыбака" и на сколько тиков раньше клюет с "Приманкой".
    luck: i32,
    lure: i32,
    age: i32,
    sent: [f64; 3],
    shown: (i32, bool),
    watchers: BTreeSet<u64>,
}

impl Hook {
    fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let [x, y, z] = self.position;
        ([x - HALF, y, z - HALF], [x + HALF, y + TALL, z + HALF])
    }
}

fn cell(p: [f64; 3]) -> Pos {
    (
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    )
}

impl Game<'_> {
    /// Правая кнопка с удочкой: забросить или вытянуть. `false`, если в ячейке не удочка.
    pub(super) fn use_rod(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if !player.inventory[slot]
            .as_ref()
            .is_some_and(|s| self.shared.item_table.name(s.item) == "minecraft:fishing_rod")
        {
            return false;
        }
        if !player.vitals.alive() {
            return true;
        }
        let at = player.position;
        let out = self.hooks.iter().find(|(_, h)| h.owner == id);
        let out = out.map(|(&hook, _)| hook);
        match out {
            Some(hook) => {
                let damage = self.reel_in(id, hook);
                if damage > 0 {
                    self.wear(id, slot, damage);
                }
                let pitch = 0.4 / (self.random.next_float() * 0.4 + 0.8);
                let sound = "minecraft:entity.fishing_bobber.retrieve";
                self.sound_from(at, sound, NEUTRAL_SOUNDS, 1.0, pitch, None);
            }
            None => {
                let pitch = 0.4 / (self.random.next_float() * 0.4 + 0.8);
                let sound = "minecraft:entity.fishing_bobber.throw";
                self.sound_from(at, sound, NEUTRAL_SOUNDS, 0.5, pitch, None);
                self.used_slot(id, slot);
                self.cast(id, slot);
            }
        }
        true
    }

    fn cast(&mut self, id: u64, slot: usize) {
        let uuid = self.new_uuid();
        let entity = self.shared.entity_id();
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let rod = player.inventory[slot].as_ref();
        let enchantments = rod.map_or_else(Vec::new, |s| self.shared.loot.enchantments(s));
        let level = |name: &str| enchantments.iter().find(|e| e.0 == name).map_or(0, |e| e.1);
        let (luck, lure) = (
            level("minecraft:luck_of_the_sea").max(0),
            level("minecraft:lure").max(0) * 100,
        );
        let eyes = eye_position(player);
        let yaw = f64::from(player.rotation.0).to_radians();
        let pitch = f64::from(player.rotation.1).to_radians();
        let [x, _, z] = player.position;
        let start = [x - yaw.sin() * 0.3, eyes[1], z + yaw.cos() * 0.3];
        let way = [-yaw.sin(), (-pitch.tan()).clamp(-5.0, 5.0), yaw.cos()];
        let length = way.iter().map(|v| v * v).sum::<f64>().sqrt();
        let velocity = way.map(|v| {
            let noise = self.random.next_double() - self.random.next_double();
            v * (0.6 / length + 0.5 + 0.010_336_5 * noise)
        });
        self.hooks.insert(
            entity,
            Hook {
                owner: id,
                uuid,
                position: start,
                velocity,
                on_ground: false,
                stage: Stage::Flying,
                caught: None,
                life: 0,
                nibble: 0,
                hooking: 0,
                lured: 0,
                angle: 0.0,
                open_water: true,
                out_of_water: 0,
                biting: false,
                luck,
                lure,
                age: 0,
                sent: start,
                shown: (0, false),
                watchers: BTreeSet::new(),
            },
        );
    }

    /// Держит ли хозяин удочку и не слишком ли далек поплавок.
    fn line_holds(&self, hook: &Hook) -> bool {
        let Some(player) = self.players.get(&hook.owner) else {
            return false;
        };
        let rod = [HOTBAR + player.held, OFFHAND].into_iter().any(|slot| {
            player.inventory[slot]
                .as_ref()
                .is_some_and(|s| self.shared.item_table.name(s.item) == "minecraft:fishing_rod")
        });
        let apart: f64 = (0..3)
            .map(|a| (player.position[a] - hook.position[a]).powi(2))
            .sum();
        rod && player.vitals.alive() && apart <= LINE
    }

    pub(super) fn tick_hooks(&mut self) {
        if self.hooks.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.hooks.keys().copied().collect();
        for id in ids {
            let Some(mut hook) = self.hooks.remove(&id) else {
                continue;
            };
            let stays = self.line_holds(&hook)
                && (!self.running
                    || !ticking(&self.slots, chunk_of(hook.position))
                    || self.drift_hook(&mut hook));
            if stays {
                self.sync_hook(id, &mut hook);
                self.hooks.insert(id, hook);
            } else {
                self.send_to_all(&hook.watchers, &play::remove_entities(&[id]));
            }
        }
    }

    /// Высота воды в клетке поплавка.
    fn bobber_depth(&self, at: Pos) -> f64 {
        let data = &self.shared.world.blocks;
        let state = self.block(at);
        if !data.has(state, flag::WATER) {
            return 0.0;
        }
        let above = self.block((at.0, at.1 + 1, at.2));
        if data.has(above, flag::WATER) {
            return 1.0;
        }
        let level = data.reg.property(state, "level");
        let level: i32 = level.and_then(|v| v.parse().ok()).unwrap_or(0);
        let amount = if level == 0 || level >= 8 {
            8
        } else {
            8 - level
        };
        f64::from(amount) / 9.0
    }

    /// Тик поплавка; `false`, когда он пропадает.
    fn drift_hook(&mut self, hook: &mut Hook) -> bool {
        hook.age += 1;
        hook.life = if hook.on_ground { hook.life + 1 } else { 0 };
        if hook.life >= ABANDONED {
            return false;
        }
        let at = cell(hook.position);
        let depth = self.bobber_depth(at);
        let wet = depth > 0.0;
        match hook.stage {
            Stage::Flying => {
                if hook.caught.is_some() {
                    hook.velocity = [0.0; 3];
                    hook.stage = Stage::Hooked;
                    return true;
                }
                if wet {
                    let [x, y, z] = hook.velocity;
                    hook.velocity = [x * 0.3, y * 0.2, z * 0.3];
                    hook.stage = Stage::Bobbing;
                    return true;
                }
                hook.caught = self.snag(hook);
            }
            Stage::Hooked => {
                let held = hook.caught.and_then(|caught| self.caught_at(caught));
                match held {
                    Some(position) => hook.position = position,
                    None => {
                        hook.caught = None;
                        hook.stage = Stage::Flying;
                    }
                }
                return true;
            }
            Stage::Bobbing => {
                let [vx, vy, vz] = hook.velocity;
                let mut force = hook.position[1] + vy - f64::from(at.1) - depth;
                if force.abs() < 0.01 {
                    force += force.signum() * 0.1;
                }
                let pull = force * f64::from(self.random.next_float()) * 0.2;
                hook.velocity = [vx * 0.9, vy - pull, vz * 0.9];
                hook.open_water = if hook.nibble <= 0 && hook.hooking <= 0 {
                    true
                } else {
                    hook.open_water && hook.out_of_water < 10 && self.open_water(at)
                };
                if wet {
                    hook.out_of_water = (hook.out_of_water - 1).max(0);
                    if hook.biting {
                        let tug = self.random.next_float() * self.random.next_float();
                        hook.velocity[1] -= 0.1 * f64::from(tug);
                    }
                    self.lure_fish(hook, at);
                } else {
                    hook.out_of_water = (hook.out_of_water + 1).min(10);
                }
            }
        }
        if !wet && !hook.on_ground && hook.caught.is_none() {
            hook.velocity[1] -= 0.03;
        }
        let (min, max) = hook.bounds();
        let moved = self.collide(min, max, hook.velocity);
        let falling = hook.velocity[1] < 0.0;
        hook.on_ground = falling && moved[1] > hook.velocity[1];
        let walled = moved[0] != hook.velocity[0] || moved[2] != hook.velocity[2];
        for (axis, step) in moved.into_iter().enumerate() {
            hook.position[axis] += step;
            if step != hook.velocity[axis] {
                hook.velocity[axis] = 0.0;
            }
        }
        if hook.stage == Stage::Flying && (hook.on_ground || walled) {
            hook.velocity = [0.0; 3];
        }
        hook.velocity = hook.velocity.map(|v| v * 0.92);
        hook.position[1] > f64::from(self.dimension.vert.min_y) - 64.0
    }

    /// Кого задел летящий поплавок.
    fn snag(&self, hook: &Hook) -> Option<Caught> {
        let from = hook.position;
        let to: [f64; 3] = std::array::from_fn(|a| from[a] + hook.velocity[a]);
        let mut best: Option<(Caught, f64)> = None;
        let mut offer = |caught: Caught, min: [f64; 3], max: [f64; 3]| {
            let min = min.map(|v| v - 0.3);
            let max = max.map(|v| v + 0.3);
            if let Some(at) = enters(from, to, min, max)
                && best.is_none_or(|b| at < b.1)
            {
                best = Some((caught, at));
            }
        };
        for (&id, p) in &self.players {
            if id == hook.owner || !p.vitals.alive() || p.game_mode == super::survival::SPECTATOR {
                continue;
            }
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            offer(
                Caught::Player(id),
                [x - half, y, z - half],
                [x + half, y + height, z + half],
            );
        }
        let low: [f64; 3] = std::array::from_fn(|a| from[a].min(to[a]) - 3.0);
        let high: [f64; 3] = std::array::from_fn(|a| from[a].max(to[a]) + 3.0);
        for id in self.mobs_around(low, high) {
            if let Some((min, max)) = self.mob_box(id) {
                offer(Caught::Mob(id), min, max);
            }
        }
        for id in self.drops.around(low, high) {
            let Some(item) = self.drops.get(&id) else {
                continue;
            };
            let [x, y, z] = item.position();
            offer(
                Caught::Item(id),
                [x - HALF, y, z - HALF],
                [x + HALF, y + TALL, z + HALF],
            );
        }
        best.map(|(caught, _)| caught)
    }

    /// Где держаться поплавку на пойманном: на четырех пятых высоты.
    fn caught_at(&self, caught: Caught) -> Option<[f64; 3]> {
        match caught {
            Caught::Player(id) => {
                let p = self.players.get(&id).filter(|p| p.vitals.alive())?;
                let [x, y, z] = p.position;
                Some([x, y + p.size().1 * 0.8, z])
            }
            Caught::Mob(id) => {
                let (min, max) = self.mob_box(id)?;
                let [x, y, z] = self.mob_position(id)?;
                Some([x, y + (max[1] - min[1]) * 0.8, z])
            }
            Caught::Item(id) => {
                let [x, y, z] = self.drops.get(&id)?.position();
                Some([x, y + TALL * 0.8, z])
            }
        }
    }

    /// Слои воды вокруг: сплошная вода, над ней сплошной воздух (`calculateOpenWater`).
    fn open_water(&self, at: Pos) -> bool {
        #[derive(Clone, Copy, PartialEq)]
        enum Layer {
            Air,
            Water,
            Other,
        }
        let data = &self.shared.world.blocks;
        let lily = data.reg.default_state("minecraft:lily_pad");
        let kind = |pos: Pos| {
            let state = self.block(pos);
            if data.is_air_state(state) || Some(state) == lily {
                Layer::Air
            } else if data.has(state, flag::WATER)
                && data.has(state, flag::SOURCE)
                && data.collision.boxes(state, pos).is_empty()
            {
                Layer::Water
            } else {
                Layer::Other
            }
        };
        let mut before = Layer::Other;
        for dy in -1..=2 {
            let mut layer = None;
            for dx in -2..=2 {
                for dz in -2..=2 {
                    let found = kind((at.0 + dx, at.1 + dy, at.2 + dz));
                    if layer.is_some_and(|l| l != found) {
                        return false;
                    }
                    layer = Some(found);
                }
            }
            let layer = layer.unwrap_or(Layer::Other);
            let fits = match layer {
                Layer::Air => before != Layer::Other,
                Layer::Water => before != Layer::Air,
                Layer::Other => false,
            };
            if !fits {
                return false;
            }
            before = layer;
        }
        true
    }

    /// `catchingFish`: рыба появляется, подплывает и клюет.
    fn lure_fish(&mut self, hook: &mut Hook, at: Pos) {
        let above = (at.0, at.1 + 1, at.2);
        let mut speed = 1;
        if self.random.next_float() < 0.25 && self.raining_at(above) {
            speed += 1;
        }
        if self.random.next_float() < 0.5 && !self.sees_sky(above) {
            speed -= 1;
        }
        let surface = f64::from(at.1) + 1.0;
        let splashes = |game: &Self, x: f64, z: f64| {
            let below = cell([x, surface - 1.0, z]);
            game.shared.world.blocks.reg.name(game.block(below)) == "minecraft:water"
        };
        if hook.nibble > 0 {
            hook.nibble -= 1;
            if hook.nibble <= 0 {
                hook.lured = 0;
                hook.hooking = 0;
                hook.biting = false;
            }
        } else if hook.hooking > 0 {
            hook.hooking -= speed;
            if hook.hooking > 0 {
                let turn = self.random.next_double() - self.random.next_double();
                hook.angle += (9.188 * turn) as f32;
                let (sin, cos) = f64::from(hook.angle).to_radians().sin_cos();
                let far = f64::from(hook.hooking) * 0.1;
                let (x, z) = (hook.position[0] + sin * far, hook.position[2] + cos * far);
                if splashes(self, x, z) {
                    if self.random.next_float() < 0.15 {
                        let spread = [sin as f32, 0.1, cos as f32];
                        self.particles("minecraft:bubble", [x, surface - 0.1, z], spread, 0.0, 1);
                    }
                    let (across, along) = ((cos * 0.04) as f32, (sin * 0.04) as f32);
                    for way in [1.0, -1.0] {
                        let spread = [across * way, 0.01, -along * way];
                        self.particles("minecraft:fishing", [x, surface, z], spread, 1.0, 0);
                    }
                }
            } else {
                let pitch = 1.0 + (self.random.next_float() - self.random.next_float()) * 0.4;
                let sound = "minecraft:entity.fishing_bobber.splash";
                self.sound_from(hook.position, sound, NEUTRAL_SOUNDS, 0.25, pitch, None);
                let [x, y, z] = hook.position;
                let spread = [0.25, 0.0, 0.25];
                self.particles("minecraft:bubble", [x, y + 0.5, z], spread, 0.2, 6);
                self.particles("minecraft:fishing", [x, y + 0.5, z], spread, 0.2, 6);
                hook.nibble = 20 + self.random.next_int_bounded(21);
                hook.biting = true;
            }
        } else if hook.lured > 0 {
            hook.lured -= speed;
            let left = hook.lured;
            let mut chance = 0.15;
            if left < 20 {
                chance += (20 - left) as f32 * 0.05;
            } else if left < 40 {
                chance += (40 - left) as f32 * 0.02;
            } else if left < 60 {
                chance += (60 - left) as f32 * 0.01;
            }
            if self.random.next_float() < chance {
                let angle = f64::from(self.random.next_float() * 360.0).to_radians();
                let far = f64::from(25.0 + self.random.next_float() * 35.0) * 0.1;
                let x = hook.position[0] + angle.sin() * far;
                let z = hook.position[2] + angle.cos() * far;
                if splashes(self, x, z) {
                    let count = 2 + self.random.next_int_bounded(2);
                    let spread = [0.1, 0.0, 0.1];
                    self.particles("minecraft:splash", [x, surface, z], spread, 0.0, count);
                }
            }
            if hook.lured <= 0 {
                hook.angle = self.random.next_float() * 360.0;
                hook.hooking = 20 + self.random.next_int_bounded(61);
            }
        } else {
            hook.lured = 100 + self.random.next_int_bounded(501) - hook.lure;
        }
    }

    /// Подсечка: притянуть зацепленное или достать добычу. Возвращает износ удочки.
    fn reel_in(&mut self, id: u64, entity: i32) -> i32 {
        let Some(hook) = self.hooks.remove(&entity) else {
            return 0;
        };
        let Some(player) = self.players.get(&id) else {
            return 0;
        };
        // эффекты удачи и невезения прибавляются к зачарованию
        let luck = self.attribute(player, "minecraft:luck") as f32;
        let owner = player.position;
        let way: [f64; 3] = std::array::from_fn(|a| owner[a] - hook.position[a]);
        let mut damage = 0;
        if let Some(caught) = hook.caught {
            let pull = way.map(|v| v * 0.1);
            match caught {
                Caught::Mob(mob) => self.push_mob(mob, pull),
                Caught::Item(item) => self.tug_drop(item, pull),
                // игрок тянется сам по событию поплавка
                Caught::Player(_) => {}
            }
            self.send_to_all(&hook.watchers, &play::entity_event(entity, REEL));
            damage = if matches!(caught, Caught::Item(_)) {
                3
            } else {
                5
            };
        } else if hook.nibble > 0 {
            let biome = self.biome_at(cell(hook.position));
            let loot = self.shared.loot.fish(
                &self.shared.item_table,
                "minecraft:gameplay/fishing",
                (hook.luck as f32 + luck, hook.open_water),
                biome,
                self.shared.world.seed,
            );
            for stack in loot {
                let distance = way.iter().map(|v| v * v).sum::<f64>().sqrt();
                let velocity = [
                    way[0] * 0.1,
                    way[1] * 0.1 + distance.sqrt() * 0.08,
                    way[2] * 0.1,
                ];
                self.achieve(id, Event::Fished(stack.item));
                let fishes = self.shared.registries.tag("item", "minecraft:fishes");
                if fishes.is_some_and(|fishes| fishes.contains(&stack.item)) {
                    self.award_custom(id, "fish_caught", 1);
                }
                self.drop_item(hook.position, velocity, stack, 0);
                let points = 1 + self.random.next_int_bounded(6);
                self.award([owner[0], owner[1] + 0.5, owner[2] + 0.5], points);
            }
            damage = 1;
        }
        if hook.on_ground {
            damage = 2;
        }
        self.send_to_all(&hook.watchers, &play::remove_entities(&[entity]));
        damage
    }

    fn sync_hook(&mut self, id: i32, hook: &mut Hook) {
        let chunk = chunk_of(hook.position);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let dx = p.position[0] - hook.position[0];
                let dz = p.position[2] - hook.position[2];
                !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= SEEN * SEEN
            })
            .map(|(&viewer, _)| viewer)
            .collect();
        let owner = self.players.get(&hook.owner).map_or(0, |p| p.entity_id);
        let hooked = match hook.caught {
            Some(Caught::Player(who)) => self.players.get(&who).map_or(0, |p| p.entity_id + 1),
            Some(Caught::Mob(entity) | Caught::Item(entity)) => entity + 1,
            None => 0,
        };
        let shown = (hooked, hook.biting);
        let mut updates = Vec::new();
        if hook.age % 5 == 0 && hook.sent != hook.position {
            hook.sent = hook.position;
            updates.push(play::entity_position_sync(
                id,
                hook.position,
                hook.velocity,
                (0.0, 0.0),
                hook.on_ground,
            ));
        }
        let data = [
            EntityData::HookedEntity(shown.0),
            EntityData::Biting(shown.1),
        ];
        if shown != hook.shown {
            hook.shown = shown;
            updates.push(play::set_entity_data(id, &data));
        }
        for viewer in hook.watchers.difference(&now) {
            if let Some(other) = self.players.get(viewer) {
                other.out.packet(play::remove_entities(&[id]));
            }
        }
        for viewer in &now {
            let Some(other) = self.players.get(viewer) else {
                continue;
            };
            if hook.watchers.contains(viewer) {
                for packet in &updates {
                    other.out.packet(packet.clone());
                }
                continue;
            }
            let Ok(kind) = self
                .shared
                .registries
                .id("entity_type", "minecraft:fishing_bobber")
            else {
                continue;
            };
            other.out.packet(play::add_entity(&play::AddEntity {
                entity_id: id,
                uuid: hook.uuid,
                kind,
                position: hook.position,
                velocity: hook.velocity,
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: owner,
            }));
            hook.sent = hook.position;
            if shown != (0, false) {
                other.out.packet(play::set_entity_data(id, &data));
            }
        }
        hook.watchers = now;
    }
}
