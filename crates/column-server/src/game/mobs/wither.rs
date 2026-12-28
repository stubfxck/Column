//! Иссушитель (`WitherBoss`): 220 тиков набора сил и взрыв, три головы со своими целями, черепа,
//! полет, ломание блоков вокруг и полоса босса.

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::features::level::BlockView;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Blow, Game, Mob, Wish, facing, squared, turn};
use crate::game::actions::{chunk_of_block, eye_position};
use crate::game::health::Cause;
use crate::game::projectiles::{Flies, Shot};
use crate::game::tnt::Boom;
use crate::mobs::Kind;
use crate::placement::{self, Pos};
use crate::rules::Rule;

pub(super) const WITHER: &str = "minecraft:wither";
/// Тики набора сил после сборки.
const CHARGE: i32 = 220;
/// Полоса босса: пурпурная, сплошная, темнит небо.
const PURPLE: i32 = 5;
const DARKEN: u8 = 1;
/// Дальность основной головы, ее стрельбы и боковых голов.
const SIGHT: f64 = 40.0;
const RANGE: f64 = 20.0;
const HELD: f64 = 30.0;
const VOLLEY: i32 = 40;
/// Нежить иссушитель не трогает, и она его не ранит (`wither_friends`).
const FRIENDS: [&str; 16] = [
    "minecraft:skeleton",
    "minecraft:stray",
    "minecraft:wither_skeleton",
    "minecraft:skeleton_horse",
    "minecraft:bogged",
    "minecraft:parched",
    "minecraft:zombie_horse",
    "minecraft:camel_husk",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
    "minecraft:zoglin",
    "minecraft:drowned",
    "minecraft:husk",
    "minecraft:wither",
    "minecraft:phantom",
];

/// Цель головы.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Aim {
    Player(u64),
    Mob(i32),
}

/// Что есть только у иссушителя.
#[derive(Default)]
pub(super) struct Wither {
    /// Сколько еще копит силы.
    pub charge: i32,
    aims: [Option<Aim>; 3],
    /// Когда боковая голова думает снова и сколько раз подряд она молчала.
    next: [i32; 2],
    idle: [i32; 2],
    /// Тиков до того, как ушибленный проломит блоки вокруг.
    breaking: i32,
    /// Что уже знают клиенты: цели голов, набор сил и полоса.
    sent: [i32; 4],
    progress: f32,
}

impl Wither {
    /// Только что собранный: копит силы с нуля.
    pub(super) fn gather(&mut self) {
        self.charge = CHARGE;
    }

    /// Что сказать тому, кто только что увидел иссушителя.
    pub(super) fn introduce(&self, data: &mut Vec<EntityData>) {
        for (index, &entity) in (0..).zip(&self.sent[..3]) {
            if entity != 0 {
                data.push(EntityData::WitherTarget(index, entity));
            }
        }
        if self.charge > 0 {
            data.push(EntityData::WitherCharge(self.charge));
        }
    }

    pub(super) fn progress(&self, mob_health: f32, kind: &Kind) -> f32 {
        if self.charge > 0 {
            1.0 - self.charge as f32 / CHARGE as f32
        } else {
            (mob_health / kind.health).clamp(0.0, 1.0)
        }
    }

    /// Удар прошел: пора ломать стены, а головы меньше зевают.
    pub(super) fn bruised(&mut self) {
        if self.breaking <= 0 {
            self.breaking = 20;
        }
        for idle in &mut self.idle {
            *idle += 3;
        }
    }
}

/// Чего иссушитель не замечает вовсе: пока копит силы, ничего кроме `/kill` и пустоты.
pub(super) fn shrugs(mob: &Mob, kind: &Kind, blow: &Blow, amount: f32) -> bool {
    let fatal = amount == f32::MAX
        || matches!(
            blow.kind,
            Some("minecraft:generic_kill" | "minecraft:out_of_world")
        );
    if fatal {
        return false;
    }
    let Some(wither) = &mob.wither else {
        return false;
    };
    let armored = mob.health <= kind.health / 2.0;
    wither.charge > 0
        || matches!(blow.kind, Some("minecraft:drown" | "minecraft:wither"))
        || armored
            && matches!(
                blow.kind,
                Some("minecraft:arrow" | "minecraft:trident" | "minecraft:wind_charge")
            )
}

