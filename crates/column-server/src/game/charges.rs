//! Огненные шары гаста и всполоха (`AbstractHurtingProjectile`): летят с разгоном и без
//! тяжести, большой взрывается, малый поджигает. Большой можно отбить рукой.

use column_protocol::clientbound::play;
use column_worldgen::features::level::flag;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::eye_position;
use super::health::{Attacker, Cause};
use super::mobs::Blow;
use super::projectiles::{Flies, Shot, Target};
use super::tnt::{Boom, Skull};
use crate::effects::Instance;
use crate::placement::{self, Pos, ray};
use crate::rules::Rule;

/// Запас к дальности удара, как у существ.
const REACH_MARGIN: f64 = 3.0;
/// Отраженный игроком шар убивает гаста с одного попадания.
const REFLECTED: f32 = 1000.0;
/// Урон от прямого попадания большого и малого шара.
const LARGE_DAMAGE: f32 = 6.0;
const SMALL_DAMAGE: f32 = 5.0;
/// Череп бьет сильнее, а без хозяина как зелье вреда.
const SKULL_DAMAGE: f32 = 8.0;
const ORPHAN_DAMAGE: f32 = 5.0;
/// Малый шар поджигает на пять секунд.
const SCORCH: i32 = 100;
/// Ниже дна мира на столько блоков снаряд пропадает.
const VOID: i32 = 64;

fn cell(p: [f64; 3]) -> Pos {
    (
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    )
}

