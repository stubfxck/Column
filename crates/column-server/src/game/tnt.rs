//! Взведенный динамит и взрывы: сущность `PrimedTnt`, урон и отбрасывание, пакет и добыча.

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::features::level::{BlockView, Primed};
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkService, Destroyed};

use super::dragon::{BODY, Harm, PARTS};
use super::drops::normalize;
use super::health::Cause;
use super::stored::Common;
use super::survival::SPECTATOR;
use super::{Game, chunk_of, ticking};
use crate::items::{Items, Stack};
use crate::loot::Broken;
use crate::placement::{self, Pos};
use crate::registries::Registries;
use crate::rules::Rule;

/// Дальность, с которой виден динамит (`clientTrackingRange` 10 чанков).
const RANGE: f64 = 160.0;
/// Как часто передается место в полете (`updateInterval`).
const INTERVAL: i32 = 10;
/// Сторона коробки динамита.
const SIZE: f64 = 0.98_f32 as f64;
const GRAVITY: f64 = 0.04;
/// Сила взрыва динамита.
const POWER: f32 = 4.0;
/// Пакет взрыва получают в пределах 64 блоков.
const SENT_WITHIN: f64 = 4096.0;
/// `SoundSource.BLOCKS`.
const BLOCKS: i32 = 4;
/// Добыча взрыва собирается в стопки не больше чем по столько.
const PILE: i32 = 16;

/// Номера из реестров, с которыми уходят пакеты взрыва.
pub(crate) struct Blast {
    small: i32,
    large: i32,
    poof: i32,
    smoke: i32,
    sound: i32,
    hiss: i32,
    gust_small: i32,
    gust_large: i32,
    burst: i32,
}

impl Blast {
    pub(crate) fn load(registries: &Registries) -> crate::Result<Self> {
        let particle = |name| registries.id("particle_type", name);
        Ok(Self {
            small: particle("minecraft:explosion")?,
            large: particle("minecraft:explosion_emitter")?,
            poof: particle("minecraft:poof")?,
            smoke: particle("minecraft:smoke")?,
            sound: registries.id("sound_event", "minecraft:entity.generic.explode")?,
            hiss: registries.id("sound_event", "minecraft:entity.tnt.primed")?,
            gust_small: particle("minecraft:gust_emitter_small")?,
            gust_large: particle("minecraft:gust_emitter_large")?,
            burst: registries.id("sound_event", "minecraft:entity.wind_charge.wind_burst")?,
        })
    }
}

/// Один взрыв: где, какой силы и что он делает с миром.
pub(super) struct Boom {
    pub center: [f64; 3],
    pub radius: f32,
    /// Поджигает воронку.
    pub fire: bool,
    /// Отнимает часть добычи.
    pub decay: bool,
    /// От чего гибнут задетые игроки.
    pub cause: Cause,
    /// Клетка, что держит взрыв, как вода.
    pub flooded: Option<Pos>,
    /// Блоки не трогает.
    pub harmless: bool,
    /// Щадит рельсы и блоки под ними: так взрывается подожженная вагонетка.
    pub spare_rails: bool,
    /// Порыв ветра: только толкает и дергает блоки.
    pub gust: Option<Gust>,
    /// Взрыв черепа иссушителя.
    pub skull: Option<Skull>,
}

/// Череп не ранит выпустившего, а синий еще и крушит почти все.
#[derive(Clone, Copy)]
pub(super) struct Skull {
    pub blue: bool,
    pub owner: Option<u128>,
}

#[derive(Clone, Copy)]
pub(super) struct Gust {
    /// Множитель толчка.
    pub push: f32,
    /// От самого заряда ветра: подброшенному не засчитают падение до этой высоты.
    pub charge: bool,
}

/// Взведенный динамит в мире.
pub(super) struct Lit {
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    fuse: i32,
    on_ground: bool,
    pub(super) watchers: BTreeSet<u64>,
}

impl Lit {
    pub(super) fn position(&self) -> [f64; 3] {
        self.position
    }

    pub(super) fn watchers(&self) -> &BTreeSet<u64> {
        &self.watchers
    }