/// Откуда стреляет голова: средняя сверху, боковые по бокам и ниже.
fn head(mob: &Mob, index: usize) -> [f64; 3] {
    let [x, y, z] = mob.position;
    if index == 0 {
        return [x, y + 3.0, z];
    }
    let angle = f64::from(mob.yaw + 180.0 * (index as f32 - 1.0)).to_radians();
    [x + angle.cos() * 1.3, y + 2.2, z + angle.sin() * 1.3]
}

impl Game<'_> {
    pub(super) fn wither_think(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> Wish {
        let Some(mut state) = mob.wither.take() else {
            return Wish::default();
        };
        self.wither_step(id, mob, kind, &mut state, service);
        mob.wither = Some(state);
        Wish::default()
    }

    fn wither_step(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        state: &mut Wither,
        service: &ChunkService,
    ) {
        mob.velocity[1] *= 0.6;
        self.wither_flies(mob, kind, state);
        if state.charge > 0 {
            state.charge -= 1;
            if state.charge == 0 {
                self.wither_wakes(mob, kind, service);
            }
            if mob.age % 10 == 0 {
                mob.health = (mob.health + 10.0).min(kind.health);
            }
            return;
        }
        self.mutter(mob, kind);
        self.wither_aims(id, mob, kind, state);
        for side in 1..3 {
            self.wither_side(id, mob, kind, state, side);
        }
        if state.breaking > 0 {
            state.breaking -= 1;
            if state.breaking == 0 {
                self.wither_breaks(mob, service);
            }
        }
        if mob.age % 20 == 0 {
            mob.health = (mob.health + 1.0).min(kind.health);
        }
    }

    /// Где цель и на какой высоте у нее глаза, если она годится и не дальше `range`.
    fn aimed(&self, aim: Aim, from: [f64; 3], range: f64) -> Option<([f64; 3], f64)> {
        let (at, eyes) = match aim {
            Aim::Player(player) => {
                let at = self.prey(player)?;
                (at, eye_position(&self.players[&player])[1] - at[1])
            }
            Aim::Mob(other) => {
                let found = self.mobs.get(&other).filter(|m| m.alive())?;
                let look = self.shared.kinds.get(found.kind);
                if FRIENDS.contains(&look.name.as_str()) {
                    return None;
                }
                (found.position, found.eyes(look)[1] - found.position[1])
            }
        };
        (squared(at, from) <= range * range).then_some((at, eyes))
    }

    /// Все живое в коробке вокруг, что иссушителю не друг.
    fn wither_sees(&mut self, id: i32, at: [f64; 3], wide: f64, tall: f64) -> Vec<Aim> {
        let low = [at[0] - wide, at[1] - tall, at[2] - wide];
        let high = [at[0] + wide, at[1] + tall, at[2] + wide];
        let inside = |p: [f64; 3]| (0..3).all(|a| p[a] >= low[a] && p[a] <= high[a]);
        let mut found: Vec<Aim> = self
            .players
            .keys()
            .filter(|&&player| self.prey(player).is_some_and(inside))
            .map(|&player| Aim::Player(player))
            .collect();
        let near = self.mobs_around(low, high);
        found.extend(
            near.into_iter()
                .filter(|&other| other != id)
                .map(Aim::Mob)
                .filter(|&aim| self.aimed(aim, at, wide + tall).is_some()),
        );
        found
    }

    /// Основная голова: сперва обидчик, иначе ближайший; стреляет раз в две секунды.
    fn wither_aims(&mut self, id: i32, mob: &mut Mob, kind: &Kind, state: &mut Wither) {
        let from = mob.position;
        let hurt_by = mob
            .brain
            .target
            .map(Aim::Player)
            .or(mob.brain.quarry.map(Aim::Mob));
        let mut aim = hurt_by.filter(|&a| self.aimed(a, from, SIGHT).is_some());
        if aim.is_none() {
            (mob.brain.target, mob.brain.quarry) = (None, None);
            aim = state.aims[0].filter(|&a| self.aimed(a, from, SIGHT).is_some());
        }
        if aim.is_none() && (mob.age + id) % 10 == 0 {
            let all = self.wither_sees(id, from, SIGHT, SIGHT);
            let away = |a: &Aim| {
                self.aimed(*a, from, SIGHT)
                    .map_or(f64::MAX, |t| squared(t.0, from))
            };
            aim = all.into_iter().min_by(|a, b| away(a).total_cmp(&away(b)));
        }
        state.aims[0] = aim;
        mob.brain.reload = (mob.brain.reload - 1).max(0);
        let Some((at, eyes)) = aim.and_then(|a| self.aimed(a, from, SIGHT)) else {
            return;
        };
        let seen = [at[0], at[1] + eyes, at[2]];
        let (yaw, pitch) = facing(mob.eyes(kind), seen);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        if mob.brain.reload == 0
            && squared(at, from) <= RANGE * RANGE
            && self.sees(mob.eyes(kind), seen)
        {
            mob.brain.reload = VOLLEY;
            let blue = self.random.next_float() < 0.001;
            self.wither_shoots(mob, 0, [at[0], at[1] + eyes * 0.5, at[2]], blue);
        }
    }

    /// Боковая голова: своя цель, а от долгого молчания синий череп наугад.
    fn wither_side(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        state: &mut Wither,
        side: usize,
    ) {
        let index = side - 1;
        if mob.age < state.next[index] {
            return;
        }
        state.next[index] = mob.age + 10 + self.random.next_int_bounded(10);
        if self.shared.difficulty() >= 2 {
            let idle = state.idle[index];
            state.idle[index] += 1;
            if idle > 15 {
                let [x, y, z] = mob.position;
                let mut around = |v: f64, r: f64| v - r + self.random.next_double() * 2.0 * r;
                let at = [around(x, 10.0), around(y, 5.0), around(z, 10.0)];
                self.wither_shoots(mob, side, at, true);
                state.idle[index] = 0;
            }
        }
        let eyes_of = mob.eyes(kind);
        let Some(aim) = state.aims[side] else {
            let mut all = self.wither_sees(id, mob.position, 20.0, 8.0);
            all.retain(|&a| {
                self.aimed(a, mob.position, HELD)
                    .is_some_and(|(at, eyes)| self.sees(eyes_of, [at[0], at[1] + eyes, at[2]]))
            });
            if !all.is_empty() {
                let pick = self.random.next_int_bounded(all.len() as i32) as usize;
                state.aims[side] = Some(all[pick]);
            }
            return;
        };
        match self.aimed(aim, mob.position, HELD) {
            Some((at, eyes)) if self.sees(eyes_of, [at[0], at[1] + eyes, at[2]]) => {
                self.wither_shoots(mob, side, [at[0], at[1] + eyes * 0.5, at[2]], false);
                state.next[index] = mob.age + 40 + self.random.next_int_bounded(20);
                state.idle[index] = 0;
            }
            _ => state.aims[side] = None,
        }
    }

    fn wither_shoots(&mut self, mob: &Mob, index: usize, at: [f64; 3], blue: bool) {
        let from = head(mob, index);
        let aim: [f64; 3] = std::array::from_fn(|a| at[a] - from[a]);
        let length = aim.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length < 1.0e-9 {
            return;
        }
        let [x, y, z] = mob.position;
        let cell = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let event = play::level_event(1024, cell, 0);
        self.send_near(mob.position, 64.0, &event);
        let uuid = self.new_uuid();
        let mut shot = Shot::new(Flies::WitherSkull, uuid, from);
        shot.owner = Some(mob.uuid);
        shot.dangerous = blue;
        shot.launch(aim.map(|v| v / length * shot.accel));
        self.add_shot(shot);
    }

    /// `aiStep`: к цели основной головы и чуть выше нее, пока здоров.
    fn wither_flies(&mut self, mob: &mut Mob, kind: &Kind, state: &Wither) {
        let aimed = state.aims[0].and_then(|a| self.aimed(a, mob.position, SIGHT * 2.0));
        if let Some((at, _)) = aimed.filter(|_| state.charge == 0) {
            let [x, y, z] = mob.position;
            let armored = mob.health <= kind.health / 2.0;
            let mut up = mob.velocity[1];
            if y < at[1] || !armored && y < at[1] + 5.0 {
                up = up.max(0.0);
                up += f64::from(0.3f32) - up * f64::from(0.6f32);
            }
            mob.velocity[1] = up;
            let (dx, dz) = (at[0] - x, at[2] - z);
            let far = dx * dx + dz * dz;
            if far > 9.0 {
                let length = far.sqrt();
                mob.velocity[0] += dx / length * 0.3 - mob.velocity[0] * 0.6;
                mob.velocity[2] += dz / length * 0.3 - mob.velocity[2] * 0.6;
            }
        }
        let [vx, _, vz] = mob.velocity;
        if vx * vx + vz * vz > 0.05 {
            mob.yaw = vz.atan2(vx).to_degrees() as f32 - 90.0;
        }
    }

    /// Набор сил кончился: взрыв и рев на весь мир.
    fn wither_wakes(&mut self, mob: &Mob, kind: &Kind, service: &ChunkService) {
        let [x, y, z] = mob.position;
        let harmless = !self.shared.rules.on(Rule::MobGriefing);
        let boom = Boom {
            center: [x, y + kind.eye, z],
            radius: 7.0,
            fire: false,
            decay: true,
            cause: Cause::Explosion,
            flooded: None,
            harmless,
            spare_rails: false,
            gust: None,
            skull: None,
        };
        self.explode(&boom, service);
        let cell = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let event = play::global_level_event(1023, cell, 0);
        self.send_near(mob.position, f64::MAX, &event);
    }

    /// Ушибленный ломает все, что вокруг него, кроме неподвластного.
    fn wither_breaks(&mut self, mob: &Mob, service: &ChunkService) {
        if !self.shared.rules.on(Rule::MobGriefing) {
            return;
        }
        let [x, y, z] = mob.position;
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let cells: Vec<Pos> = (by..=by + 3)
            .flat_map(|cy| {
                (bz - 1..=bz + 1).flat_map(move |cz| (bx - 1..=bx + 1).map(move |cx| (cx, cy, cz)))
            })
            .collect();
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let edited = service.edit(chunk_of_block((bx, by, bz)), |view| {
            let mut broke = false;
            for &pos in &cells {
                let state = view.get(pos.0, pos.1, pos.2);
                if data.is_air_state(state)
                    || placement::tagged(data, "minecraft:wither_immune", state)
                {
                    continue;
                }
                if placement::destroy(data, view, pos, random).is_some() {
                    view.level_event(pos, 2001, i32::from(state));
                    broke = true;
                }
            }
            broke
        });
        let Some((broke, edited)) = edited else {
            return;
        };
        self.publish(edited);
        if broke {
            let event = play::level_event(1022, (bx, by, bz), 0);
            self.send_near(mob.position, 64.0, &event);
        }
    }

    /// Игрок уходит из измерения: полосы здешних иссушителей гаснут.
    pub(in crate::game) fn leave_withers(&mut self, viewer: u64) {
        let Some(player) = self.players.get(&viewer) else {
            return;
        };
        for (_, mob) in self.mobs.iter_mut() {
            if mob.wither.is_some() && mob.watchers.remove(&viewer) {
                player.out.packet(play::boss_remove(mob.uuid));
            }
        }
    }
}