impl Game<'_> {
    /// Новый шар из точки `from` по направлению `aim`.
    pub(super) fn launch_charge(
        &mut self,
        flies: Flies,
        owner: u128,
        from: [f64; 3],
        aim: [f64; 3],
        blast: u8,
    ) {
        let length = aim.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length < 1.0e-9 {
            return;
        }
        let uuid = self.new_uuid();
        let mut shot = Shot::new(flies, uuid, from);
        shot.owner = Some(owner);
        shot.blast = blast;
        shot.launch(aim.map(|v| v / length * shot.accel));
        self.add_shot(shot);
    }

    /// Тик шара; `false`, если он во что-то попал.
    pub(super) fn fly_charge(&mut self, shot: &mut Shot, service: &ChunkService) -> bool {
        let data = &self.shared.world.blocks;
        let wet = data.has(self.block(cell(shot.position)), flag::WATER);
        let inertia = match (wet, shot.dangerous) {
            (true, _) => 0.8,
            (false, true) => 0.73,
            (false, false) => 0.95,
        };
        let speed = shot.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
        let push = if speed > 1.0e-7 {
            shot.accel / speed
        } else {
            0.0
        };
        shot.launch(shot.velocity.map(|v| (v + v * push) * inertia));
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
        if target.is_none() && wall.is_none() {
            return shot.position[1] > f64::from(self.dimension.vert.min_y - VOID);
        }
        let skull = shot.flies == Flies::WitherSkull;
        let large = shot.flies == Flies::Fireball;
        if let Some((target, _)) = target {
            if skull {
                self.skull_strikes(shot, target, service);
            } else {
                self.charge_strikes(shot, target, service);
            }
        }
        if large || skull {
            self.charge_bursts(shot, service);
        } else if target.is_none() {
            // клетка перед гранью, в которую уперся шар
            let back: [f64; 3] =
                std::array::from_fn(|a| shot.position[a] - shot.velocity[a] * 1.0e-3);
            self.charge_kindles(shot, cell(back), service);
        }
        false
    }

    /// Прямое попадание в существо.
    fn charge_strikes(&mut self, shot: &Shot, target: Target, service: &ChunkService) {
        let large = shot.flies == Flies::Fireball;
        let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        let entity = self.owner_entity(shot.owner).unwrap_or(0);
        let behind = |at: [f64; 3]| [at[0] - shot.velocity[0], at[1], at[2] - shot.velocity[2]];
        let amount = if large { LARGE_DAMAGE } else { SMALL_DAMAGE };
        match target {
            Target::Player(victim) => {
                let Some(player) = self.players.get(&victim) else {
                    return;
                };
                let (at, fire) = (player.position, player.vitals.fire);
                if !large {
                    self.ignite_player(victim, SCORCH);
                }
                let attacker = Attacker {
                    id: shooter,
                    entity,
                    position: behind(at),
                };
                let hurt =
                    self.shot_player(victim, Cause::Fireball, amount, attacker, shot, service);
                if !hurt && let Some(player) = self.players.get_mut(&victim) {
                    player.vitals.fire = fire;
                }
            }
            Target::Mob(victim) => {
                let kind = self.mob_kind_name(victim).map(str::to_string);
                let reflected = large && shooter.is_some();
                let amount = if reflected && kind.as_deref() == Some("minecraft:ghast") {
                    REFLECTED
                } else {
                    amount
                };
                if !large {
                    self.ignite_mob(victim, SCORCH);
                }
                let blow = Blow {
                    player: shooter,
                    from: self.mob_position(victim).map(behind),
                    kind: Some("minecraft:fireball"),
                };
                self.shot_mob(victim, amount, blow, service);
            }
            Target::Crystal(crystal) => self.burst_crystal(crystal, true, shooter, service),
            Target::Dragon(_) => {}
        }
    }

    /// Прямое попадание черепа: сильный удар, иссушение, а убийство лечит хозяина.
    fn skull_strikes(&mut self, shot: &Shot, target: Target, service: &ChunkService) {
        let owner = shot.owner.and_then(|uuid| self.mob_by_uuid(uuid));
        let behind = |at: [f64; 3]| [at[0] - shot.velocity[0], at[1], at[2] - shot.velocity[2]];
        let (kind, amount) = match owner {
            Some(_) => ("minecraft:wither_skull", SKULL_DAMAGE),
            None => ("minecraft:magic", ORPHAN_DAMAGE),
        };
        let slain = match target {
            Target::Player(victim) => {
                let Some(player) = self.players.get(&victim) else {
                    return;
                };
                let at = player.position;
                let attacker = Attacker {
                    id: None,
                    entity: owner.unwrap_or(0),
                    position: behind(at),
                };
                let Some(&damage) = self.shared.damage_types.get(kind) else {
                    return;
                };
                let cause = Cause::named(damage, owner.is_some());
                if !self.shot_player(victim, cause, amount, attacker, shot, service) {
                    return;
                }
                // секунды иссушения по сложности
                let ticks = match self.shared.difficulty() {
                    2 => 200,
                    3 => 800,
                    _ => 0,
                };
                if ticks > 0
                    && let Some(wither) = self.shared.effects.id("minecraft:wither")
                {
                    self.add_effect(victim, Instance::new(wither, ticks, 1));
                }
                self.players
                    .get(&victim)
                    .is_some_and(|p| !p.vitals.alive())
            }
            Target::Mob(victim) => {
                let blow = Blow {
                    player: None,
                    from: self.mob_position(victim).map(behind),
                    kind: Some(kind),
                };
                self.shot_mob(victim, amount, blow, service)
                    && self.mob_box(victim).is_none()
            }
            Target::Crystal(crystal) => {
                self.burst_crystal(crystal, true, None, service);
                false
            }
            Target::Dragon(_) => false,
        };
        if slain && let Some(owner) = owner {
            self.heal_mob(owner, 5.0);
        }
    }

    /// Взрыв большого шара и черепа; правило `mob_griefing` бережет блоки.
    fn charge_bursts(&mut self, shot: &Shot, service: &ChunkService) {
        let grief = self.shared.rules.on(Rule::MobGriefing);
        let center = shot.position();
        let owner = shot
            .owner
            .and_then(|uuid| self.mob_by_uuid(uuid))
            .and_then(|id| self.mob_title(id));
        if let Some(owner) = owner {
            let now = self.game_time;
            for player in self.players.values_mut() {
                let apart: f64 = (0..3)
                    .map(|a| (player.position[a] - center[a]).powi(2))
                    .sum();
                if apart <= 36.0 {
                    player.vitals.remember_named(owner.clone(), now);
                }
            }
        }
        let boom = Boom {
            center,
            radius: f32::from(shot.blast),
            fire: grief && shot.flies == Flies::Fireball,
            decay: true,
            cause: Cause::Explosion,
            flooded: None,
            harmless: !grief,
            spare_rails: false,
            gust: None,
            skull: (shot.flies == Flies::WitherSkull).then_some(Skull {
                blue: shot.dangerous,
                owner: shot.owner,
            }),
        };
        self.explode(&boom, service);
    }

    /// Малый шар зажигает огонь там, где уперся в блок.
    fn charge_kindles(&mut self, shot: &Shot, at: Pos, service: &ChunkService) {
        let by_mob = shot
            .owner
            .is_some_and(|uuid| self.mob_by_uuid(uuid).is_some());
        if by_mob && !self.shared.rules.on(Rule::MobGriefing) {
            return;
        }
        let data = &self.shared.world.blocks;
        if !data.is_air_state(self.block(at)) {
            return;
        }
        let random = &mut self.random;
        let result = service.edit((at.0 >> 4, at.2 >> 4), |view| {
            placement::kindle(data, view, at, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// `deflectProjectile`: удар по большому шару разворачивает его по взгляду бьющего.
    /// `false`, если под номером не он.
    pub(super) fn deflect_charge(&mut self, id: u64, entity: i32) -> bool {
        let Some(shot) = self
            .shots
            .get(&entity)
            .filter(|s| s.flies == Flies::Fireball)
        else {
            return false;
        };
        let at = shot.position();
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if player.game_mode == super::survival::SPECTATOR || !player.vitals.alive() {
            return true;
        }
        let reach = self.attribute(player, "minecraft:entity_interaction_range") + REACH_MARGIN;
        let eyes = eye_position(player);
        let apart: f64 = (0..3).map(|a| (at[a] - eyes[a]).powi(2)).sum();
        if apart > (reach + 1.0).powi(2) {
            return true;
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
        let owner = player.uuid;
        let feet = player.position;
        let Some(shot) = self.shots.get_mut(&entity) else {
            return true;
        };
        shot.owner = Some(owner);
        shot.accel = 0.1;
        shot.launch(look);
        let packet = play::entity_position_sync(entity, at, look, shot.rotation(), false);
        let watchers = shot.watchers().clone();
        self.send_to_all(&watchers, &packet);
        self.sound_at(
            feet,
            "minecraft:entity.player.attack.nodamage",
            1.0,
            1.0,
            None,
        );
        true
    }
}
