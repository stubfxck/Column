//! Мелкие повадки: эндермит живет недолго, чешуйница зовет своих и прячется в камень, фугу
//! раздувается, шалкер уворачивается.

use column_protocol::clientbound::play;
use column_worldgen::features::level::flag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Blow, Game, Mob};
use crate::effects::Instance;
use crate::game::health::Cause;
use crate::game::survival::{CREATIVE, SPECTATOR};
use crate::mobs::Kind;
use crate::rules::Rule;

pub(super) const SILVERFISH: &str = "minecraft:silverfish";
pub(super) const ENDERMITE: &str = "minecraft:endermite";
pub(super) const PUFFERFISH: &str = "minecraft:pufferfish";
/// Сколько тиков живет эндермит.
const ENDERMITE_LIFE: i32 = 2400;
/// Через сколько тиков после удара чешуйница будит соседей.
pub(super) const RALLY: i32 = 20;
/// Камни, в которых чешуйница может спрятаться.
const HOSTS: [&str; 7] = [
    "stone",
    "cobblestone",
    "stone_bricks",
    "mossy_stone_bricks",
    "cracked_stone_bricks",
    "chiseled_stone_bricks",
    "deepslate",
];

/// Смещения от середины наружу: 0, 1, -1, 2, -2.
fn outward(limit: i32) -> impl Iterator<Item = i32> + Clone {
    (0..=limit * 2).map(|i| if i % 2 == 1 { (i + 1) / 2 } else { -i / 2 })
}

pub(super) const BOGGED: &str = "minecraft:bogged";

