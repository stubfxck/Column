//! Эндермен: злится от взгляда, телепортируется от стрел и воды, носит блоки (`EnderMan`).

use column_protocol::clientbound::play;
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::flag;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::super::Game;
use super::{Mob, Wish, cell, facing, squared, turn};
use crate::items::Stack;
use crate::mobs::Kind;
use crate::placement::{self, Pos, ray};
use crate::rules::Rule;

/// Прибавка к скорости, пока есть цель (`SPEED_MODIFIER_ATTACKING`).
const RUSH: f64 = 0.15;
/// Узость конуса взгляда.
const GAZE: f64 = 0.025;
/// Столько тиков надо смотреть, чтобы эндермен кинулся.
const PATIENCE: i32 = 5;
/// Дальше этого от взгляда он не замирает, а дальше него же догоняет прыжком.
const FREEZE: f64 = 256.0;
/// Событие сущности: частицы телепорта.
const SPARKS: u8 = 46;
/// Ячейка шлема в инвентаре.
const HEAD: usize = 5;
/// Урон воды за тик.
const WATER_HURTS: f32 = 1.0;

/// Урон этих видов эндермен не получает, а уходит от него (`IS_PROJECTILE` и зелья).
const DODGED: [&str; 6] = [
    "minecraft:arrow",
    "minecraft:trident",
    "minecraft:thrown",
    "minecraft:fireball",
    "minecraft:mob_projectile",
    "minecraft:indirect_magic",
];

pub(super) fn dodged(cause: &str) -> bool {
    DODGED.contains(&cause)
}

/// Что за блок носит эндермен, по записи из мира.
pub(super) fn carried_name(record: &Tag) -> Option<&str> {
    record.get("Name")?.as_str()
}