    /// Запись в файле сущностей (`PrimedTnt.addAdditionalSaveData`).
    pub(super) fn save(&self) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: self.on_ground,
        };
        let block = vec![("Name".to_string(), Tag::String("minecraft:tnt".into()))];
        common.write(
            "minecraft:tnt",
            vec![
                ("fuse", Tag::Short(self.fuse as i16)),
                ("block_state", Tag::Compound(block)),
            ],
        )
    }

    pub(super) fn load(record: &Tag) -> Option<Self> {
        let common = Common::read(record)?;
        Some(Self {
            uuid: common.uuid,
            position: common.position,
            velocity: common.velocity,
            fuse: record
                .get("fuse")
                .and_then(Tag::as_int)
                .unwrap_or(crate::placement::FUSE),
            on_ground: common.on_ground,
            watchers: BTreeSet::new(),
        })
    }

    /// Коробка сущности: в ней нельзя ничего поставить.
    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let [x, y, z] = self.position;
        let half = SIZE / 2.0;
        ([x - half, y, z - half], [x + half, y + SIZE, z + half])
    }
}

#[derive(Clone, Copy)]
pub(super) enum Body {
    Player(u64),
    Item(i32),
    Tnt(i32),
    Mob(i32),
    /// Дракон и часть его тела.
    Dragon(i32, usize),
}

/// Кого может задеть взрыв.
pub(super) struct Target {
    pub body: Body,
    pub position: [f64; 3],
    /// Высота глаз: к ним направлен толчок.
    pub eyes: f64,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Game<'_> {
    /// Из взведенного динамита делает сущность; шипение слышно вокруг.
    pub(super) fn spawn_tnt(&mut self, primed: Primed) {
        if !self.shared.rules.on(Rule::TntExplodes) {
            return;
        }
        let uuid = (self.random.next_long() as u64 as u128) << 64
            | u128::from(self.random.next_long() as u64);
        if primed.hiss {
            let seed = self.random.next_long();
            let hiss = self.shared.blast.hiss;
            let packet = play::sound(hiss, BLOCKS, primed.position, 1.0, 1.0, seed);
            self.send_near(primed.position, 16.0, &packet);
        }
        let id = self.shared.entity_id();
        self.tnt.insert(
            id,
            Lit {
                uuid,
                position: primed.position,
                velocity: primed.velocity,
                fuse: primed.fuse,
                on_ground: false,
                watchers: BTreeSet::new(),
            },
        );
    }

    /// Тик взведенного динамита. Появившийся по ходу тика ждет следующего.
    pub(super) fn run_tnt(&mut self, service: &ChunkService) {
        let ids: Vec<i32> = self.tnt.keys().copied().collect();
        for id in ids {
            let Some(mut lit) = self.tnt.remove(&id) else {
                continue;
            };
            self.track_tnt(id, &mut lit);
            if !self.running || !ticking(&self.slots, chunk_of(lit.position)) {
                self.tnt.insert(id, lit);
                continue;
            }
            if self.step_tnt(&mut lit) {
                let packet = play::remove_entities(&[id]);
                self.send_to_all(&lit.watchers, &packet);
                let [x, y, z] = lit.position;
                let boom = Boom {
                    center: [x, y + SIZE * 0.0625, z],
                    radius: POWER,
                    fire: false,
                    decay: self.shared.rules.on(Rule::TntExplosionDropDecay),
                    cause: Cause::Explosion,
                    flooded: None,
                    harmless: false,
                    spare_rails: false,
                    gust: None,
                    skull: None,
                };
                if self.shared.rules.on(Rule::TntExplodes) {
                    self.explode(&boom, service);
                }
                continue;
            }
            if lit.fuse % INTERVAL == 0 {
                let packet = play::entity_position_sync(
                    id,
                    lit.position,
                    lit.velocity,
                    (0.0, 0.0),
                    lit.on_ground,
                );
                self.send_to_all(&lit.watchers, &packet);
            }
            self.tnt.insert(id, lit);
        }
    }

