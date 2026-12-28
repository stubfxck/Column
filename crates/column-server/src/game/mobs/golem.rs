//! Железный и снежный големы (`IronGolem`, `SnowGolem`): кого бьют, как кидают снежки, снежный
//! след и таяние.

use column_protocol::clientbound::play;
use column_worldgen::fluid::Fluid;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Blow, Game, Mob, Wish, facing, squared, turn};
use crate::game::actions::chunk_of_block;
use crate::game::projectiles::{Flies, Shot};
use crate::items::Stack;
use crate::mobs::Kind;
use crate::placement;
use crate::rules::Rule;

pub(super) const IRON: &str = "minecraft:iron_golem";
pub(super) const SNOW: &str = "minecraft:snow_golem";
/// Бит тыквы в поле снежного голема.
const PUMPKIN: u8 = 16;
/// Ближе этого железный достает рукой, сверх половин ширины.
const MELEE: f64 = 0.83;
const COOLDOWN: i32 = 20;
/// `RangedAttackGoal` снежного: дальность и пауза между бросками.
const THROW_RANGE: f64 = 10.0;
const THROW_PAUSE: i32 = 20;
/// Биомы, где снежный голем тает (`gameplay/snow_golem_melts`).
const MELTING: [&str; 7] = [
    "desert",
    "badlands",
    "eroded_badlands",
    "wooded_badlands",
    "savanna",
    "savanna_plateau",
    "windswept_savanna",
];

pub(super) fn golem(kind: &Kind) -> bool {
    kind.name == IRON || kind.name == SNOW
}

/// Поле метаданных голема, каким его знает клиент без подсказок.
pub(super) fn plain_flags(kind: &Kind) -> u8 {
    if kind.name == SNOW { PUMPKIN } else { 0 }
}

/// Оно же на самом деле: тыква на снежном, «построен игроком» у железного.
pub(super) fn flags(mob: &Mob, kind: &Kind) -> u8 {
    match kind.name.as_str() {
        SNOW if !mob.sheared => PUMPKIN,
        IRON => u8::from(mob.built),
        _ => 0,
    }
}

/// Урон железного голема: от половины своего до полутора.
pub(super) fn fist(kind: &Kind, random: &mut impl Random) -> f32 {
    let whole = kind.damage as i32;
    kind.damage / 2.0 + random.next_int_bounded(whole.max(1)) as f32
}