/// Полоса босса для того, кто только что увидел иссушителя.
pub(super) fn bar(uuid: u128, name: Option<&Tag>, progress: f32) -> Vec<u8> {
    let name = name.cloned().unwrap_or_else(|| {
        let key = Tag::String("entity.minecraft.wither".into());
        Tag::Compound(vec![("translate".into(), key)])
    });
    play::boss_bar(uuid, &name, progress, PURPLE, 0, DARKEN)
}

/// Что изменилось у иссушителя с прошлого раза: цели голов, набор сил и полоса босса.
pub(super) fn news(
    mob: &mut Mob,
    kind: &Kind,
    entity_of: impl Fn(u64) -> i32,
    data: &mut Vec<EntityData>,
    updates: &mut Vec<Vec<u8>>,
) {
    let (health, uuid) = (mob.health, mob.uuid);
    let Some(wither) = &mut mob.wither else {
        return;
    };
    for index in 0..3 {
        let entity = match wither.aims[index] {
            Some(Aim::Player(player)) => entity_of(player),
            Some(Aim::Mob(other)) => other,
            None => 0,
        };
        if entity != wither.sent[index] {
            wither.sent[index] = entity;
            data.push(EntityData::WitherTarget(index as u8, entity));
        }
    }
    if wither.charge != wither.sent[3] {
        wither.sent[3] = wither.charge;
        data.push(EntityData::WitherCharge(wither.charge));
    }
    let progress = wither.progress(health, kind);
    if progress != wither.progress {
        wither.progress = progress;
        updates.push(play::boss_progress(uuid, progress));
    }
}