    /// `PrimedTnt.tick` без самого взрыва; `true`, если фитиль догорел.
    fn step_tnt(&mut self, lit: &mut Lit) -> bool {
        let mut v = lit.velocity;
        v[1] -= GRAVITY;
        let (min, max) = lit.bounds();
        let moved = self.collide(min, max, v);
        for (at, moved) in lit.position.iter_mut().zip(moved) {
            *at += moved;
        }
        lit.on_ground = moved[1] != v[1] && v[1] < 0.0;
        for axis in [0, 2] {
            if moved[axis] != v[axis] {
                v[axis] = 0.0;
            }
        }
        if lit.on_ground {
            v[1] = self.bounce(lit.position, v[1], moved[1]);
        } else if moved[1] != v[1] {
            v[1] = 0.0;
        }
        if self.sticky(lit.position) {
            let factor = f64::from(0.4_f32);
            v = [v[0] * factor, v[1], v[2] * factor];
        }
        v = v.map(|a| a * f64::from(0.98_f32));
        if lit.on_ground {
            v = [v[0] * 0.7, v[1] * -0.5, v[2] * 0.7];
        }
        lit.fuse -= 1;
        if lit.fuse > 0 {
            let (min, max) = lit.bounds();
            let (min, max) = (min.map(|a| a + 0.001), max.map(|a| a - 0.001));
            self.wade_box(min, max, lit.position[1], &mut v);
        }
        lit.velocity = v;
        lit.fuse <= 0
    }