impl Game<'_> {
    pub(super) fn golem_think(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> Wish {
        self.mutter(mob, kind);
        let iron = kind.name == IRON;
        // построенный игроком на игроков не нападает, снежному они и вовсе не враги
        if mob.built || !iron {
            mob.brain.target = None;
        }
        if let Some(target) = mob.brain.target {
            let limit = (kind.follow.max(16.0) * 1.5).powi(2);
            match self.prey(target) {
                Some(at) if squared(at, mob.position) <= limit => {
                    return self.hunt(id, mob, kind, target, at, service);
                }
                _ => mob.brain.target = None,
            }
        }
        if mob.brain.quarry.is_none() && (mob.age + id) % 10 == 0 {
            mob.brain.quarry = self.golem_foe(id, mob, kind);
        }
        if let Some(foe) = mob.brain.quarry {
            let wish = if iron {
                self.golem_punch(id, mob, kind, foe, service)
            } else {
                self.golem_throw(mob, kind, foe)
            };
            match wish {
                Some(wish) => return wish,
                None => mob.brain.quarry = None,
            }
        }
        if mob.leash.is_some() {
            return self.heel(mob, kind);
        }
        self.roam(mob, kind)
    }

    /// Ближайшее чудовище: железный не трогает криперов, снежный целится только в видимых.
    fn golem_foe(&mut self, id: i32, mob: &Mob, kind: &Kind) -> Option<i32> {
        let shared = self.shared;
        let iron = kind.name == IRON;
        let reach = kind.follow.max(16.0);
        let low = mob.position.map(|v| v - reach);
        let high = mob.position.map(|v| v + reach);
        let mut found: Vec<(f64, i32)> = self
            .mobs_around(low, high)
            .into_iter()
            .filter(|&other| other != id)
            .filter_map(|other| {
                let foe = self.mobs.get(&other).filter(|m| m.alive())?;
                let look = shared.kinds.get(foe.kind);
                let wanted = look.monster && !(iron && look.name == "minecraft:creeper");
                let distance = squared(foe.position, mob.position);
                (wanted && distance <= reach * reach).then_some((distance, other))
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let eyes = mob.eyes(kind);
        found.into_iter().map(|(_, other)| other).find(|other| {
            let foe = self.mobs.get(other);
            iron || foe.is_some_and(|f| self.sees(eyes, f.eyes(shared.kinds.get(f.kind))))
        })
    }

    /// Погоня и удар железного голема; `None`, если гнаться больше не за кем.
    fn golem_punch(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        foe: i32,
        service: &ChunkService,
    ) -> Option<Wish> {
        let shared = self.shared;
        let prey = self.mobs.get(&foe).filter(|m| m.alive())?;
        let look = shared.kinds.get(prey.kind);
        let at = prey.position;
        if squared(at, mob.position) > (kind.follow.max(16.0) * 2.0).powi(2) {
            return None;
        }
        let (width, height) = prey.dimensions(look);
        let eyes = prey.eyes(look);
        let (yaw, pitch) = facing(mob.eyes(kind), eyes);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        let reach = kind.width / 2.0 + MELEE + width / 2.0;
        let [x, y, z] = mob.position;
        let close = (at[0] - x).abs() < reach
            && (at[2] - z).abs() < reach
            && at[1] < y + kind.height
            && at[1] + height > y;
        if close {
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            if mob.brain.cooldown == 0 && self.sees(mob.eyes(kind), eyes) {
                mob.brain.cooldown = COOLDOWN;
                self.golem_hit(id, mob, kind, foe, service);
            }
            return Some(Wish::default());
        }
        mob.brain.repath -= 1;
        if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
            mob.brain.repath = 10 + self.random.next_int_bounded(5);
            mob.brain.path = self.find_path(mob.position, at, kind);
        }
        mob.brain.pace = 1.0;
        Some(self.follow_path(mob, kind))
    }

    /// Замах железного голема виден и слышен, а ударенный взлетает.
    pub(super) fn golem_swing(&mut self, id: i32, mob: &Mob) {
        self.send_to_all(&mob.watchers, &play::entity_event(id, 4));
        self.voice_named(mob, "minecraft:entity.iron_golem.attack", 1.0);
    }

    fn golem_hit(&mut self, id: i32, mob: &Mob, kind: &Kind, foe: i32, service: &ChunkService) {
        self.golem_swing(id, mob);
        let damage = fist(kind, &mut self.random);
        let Some(mut prey) = self.mobs.remove(&foe) else {
            return;
        };
        let look = self.shared.kinds.get(prey.kind);
        let blow = Blow {
            player: None,
            from: Some(mob.position),
            kind: Some("minecraft:mob_attack"),
        };
        if self.harm_mob(foe, &mut prey, damage, blow, true, service) {
            prey.velocity[1] += 0.4 * (1.0 - look.sturdy).max(0.0);
            // чудовище отвечает тому, кто его ударил
            if look.monster {
                prey.brain.quarry = Some(id);
            }
        }
        self.mobs.insert(foe, prey);
    }

    /// Снежный голем держится в десяти блоках и раз в секунду кидает снежок.
    fn golem_throw(&mut self, mob: &mut Mob, kind: &Kind, foe: i32) -> Option<Wish> {
        let shared = self.shared;
        let prey = self.mobs.get(&foe).filter(|m| m.alive())?;
        let at = prey.position;
        let eyes = prey.eyes(shared.kinds.get(prey.kind));
        let distance = squared(at, mob.position).sqrt();
        if distance > kind.follow.max(16.0) * 1.5 {
            return None;
        }
        let visible = self.sees(mob.eyes(kind), eyes);
        let (yaw, pitch) = facing(mob.eyes(kind), eyes);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.pitch = pitch.clamp(-40.0, 40.0);
        mob.brain.reload -= 1;
        let near = distance <= THROW_RANGE && visible;
        if near && mob.brain.reload <= 0 {
            mob.brain.reload = THROW_PAUSE;
            self.snowball(mob, kind, at, eyes[1]);
        }
        if near {
            mob.brain.path.clear();
            mob.yaw = turn(mob.yaw, yaw, 90.0);
            return Some(Wish::default());
        }
        mob.brain.repath -= 1;
        if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
            mob.brain.repath = 10 + self.random.next_int_bounded(5);
            mob.brain.path = self.find_path(mob.position, at, kind);
        }
        mob.brain.pace = 1.25;
        Some(self.follow_path(mob, kind))
    }

    fn snowball(&mut self, mob: &Mob, kind: &Kind, at: [f64; 3], eye: f64) {
        let [x, y, z] = mob.position;
        let from = [x, y + kind.eye - 0.1, z];
        let (dx, dz) = (at[0] - x, at[2] - z);
        let dy = eye - 1.1 + dx.hypot(dz) * 0.2 - from[1];
        let size = (dx * dx + dy * dy + dz * dz).sqrt().max(1.0e-5);
        let spread = 0.017_227_5 * 12.0;
        let velocity = [dx, dy, dz].map(|v| self.random.triangle(v / size, spread) * 1.6);
        let uuid = self.new_uuid();
        let mut shot = Shot::new(Flies::Snowball, uuid, from);
        shot.launch(velocity);
        shot.owner = Some(mob.uuid);
        let ball = self.shared.registries.id("item", "minecraft:snowball").ok();
        shot.item = ball.map(|item| Stack::new(item, 1));
        self.add_shot(shot);
        let pitch = 0.4 / (self.random.next_float() * 0.4 + 0.8);
        self.voice_named(mob, "minecraft:entity.snow_golem.shoot", pitch);
    }

    /// Снежный голем тает в жарких местах и от воды, а где может, оставляет снег.
    pub(super) fn golem_care(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) {
        if kind.name != SNOW || !mob.alive() {
            return;
        }
        let [x, y, z] = mob.position;
        let feet = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let head = (feet.0, (y + kind.height).floor() as i32, feet.2);
        let data = &self.shared.world.blocks;
        let hot =
            self.dimension.id == "minecraft:the_nether" || MELTING.contains(&self.biome_at(feet));
        let wet = Fluid::of(data, self.block(feet)).is_some_and(|f| !f.lava)
            || self.raining_at(feet)
            || self.raining_at(head);
        let harmed = [(hot, "minecraft:on_fire"), (wet, "minecraft:drown")];
        for (_, cause) in harmed.into_iter().filter(|h| h.0) {
            let blow = Blow {
                player: None,
                from: None,
                kind: Some(cause),
            };
            self.harm_mob(id, mob, 1.0, blow, false, service);
        }
        if !self.shared.rules.on(Rule::MobGriefing) {
            return;
        }
        let Some(snow) = data.reg.default_state("minecraft:snow") else {
            return;
        };
        for corner in 0..4 {
            let dx = f64::from(corner % 2 * 2 - 1) * 0.25;
            let dz = f64::from(corner / 2 % 2 * 2 - 1) * 0.25;
            let at = ((x + dx).floor() as i32, feet.1, (z + dz).floor() as i32);
            if !data.is_air_state(self.block(at)) {
                continue;
            }
            let random = &mut self.random;
            let edited = service.edit(chunk_of_block(at), |view| {
                if placement::survives(data, view, snow, at) {
                    placement::replace(data, view, at, snow, random);
                }
            });
            if let Some(((), edited)) = edited {
                self.publish(edited);
            }
        }
    }
}