impl Game<'_> {
    /// Тик эндермена: цель, взгляды, прыжки и блоки. Движение возвращает пожеланием.
    pub(super) fn ender(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> Wish {
        self.mutter(mob, kind);
        if self.daylight_drives(mob, kind) {
            return Wish::default();
        }
        self.mind_grudge(mob, kind);
        if mob.brain.target.is_none() {
            mob.brain.stared = false;
            self.notice_stare(id, mob, kind);
        }
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        let Some((target, at)) = prey else {
            mob.brain.away = 0;
            if mob.brain.watching.is_none() {
                self.fiddle(mob, service);
            }
            return self.roam(mob, kind);
        };
        let apart = squared(at, mob.position);
        let player = &self.players[&target];
        let eyes = [at[0], at[1] + player.eye_height(), at[2]];
        if self.stares(mob, kind, target) {
            mob.brain.away = 0;
            if apart < 16.0 {
                self.blink(id, mob, kind);
            }
            if apart <= FREEZE {
                let (yaw, pitch) = facing(mob.eyes(kind), eyes);
                mob.head = turn(mob.head, yaw, 30.0);
                mob.pitch = pitch.clamp(-40.0, 40.0);
                mob.brain.path.clear();
                return Wish::default();
            }
        } else if apart > FREEZE {
            mob.brain.away += 1;
            if mob.brain.away > 30 && self.blink_towards(id, mob, kind, eyes) {
                mob.brain.away = 0;
            }
        }
        let mut wish = self.hunt(id, mob, kind, target, at, service);
        if wish.speed > 0.0 {
            wish.speed *= (kind.speed + RUSH) / kind.speed;
        }
        wish
    }

    /// Днем под открытым небом эндермену не по себе: цель забывается, сам он уходит.
    fn daylight_drives(&mut self, mob: &mut Mob, kind: &Kind) -> bool {
        if mob.age < mob.brain.since + 600
            || self.dark()
            || !self.open_sky(mob.eyes(kind))
            || self.random.next_float() * 30.0 >= 1.2
        {
            return false;
        }
        forget(mob);
        self.teleport_randomly(mob, kind);
        true
    }

    /// Злость выдыхается, пропавшая цель забывается.
    fn mind_grudge(&mut self, mob: &mut Mob, kind: &Kind) {
        let Some(target) = mob.brain.target else {
            return;
        };
        // удар игрока заводит злость заново
        if mob.brain.anger <= 0 {
            mob.brain.anger = 400 + self.random.next_int_bounded(381);
            mob.brain.since = mob.age;
        }
        mob.brain.anger -= 1;
        let kept = self
            .prey(target)
            .is_some_and(|at| squared(at, mob.position) <= kind.follow.powi(2));
        if !kept || mob.brain.anger == 0 {
            forget(mob);
        }
    }

    /// Ищет смотрящего в глаза; после короткой паузы он становится целью.
    fn notice_stare(&mut self, id: i32, mob: &mut Mob, kind: &Kind) {
        if mob.brain.pending.is_none() {
            if (mob.age + id) % 2 != 0 {
                return;
            }
            let mut near: Vec<(f64, u64)> = self
                .players
                .keys()
                .filter_map(|&who| Some((squared(self.prey(who)?, mob.position), who)))
                .filter(|&(apart, _)| apart <= kind.follow.powi(2))
                .collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let found = near
                .into_iter()
                .find(|&(_, who)| self.stares(mob, kind, who));
            if let Some((_, who)) = found {
                mob.brain.pending = Some((who, PATIENCE));
                mob.brain.stared = true;
            }
            return;
        }
        let Some((who, left)) = mob.brain.pending else {
            return;
        };
        if !self.stares(mob, kind, who) {
            mob.brain.pending = None;
            return;
        }
        mob.brain.stared = true;
        if let Some(at) = self.prey(who) {
            mob.head = turn(mob.head, facing(mob.position, at).0, 10.0);
        }
        if left > 1 {
            mob.brain.pending = Some((who, left - 1));
        } else {
            mob.brain.pending = None;
            mob.brain.target = Some(who);
        }
    }

    /// `isBeingStaredBy`: игрок без маски смотрит прямо в глаза и ничто не мешает.
    fn stares(&self, mob: &Mob, kind: &Kind, who: u64) -> bool {
        let Some(at) = self.prey(who) else {
            return false;
        };
        let player = &self.players[&who];
        if self.disguised(who) {
            return false;
        }
        let eyes = [at[0], at[1] + player.eye_height(), at[2]];
        let theirs = mob.eyes(kind);
        let way: [f64; 3] = std::array::from_fn(|a| theirs[a] - eyes[a]);
        let length = way.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length < 1.0e-6 {
            return false;
        }
        let (yaw, pitch) = (
            f64::from(player.rotation.0).to_radians(),
            f64::from(player.rotation.1).to_radians(),
        );
        let look = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        let dot: f64 = (0..3).map(|a| look[a] * way[a] / length).sum();
        dot > 1.0 - GAZE / length && self.sees(eyes, theirs)
    }

    /// Шлем из тега `gaze_disguise_equipment` прячет взгляд.
    fn disguised(&self, who: u64) -> bool {
        let worn = self
            .players
            .get(&who)
            .and_then(|p| p.inventory[HEAD].as_ref());
        let Some(helmet) = worn.map(|s| s.item) else {
            return false;
        };
        self.shared
            .registries
            .tag("item", "minecraft:gaze_disguise_equipment")
            .is_some_and(|tag| tag.contains(&helmet))
    }

    /// Телепорт в случайное место в кубе 64 на 64 на 64.
    fn teleport_randomly(&mut self, mob: &mut Mob, kind: &Kind) -> bool {
        let [x, y, z] = mob.position;
        let goal = [
            x + (self.random.next_double() - 0.5) * 64.0,
            y + f64::from(self.random.next_int_bounded(64) - 32),
            z + (self.random.next_double() - 0.5) * 64.0,
        ];
        self.teleport_to(mob, kind, goal)
    }

    /// Прыжок на шестнадцать блоков в сторону цели (`teleportTowards`).
    fn blink_towards(&mut self, id: i32, mob: &mut Mob, kind: &Kind, eyes: [f64; 3]) -> bool {
        let [x, y, z] = mob.position;
        let way = [x - eyes[0], y + kind.height / 2.0 - eyes[1], z - eyes[2]];
        let length = way.iter().map(|v| v * v).sum::<f64>().sqrt().max(1.0e-6);
        let goal = [
            x + (self.random.next_double() - 0.5) * 8.0 - way[0] / length * 16.0,
            y + f64::from(self.random.next_int_bounded(16) - 8) - way[1] / length * 16.0,
            z + (self.random.next_double() - 0.5) * 8.0 - way[2] / length * 16.0,
        ];
        let jumped = self.teleport_to(mob, kind, goal);
        if jumped {
            self.send_to_all(&mob.watchers, &play::entity_event(id, SPARKS));
        }
        jumped
    }

    /// Уходит от стрелы: `true`, если это эндермен и он смог.
    pub(in crate::game) fn mob_dodges(&mut self, id: i32) -> bool {
        let kinds = &self.shared.kinds;
        let ender = self
            .mobs
            .get(&id)
            .is_some_and(|m| kinds.get(m.kind).enderman() && m.alive());
        if !ender {
            return false;
        }
        let Some(mut mob) = self.mobs.remove(&id) else {
            return false;
        };
        let kind = self.shared.kinds.get(mob.kind);
        let jumped = (0..64).any(|_| self.blink(id, &mut mob, kind));
        self.mobs.insert(id, mob);
        jumped
    }

    /// Случайный прыжок с частицами.
    pub(super) fn blink(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> bool {
        let jumped = self.teleport_randomly(mob, kind);
        if jumped {
            self.send_to_all(&mob.watchers, &play::entity_event(id, SPARKS));
        }
        jumped
    }

    /// Встает на твердое под `goal`, если там сухо и есть место.
    fn teleport_to(&mut self, mob: &mut Mob, kind: &Kind, goal: [f64; 3]) -> bool {
        let (x, mut y, z) = cell(goal);
        let min = self.dimension.vert.min_y;
        let data = &self.shared.world.blocks;
        let holds = |state: StateId| data.has(state, flag::BLOCKS_MOTION);
        if self.surface(x, z).is_none() {
            return false;
        }
        while y > min && !holds(self.block((x, y, z))) {
            y -= 1;
        }
        let floor = self.block((x, y, z));
        if !holds(floor) || data.has(floor, flag::WATER) {
            return false;
        }
        let at = [goal[0], f64::from(y + 1), goal[2]];
        let half = kind.width / 2.0;
        let low = [at[0] - half, at[1], at[2] - half];
        let high = [at[0] + half, at[1] + kind.height, at[2] + half];
        let [water, lava] = self.wade_box(low, high, at[1], &mut [0.0; 3]);
        if water.height > 0.0 || lava.height > 0.0 || !self.room(low, high) {
            return false;
        }
        let pitch = 1.0;
        self.sound_from(
            mob.position,
            "minecraft:entity.enderman.teleport",
            super::HOSTILE_SOUNDS,
            1.0,
            pitch,
            None,
        );
        mob.position = at;
        mob.velocity = [0.0; 3];
        mob.fall = 0.0;
        mob.brain.path.clear();
        self.sound_from(
            at,
            "minecraft:entity.enderman.teleport",
            super::HOSTILE_SOUNDS,
            1.0,
            pitch,
            None,
        );
        true
    }

    /// Свободна ли коробка от блоков.
    fn room(&self, low: [f64; 3], high: [f64; 3]) -> bool {
        let (from, to) = (cell(low), cell(high.map(|v| v - 1.0e-7)));
        let shapes = &self.shared.world.blocks.collision;
        (from.0..=to.0).all(|x| {
            (from.1..=to.1).all(|y| {
                (from.2..=to.2).all(|z| {
                    let at = (x, y, z);
                    shapes.boxes(self.block(at), at).iter().all(|b| {
                        let base = [f64::from(x), f64::from(y), f64::from(z)];
                        !(0..3).all(|a| base[a] + b[a] < high[a] && base[a] + b[a + 3] > low[a])
                    })
                })
            })
        })
    }

    /// Берет блок из тега `enderman_holdable` или ставит тот, что в руках.
    fn fiddle(&mut self, mob: &mut Mob, service: &ChunkService) {
        if !self.shared.rules.on(Rule::MobGriefing) {
            return;
        }
        // цели выбираются через тик, поэтому вдвое чаще
        let odds = if mob.carried.is_some() { 2000 } else { 20 };
        if self.random.next_int_bounded(odds) != 0 {
            return;
        }
        let [x, y, z] = mob.position;
        let span = if mob.carried.is_some() { 1.0 } else { 2.0 };
        let tall = span + 1.0;
        let at = cell([
            x - span + self.random.next_double() * span * 2.0,
            y + self.random.next_double() * if span == 1.0 { 2.0 } else { tall },
            z - span + self.random.next_double() * span * 2.0,
        ]);
        match mob.carried {
            Some(state) => self.set_down(mob, at, state, service),
            None => self.lift_block(mob, at, service),
        }
    }

    fn lift_block(&mut self, mob: &mut Mob, at: Pos, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let state = self.block(at);
        if !placement::tagged(data, "minecraft:enderman_holdable", state) {
            return;
        }
        // дотянуться можно только до того, что видно
        let level = f64::from(at.1) + 0.5;
        let from = [
            mob.position[0].floor() + 0.5,
            level,
            mob.position[2].floor() + 0.5,
        ];
        let to = [f64::from(at.0) + 0.5, level, f64::from(at.2) + 0.5];
        let first = ray::impact(data, |pos| self.block(pos), from, to);
        if first.is_some_and(|(_, hit)| hit != at) {
            return;
        }
        let taken = data.reg.default_state(data.reg.name(state));
        let random = &mut self.random;
        let result = service.edit((at.0 >> 4, at.2 >> 4), |view| {
            placement::replace(data, view, at, data.air, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
            mob.carried = taken;
            mob.persistent = true;
        }
    }

    fn set_down(&mut self, mob: &mut Mob, at: Pos, state: StateId, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let below = (at.0, at.1 - 1, at.2);
        let floor = self.block(below);
        let cube = [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
        let full = data.collision.boxes(floor, below).as_ref() == cube;
        if !data.is_air_state(self.block(at))
            || floor == data.bedrock
            || !full
            || self.occupied_by_someone(
                [f64::from(at.0), f64::from(at.1), f64::from(at.2)],
                [
                    f64::from(at.0) + 1.0,
                    f64::from(at.1) + 1.0,
                    f64::from(at.2) + 1.0,
                ],
            )
        {
            return;
        }
        let random = &mut self.random;
        let result = service.edit((at.0 >> 4, at.2 >> 4), |view| {
            let holds = placement::survives(data, view, state, at);
            if holds {
                placement::replace(data, view, at, state, random);
            }
            holds
        });
        if let Some((true, edited)) = result {
            self.publish(edited);
            mob.carried = None;
        }
    }

    /// Блок из рук выпадает, будто добытый с "шелковым касанием".
    pub(super) fn drop_carried(&mut self, mob: &Mob) {
        let Some(state) = mob.carried else {
            return;
        };
        let name = self.shared.world.blocks.reg.name(state).to_string();
        if let Ok(item) = self.shared.registries.id("item", &name) {
            self.drop_contents(cell(mob.position), Stack::new(item, 1));
        }
    }

    /// Вода и дождь жгут эндермена.
    pub(super) fn soaked(&self, mob: &Mob, kind: &Kind) -> bool {
        self.wet(mob.position) || self.wet(mob.eyes(kind))
    }

    /// Шум при уроне от воды и повод сбежать.
    pub(super) fn water_damage(&mut self, id: i32, mob: &mut Mob, service: &ChunkService) {
        let around = super::Blow {
            player: None,
            from: None,
            kind: Some("minecraft:drown"),
        };
        self.harm_mob(id, mob, WATER_HURTS, around, false, service);
    }
}

fn forget(mob: &mut Mob) {
    mob.brain.target = None;
    mob.brain.pending = None;
    mob.brain.anger = 0;
    mob.brain.stared = false;
    mob.brain.path.clear();
}