    /// Показывает динамит тем, у кого есть его чанк, и убирает у остальных.
    fn track_tnt(&self, id: i32, lit: &mut Lit) {
        let position = lit.position;
        let chunk = chunk_of(position);
        let limit = self.shared.config.view_distance.max(2);
        let now: BTreeSet<u64> = self
            .players
            .iter()
            .filter(|&(_, p)| {
                let range = RANGE.min(f64::from(p.view_distance.clamp(2, limit) * 16));
                let dx = p.position[0] - position[0];
                let dz = p.position[2] - position[2];
                p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
            })
            .map(|(&id, _)| id)
            .collect();
        for &viewer in now.difference(&lit.watchers) {
            let out = &self.players[&viewer].out;
            out.packet(play::bundle_delimiter());
            out.packet(play::add_entity(&play::AddEntity {
                entity_id: id,
                uuid: lit.uuid,
                kind: self.shared.tnt_type,
                position,
                velocity: lit.velocity,
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }));
            out.packet(play::set_entity_data(id, &[EntityData::Fuse(lit.fuse)]));
            out.packet(play::bundle_delimiter());
        }
        for viewer in lit.watchers.difference(&now) {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(play::remove_entities(&[id]));
            }
        }
        lit.watchers = now;
    }

    pub(super) fn send_to_all(&self, viewers: &BTreeSet<u64>, packet: &[u8]) {
        for viewer in viewers {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(packet.to_vec());
            }
        }
    }

    /// `ServerLevel.explode`: урон, пакет, разрушения и добыча.
    pub(super) fn explode(&mut self, boom: &Boom, service: &ChunkService) {
        let Boom {
            center,
            radius,
            fire,
            decay,
            flooded,
            harmless,
            spare_rails,
            gust,
            skull,
            ..
        } = *boom;
        let shared = self.shared;
        let data = &shared.world.blocks;
        let chunk = chunk_of(center);
        let targets = self.blast_targets(center, radius);
        let random = &mut self.random;
        let looked = service.edit(chunk, |view| {
            let blocks = if gust.is_some() {
                placement::gusted(data, view, center, radius, random)
            } else if harmless {
                Default::default()
            } else {
                let mut blocks = if skull.is_some_and(|s| s.blue) {
                    placement::shattered(data, view, center, radius, random)
                } else {
                    placement::exploded(data, view, center, radius, flooded, random)
                };
                if spare_rails {
                    let rail = |(x, y, z): Pos| {
                        placement::tagged(data, "minecraft:rails", view.get(x, y, z))
                    };
                    blocks.retain(|&p| !rail(p) && !rail((p.0, p.1 + 1, p.2)));
                }
                blocks
            };
            let seen: Vec<f32> = targets
                .iter()
                .map(|t| placement::seen_percent(data, view, center, t.min, t.max))
                .collect();
            (blocks, seen)
        });
        let Some(((mut blocks, seen), _)) = looked else {
            return;
        };
        let pushed = self.hurt_targets(boom, &targets, &seen, service);
        // клиент получает взрыв раньше, чем изменения блоков
        self.send_explosion(center, radius, blocks.len(), &pushed, gust.is_some());
        if gust.is_some() {
            self.gust_blocks(chunk, blocks, service);
            return;
        }
        let random = &mut self.random;
        let result = service.edit(chunk, |view| {
            let destroyed = placement::blow_up(data, view, &mut blocks, random);
            if fire {
                placement::set_fire(data, view, &blocks, random);
            }
            destroyed
        });
        let Some((destroyed, edited)) = result else {
            return;
        };
        self.publish(edited);
        self.drop_exploded(destroyed, decay.then_some(radius));
        if !harmless {
            self.blast_decor(center, 2.0 * f64::from(radius), service);
            self.blast_boats(center, 2.0 * f64::from(radius));
            self.blast_carts(center, 2.0 * f64::from(radius));
        }
    }

    /// Существа, чьи коробки задевают область урона взрыва.
    fn blast_targets(&self, center: [f64; 3], radius: f32) -> Vec<Target> {
        let reach = f64::from(radius * 2.0);
        let low: [f64; 3] = std::array::from_fn(|i| (center[i] - reach - 1.0).floor());
        let high: [f64; 3] = std::array::from_fn(|i| (center[i] + reach + 1.0).floor());
        let players = self.players.iter().filter_map(|(&id, p)| {
            if p.game_mode == SPECTATOR || !p.vitals.alive() || p.won {
                return None;
            }
            let [x, y, z] = p.position;
            let (width, height) = p.size();
            let half = width / 2.0;
            Some(Target {
                body: Body::Player(id),
                position: p.position,
                eyes: y + p.eye_height(),
                min: [x - half, y, z - half],
                max: [x + half, y + height, z + half],
            })
        });
        // предметы только из клеток вокруг коробки: на куче динамита их тысячи
        let near = self
            .drops
            .around(low.map(|v| v - 1.0), high.map(|v| v + 1.0));
        let items = near.into_iter().filter_map(|id| {
            let item = self.drops.get(&id)?;
            let (min, max) = item.bounds();
            Some(Target {
                body: Body::Item(id),
                position: item.position(),
                eyes: item.position()[1] + f64::from(0.2125_f32),
                min,
                max,
            })
        });
        let tnt = self.tnt.iter().map(|(&id, lit)| {
            let (min, max) = lit.bounds();
            Target {
                body: Body::Tnt(id),
                position: lit.position,
                eyes: lit.position[1],
                min,
                max,
            }
        });
        // задет и сам дракон, и каждая его часть: мимо передышки проходит сильнейший удар
        let dragons = self.dragons.iter().flat_map(|(&id, dragon)| {
            let whole = (BODY, dragon.position, dragon.bounds());
            let parts = (0..PARTS.len()).map(move |i| (i, dragon.parts[i], dragon.part_box(i)));
            std::iter::once(whole)
                .chain(parts)
                .map(move |(part, position, (min, max))| Target {
                    body: Body::Dragon(id, part),
                    position,
                    eyes: position[1] + (max[1] - min[1]) * 0.85,
                    min,
                    max,
                })
        });
        players
            .chain(items)
            .chain(tnt)
            .chain(dragons)
            .chain(self.blast_mobs(low, high))
            .filter(|t| (0..3).all(|i| t.min[i] < high[i] && t.max[i] > low[i]))
            .collect()
    }

    /// `hurtEntities`. Возвращает толчки игроков: их клиенты применяют сами.
    fn hurt_targets(
        &mut self,
        boom: &Boom,
        targets: &[Target],
        seen: &[f32],
        service: &ChunkService,
    ) -> Vec<(u64, [f64; 3])> {
        let mut pushed = Vec::new();
        let (center, reach) = (boom.center, boom.radius * 2.0);
        for (target, &exposure) in targets.iter().zip(seen) {
            let [x, y, z] = target.position;
            let square: f64 = [x - center[0], y - center[1], z - center[2]]
                .iter()
                .map(|v| v * v)
                .sum();
            let distance = square.sqrt() / f64::from(reach);
            if distance > 1.0 {
                continue;
            }
            let away = normalize([x - center[0], target.eyes - center[1], z - center[2]]);
            let power = (1.0 - distance) * f64::from(exposure);
            let damage = ((power * power + power) / 2.0 * 7.0 * f64::from(reach) + 1.0) as f32;
            let multiplier = f64::from(boom.gust.map_or(1.0, |g| g.push));
            let strength = (1.0 - distance) * f64::from(exposure) * multiplier;
            if let Some(gust) = boom.gust {
                self.blow_away(target, away.map(|v| v * strength), gust, &mut pushed);
                continue;
            }
            match target.body {
                Body::Player(id) => {
                    let resistance = self.blast_resistance(id);
                    let knockback = away.map(|v| v * strength * (1.0 - resistance));
                    let flying = self
                        .players
                        .get(&id)
                        .is_some_and(|p| p.creative() && p.flying);
                    let damage = self.scaled(damage);
                    self.hurt(id, boom.cause, damage, service);
                    if !flying {
                        pushed.push((id, knockback));
                    }
                }
                Body::Item(id) => {
                    let Some(mut item) = self.drops.remove(&id) else {
                        continue;
                    };
                    let knockback = away.map(|v| v * strength);
                    let immune =
                        self.shared.item_table.name(item.item()) == "minecraft:nether_star";
                    if item.blasted(if immune { 0.0 } else { damage }, knockback) {
                        self.drops.insert(id, item);
                    } else {
                        self.forget_drop(id, &item);
                    }
                }
                Body::Mob(id) => {
                    let own = boom.skull.and_then(|s| s.owner);
                    if own.is_some() && self.mob_uuid(id) == own {
                        continue;
                    }
                    let knockback = away.map(|v| v * strength);
                    self.blast_mob(id, damage, knockback, service);
                }
                Body::Dragon(id, part) => {
                    self.hurt_dragon(id, part, damage, Harm::Explosion, None);
                }
                Body::Tnt(id) => {
                    if let Some(lit) = self.tnt.get_mut(&id) {
                        for (speed, away) in lit.velocity.iter_mut().zip(away) {
                            *speed += away * strength;
                        }
                    }
                }
            }
        }
        pushed
    }

    /// Порыв ветра не ранит, только толкает.
    fn blow_away(
        &mut self,
        target: &Target,
        push: [f64; 3],
        gust: Gust,
        pushed: &mut Vec<(u64, [f64; 3])>,
    ) {
        match target.body {
            Body::Player(id) => {
                let resistance = self.blast_resistance(id);
                let at = target.position[1];
                let Some(player) = self.players.get_mut(&id) else {
                    return;
                };
                if !(player.creative() && player.flying) {
                    pushed.push((id, push.map(|v| v * (1.0 - resistance))));
                }
                // подброшенный зарядом разбивается только с того, что ниже места порыва; прочий
                // порыв отсрочку, наоборот, снимает
                if gust.charge {
                    player.advances.blasted = Some(player.position);
                    player.vitals.shield_fall(at);
                } else if let Some((_, grace)) = &mut player.vitals.impulse {
                    *grace = 0;
                }
            }
            Body::Item(id) => {
                if let Some(mut item) = self.drops.remove(&id) {
                    if item.blasted(0.0, push) {
                        self.drops.insert(id, item);
                    } else {
                        self.forget_drop(id, &item);
                    }
                }
            }
            Body::Mob(id) => self.push_mob(id, push),
            Body::Tnt(id) => {
                if let Some(lit) = self.tnt.get_mut(&id) {
                    for (speed, push) in lit.velocity.iter_mut().zip(push) {
                        *speed += push;
                    }
                }
            }
            Body::Dragon(..) => {}
        }
    }

    fn gust_blocks(&mut self, chunk: (i32, i32), mut blocks: Vec<Pos>, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        // `Util.shuffle`
        for i in (1..blocks.len()).rev() {
            let other = self.random.next_int_bounded(i as i32 + 1) as usize;
            blocks.swap(i, other);
        }
        let random = &mut self.random;
        let looked = service.edit(chunk, |view| {
            let lit = |&pos: &Pos| placement::gust(data, view, pos, random);
            blocks.into_iter().filter(lit).collect::<Vec<_>>()
        });
        let Some((candles, edited)) = looked else {
            return;
        };
        self.publish(edited);
        for pos in candles {
            let state = self.block(pos);
            self.put_out(pos, state, service);
        }
    }

    /// Урон взрыва растет и падает со сложностью (`scaling: always`).
    fn scaled(&self, damage: f32) -> f32 {
        match self.shared.difficulty() {
            0 => 0.0,
            1 => (damage / 2.0 + 1.0).min(damage),
            3 => damage * 3.0 / 2.0,
            _ => damage,
        }
    }

    /// Защита от взрывов гасит и толчок: по 0,15 за уровень с каждой надетой вещи.
    fn blast_resistance(&self, id: u64) -> f64 {
        let Some(player) = self.players.get(&id) else {
            return 0.0;
        };
        let levels: i32 = super::health::ARMOR
            .filter_map(|slot| player.inventory[slot].as_ref())
            .flat_map(|stack| self.shared.loot.enchantments(stack))
            .filter(|(name, _)| name == "minecraft:blast_protection")
            .map(|(_, level)| level)
            .sum();
        (f64::from(levels) * 0.15).min(1.0)
    }

    fn send_explosion(
        &self,
        center: [f64; 3],
        radius: f32,
        blocks: usize,
        pushed: &[(u64, [f64; 3])],
        gust: bool,
    ) {
        let blast = &self.shared.blast;
        for (&id, player) in &self.players {
            let square: f64 = (0..3)
                .map(|i| (player.position[i] - center[i]).powi(2))
                .sum();
            if square >= SENT_WITHIN {
                continue;
            }
            let packet = play::explode(&play::Explosion {
                center,
                radius,
                blocks: blocks as i32,
                knockback: pushed.iter().find(|p| p.0 == id).map(|p| p.1),
                particle: match (gust, radius < 2.0) {
                    (false, true) => blast.small,
                    (false, false) => blast.large,
                    (true, true) => blast.gust_small,
                    (true, false) => blast.gust_large,
                },
                sound: if gust { blast.burst } else { blast.sound },
                debris: if gust {
                    Vec::new()
                } else {
                    vec![(blast.poof, 0.5, 1.0, 1), (blast.smoke, 1.0, 1.0, 1)]
                },
            });
            player.out.packet(packet);
        }
    }

    /// Добыча взрыва: одинаковые вещи собираются в стопки и выпадают у первого из своих блоков.
    fn drop_exploded(&mut self, destroyed: Vec<Destroyed>, radius: Option<f32>) {
        let shared = self.shared;
        let mut piles: Vec<(Pos, Stack)> = Vec::new();
        for block in destroyed {
            let broken = Broken {
                data: &shared.world.blocks,
                state: block.state,
                above: block.above,
                below: block.below,
                by: None,
                explosion: radius,
                nbt: block.nbt.as_deref(),
            };
            let loot = &shared.loot;
            for stack in loot.break_block(&shared.item_table, &broken, shared.world.seed) {
                pile(&shared.item_table, &mut piles, block.pos, stack);
            }
        }
        for (pos, stack) in piles {
            self.pop_resource(pos, stack);
        }
    }
}

/// `StackCollector.tryMerge`: добавляет стопку к уже набранным.
fn pile(table: &Items, piles: &mut Vec<(Pos, Stack)>, pos: Pos, mut stack: Stack) {
    for (_, pile) in piles.iter_mut() {
        let most = table.max_stack(pile);
        if pile.same(&stack) && pile.count + stack.count <= most {
            let moved = (most.min(PILE) - pile.count).min(stack.count);
            pile.count += moved;
            stack.count -= moved;
            if stack.count <= 0 {
                return;
            }
        }
    }
    piles.push((pos, stack));
}