impl Game<'_> {
    /// Ответ на удар: шипы стоящего стража и чернила кальмара.
    pub(super) fn reflex(
        &mut self,
        mob: &mut Mob,
        kind: &Kind,
        blow: &Blow,
        service: &ChunkService,
    ) {
        self.call_backup(mob, kind, blow);
        let guardian = kind.name.ends_with("guardian");
        if guardian
            && mob.brain.path.is_empty()
            && blow.kind.is_none()
            && let Some(player) = blow.player
        {
            self.hurt(player, Cause::Thorns, 2.0, service);
        }
        let ink = match kind.name.as_str() {
            "minecraft:squid" => "minecraft:squid_ink",
            "minecraft:glow_squid" => "minecraft:glow_squid_ink",
            _ => return,
        };
        if blow.player.is_none() && blow.from.is_none() {
            return;
        }
        let [x, y, z] = mob.position;
        self.particles(ink, [x, y + 0.5, z], [0.4, 0.2, 0.4], 0.1, 30);
        let squirt = format!(
            "minecraft:entity.{}.squirt",
            &kind.name["minecraft:".len()..]
        );
        self.sound_at(mob.position, &squirt, 0.4, 1.0, None);
    }

    /// `Zombie.hurtServer`: на высшей сложности раненый зомби зовет подмогу.
    fn call_backup(&mut self, mob: &mut Mob, kind: &Kind, blow: &Blow) {
        let undead = matches!(
            kind.name.as_str(),
            "minecraft:zombie"
                | "minecraft:husk"
                | "minecraft:drowned"
                | "minecraft:zombie_villager"
        );
        let rules = &self.shared.rules;
        if !undead || self.shared.difficulty() != 3 || !rules.on(Rule::SpawnMonsters) {
            return;
        }
        let Some(target) = mob.brain.target.or(blow.player) else {
            return;
        };
        let chance = *mob
            .brain
            .backup
            .get_or_insert_with(|| self.random.next_float() * 0.1);
        if self.random.next_float() >= chance {
            return;
        }
        let own = mob.position.map(|v| v.floor() as i32);
        for _ in 0..50 {
            let [x, y, z] = own.map(|c| {
                let reach = 7 + self.random.next_int_bounded(34);
                c + reach * (self.random.next_int_bounded(3) - 1)
            });
            let middle = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            let nearest = self
                .players
                .values()
                .filter(|p| p.vitals.alive() && p.game_mode != SPECTATOR)
                .map(|p| (0..3).map(|a| (p.position[a] - middle[a]).powi(2)).sum())
                .fold(f64::INFINITY, f64::min);
            if nearest < 49.0 || !self.can_spawn(mob.kind, (x, y, z), nearest) {
                continue;
            }
            let id = self.spawn_mob(mob.kind, middle, false);
            if let Some(new) = self.mobs.get_mut(&id) {
                new.brain.target = Some(target);
                new.brain.grudge = true;
                new.brain.backup = Some(-0.05);
            }
            mob.brain.backup = Some(chance - 0.05);
            return;
        }
    }
    /// `false`, если существо пропало само.
    pub(super) fn habits(&mut self, id: i32, mob: &mut Mob, service: &ChunkService) -> bool {
        let shared = self.shared;
        match shared.kinds.get(mob.kind).name.as_str() {
            ENDERMITE => mob.persistent || mob.age < ENDERMITE_LIFE,
            SILVERFISH => {
                self.rally(mob, service);
                !self.merge(id, mob, service)
            }
            PUFFERFISH => {
                self.puff(mob, service);
                true
            }
            _ => true,
        }
    }

    /// `SilverfishWakeUpFriendsGoal`: из зараженных камней поблизости вылезают соседи.
    fn rally(&mut self, mob: &mut Mob, service: &ChunkService) {
        if mob.brain.rally == 0 || !mob.alive() {
            return;
        }
        mob.brain.rally -= 1;
        if mob.brain.rally > 0 {
            return;
        }
        let shared = self.shared;
        let [x, y, z] = mob.position.map(|v| v.floor() as i32);
        let grief = shared.rules.on(Rule::MobGriefing);
        for dy in outward(5) {
            for dx in outward(10) {
                for dz in outward(10) {
                    let pos = (x + dx, y + dy, z + dz);
                    let name = shared.world.blocks.reg.name(self.block(pos));
                    let Some(host) = name.strip_prefix("minecraft:infested_") else {
                        continue;
                    };
                    let after = if grief { "air" } else { host };
                    let after = format!("minecraft:{after}");
                    let Some(state) = shared.world.blocks.reg.default_state(&after) else {
                        continue;
                    };
                    self.set_block(pos, state, service);
                    if grief && let Some(kind) = shared.kinds.find(SILVERFISH) {
                        let at = [
                            f64::from(pos.0) + 0.5,
                            f64::from(pos.1),
                            f64::from(pos.2) + 0.5,
                        ];
                        self.spawn_mob(kind, at, false);
                    }
                    if self.random.next_bool() {
                        return;
                    }
                }
            }
        }
    }

    /// `SilverfishMergeWithStoneGoal`: без дела иногда уходит в соседний камень.
    fn merge(&mut self, id: i32, mob: &Mob, service: &ChunkService) -> bool {
        let shared = self.shared;
        if !mob.alive()
            || mob.inert
            || mob.brain.target.is_some()
            || !mob.brain.path.is_empty()
            || !shared.rules.on(Rule::MobGriefing)
            || self.random.next_int_bounded(10) != 0
        {
            return false;
        }
        let [x, y, z] = [mob.position[0], mob.position[1] + 0.5, mob.position[2]];
        let (x, y, z) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let pos = match self.random.next_int_bounded(6) {
            0 => (x, y - 1, z),
            1 => (x, y + 1, z),
            2 => (x, y, z - 1),
            3 => (x, y, z + 1),
            4 => (x - 1, y, z),
            _ => (x + 1, y, z),
        };
        let name = shared.world.blocks.reg.name(self.block(pos));
        let Some(host) = HOSTS
            .iter()
            .find(|h| name.strip_prefix("minecraft:") == Some(h))
        else {
            return false;
        };
        let infested = format!("minecraft:infested_{host}");
        let Some(state) = shared.world.blocks.reg.default_state(&infested) else {
            return false;
        };
        self.set_block(pos, state, service);
        self.send_to_all(&mob.watchers, &play::entity_event(id, 20));
        true
    }

    /// `Pufferfish`: надувается перед тем, кто подошел, и колет касающихся.
    fn puff(&mut self, mob: &mut Mob, service: &ChunkService) {
        if !mob.alive() || mob.inert {
            return;
        }
        let at = mob.position;
        let near = |p: [f64; 3], reach: f64| {
            (p[0] - at[0]).abs() < reach
                && (p[2] - at[2]).abs() < reach
                && p[1] - at[1] < reach
                && at[1] - p[1] < reach + 1.8
        };
        let around: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| p.game_mode != CREATIVE && p.game_mode != SPECTATOR)
            .filter(|(_, p)| p.vitals.alive() && near(p.position, 2.5))
            .map(|(&id, _)| id)
            .collect();
        let brain = &mut mob.brain;
        let mut sound = None;
        if !around.is_empty() {
            brain.deflate = 0;
            if brain.puff == 0 {
                brain.puff = 1;
                brain.inflate = 0;
                sound = Some("minecraft:entity.puffer_fish.blow_up");
            } else {
                brain.inflate += 1;
                if brain.inflate > 40 && brain.puff == 1 {
                    brain.puff = 2;
                    sound = Some("minecraft:entity.puffer_fish.blow_up");
                }
            }
        } else if brain.puff > 0 {
            brain.deflate += 1;
            let wait = if brain.puff == 2 { 60 } else { 100 };
            if brain.deflate > wait {
                brain.puff -= 1;
                sound = Some("minecraft:entity.puffer_fish.blow_out");
            }
        }
        if let Some(sound) = sound {
            self.voice_named(mob, sound, 1.0);
        }
        let state = i32::from(mob.brain.puff);
        if state == 0 {
            return;
        }
        for id in around {
            let Some(player) = self.players.get(&id) else {
                continue;
            };
            if !near(player.position, 0.8) {
                continue;
            }
            self.hurt(id, Cause::Mob, (1 + state) as f32, service);
            if let Some(poison) = self.shared.effects.id("minecraft:poison") {
                self.add_effect(id, Instance::new(poison, 60 * state, 0));
            }
        }
    }

    /// `Shulker.teleportSomewhere`: пять попыток встать на опору в восьми блоках.
    pub(super) fn dodge(&mut self, mob: &mut Mob) {
        for _ in 0..5 {
            let mut draw = |v: f64| v.floor() as i32 + self.random.next_int_bounded(17) - 8;
            let (x, y, z) = (
                draw(mob.position[0]),
                draw(mob.position[1]),
                draw(mob.position[2]),
            );
            let data = &self.shared.world.blocks;
            let empty = |pos| data.reg.name(self.block(pos)) == "minecraft:air";
            let holds = data.has(self.block((x, y - 1, z)), flag::BLOCKS_MOTION);
            if !holds || !empty((x, y, z)) || !empty((x, y + 1, z)) {
                continue;
            }
            self.voice_named(mob, "minecraft:entity.shulker.teleport", 1.0);
            mob.position = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            mob.velocity = [0.0; 3];
            mob.fall = 0.0;
            mob.brain.peek = 0;
            return;
        }
    }
}
