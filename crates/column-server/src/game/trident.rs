//! Трезубец (`TridentItem`, `ThrownTrident`): бросок, возвращение, гром и рывок "тягуна".

use column_worldgen::features::climate::Precipitation;
use column_worldgen::features::level::{Heightmap, flag};
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::eye_position;
use super::combat::{Drawing, Spin};
use super::dragon::Harm;
use super::health::{Attacker, Cause};
use super::mobs::Blow;
use super::projectiles::{ANYONE, CREATIVE_ONLY, Flies, Shot, Struck, Target};
use super::survival::SPECTATOR;
use crate::items::Stack;
use crate::placement::Pos;

const NAME: &str = "minecraft:trident";
/// Урон брошенного трезубца без чар.
const DAMAGE: f32 = 8.0;
/// Урон врезавшегося на рывке.
const SPIN_DAMAGE: f32 = 8.0;
/// Сколько тиков держат кнопку, чтобы бросить.
const DRAW: i32 = 10;
const SPIN_TICKS: i32 = 20;

impl Game<'_> {
    /// Правая кнопка с трезубцем: `true`, если в этой ячейке трезубец.
    pub(super) fn use_trident(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(stack) = player.inventory[slot].clone() else {
            return false;
        };
        if self.shared.item_table.name(stack.item) != NAME {
            return false;
        }
        let riptide = self.level_of(&stack, "minecraft:riptide");
        if !player.vitals.alive()
            || self.about_to_break(&stack)
            || riptide > 0 && !self.wet(player.position)
        {
            return true;
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.vitals.eating = None;
            player.combat.drawing = Some(Drawing {
                slot,
                item: stack.item,
                ticks: 0,
            });
        }
        true
    }

    /// `nextDamageWillBreak`: такой трезубец не бросают.
    fn about_to_break(&self, stack: &Stack) -> bool {
        let items = &self.shared.item_table;
        items
            .durability(stack)
            .is_some_and(|most| items.damage(stack) >= most - 1)
    }

    /// `isInWaterOrRain`: ноги в воде или на игрока льет.
    pub(super) fn wet(&self, at: [f64; 3]) -> bool {
        let cell = at.map(|v| v.floor() as i32);
        let state = self.block((cell[0], cell[1], cell[2]));
        self.shared.world.blocks.has(state, flag::WATER)
            || self.raining_at((cell[0], cell[1], cell[2]))
    }

    /// `Level.isRainingAt`: идет дождь, над клеткой небо, а биом не сухой и не снежный.
    pub(super) fn raining_at(&self, pos: Pos) -> bool {
        if !self.weather.raining() || !self.sees_sky(pos) {
            return false;
        }
        let sea = self.shared.world.generation(self.dimension).sea_level;
        let climates = &self.shared.world.blocks.climates;
        climates.precipitation(self.biome_at(pos), pos, sea) == Precipitation::Rain
    }

    /// Нет ничего над клеткой.
    pub(super) fn sees_sky(&self, (x, y, z): Pos) -> bool {
        self.column_top(Heightmap::MotionBlocking, x, z)
            .is_some_and(|top| top <= y)
    }

    fn thundering(&self) -> bool {
        self.weather.levels().1 > 0.9
    }

    /// Отпустили замахнувшегося (`TridentItem.releaseUsing`).
    pub(super) fn throw_trident(&mut self, id: u64, drawn: Drawing) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(stack) = player.inventory[drawn.slot].clone() else {
            return;
        };
        if drawn.ticks < DRAW || player.teleport.is_some() || self.about_to_break(&stack) {
            return;
        }
        let riptide = self.level_of(&stack, "minecraft:riptide");
        if riptide > 0 && !self.wet(player.position) {
            return;
        }
        let at = player.position;
        let creative = player.creative();
        self.used_slot(id, drawn.slot);
        self.wear(id, drawn.slot, 1);
        if riptide > 0 {
            // разгоняется клиент сам, сервер следит за вращением и тем, в кого врежутся
            if let Some(player) = self.players.get_mut(&id) {
                player.combat.spin = Some(Spin { ticks: SPIN_TICKS });
            }
            let name = format!("minecraft:item.trident.riptide_{}", riptide.min(3));
            self.sound_at(at, &name, 1.0, 1.0, None);
            return;
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(mut thrown) = player.inventory[drawn.slot].clone() else {
            return;
        };
        thrown.count = 1;
        if !creative {
            self.consume(id, drawn.slot);
        }
        let loyalty = self.level_of(&thrown, "minecraft:loyalty").clamp(0, 127);
        let foil = self.shared.item_table.enchanted(&thrown);
        let mut shot = self.launched(id, Flies::Trident, 2.5, 0.0);
        shot.pickup = if creative { CREATIVE_ONLY } else { ANYONE };
        shot.loyalty = loyalty as u8;
        shot.foil = foil;
        shot.item = Some(thrown);
        let from = shot.position();
        self.add_shot(shot);
        self.sound_at(from, "minecraft:item.trident.throw", 1.0, 1.0, None);
    }

    /// Возвращение с "верностью" (`ThrownTrident.tick`): `false`, если трезубец пропал.
    pub(super) fn guide_trident(&mut self, shot: &mut Shot) -> bool {
        // торчит дольше четырех тиков: больше никого не заденет
        if shot.stuck && shot.life > 4 {
            shot.dealt = true;
        }
        if shot.loyalty == 0 || !(shot.dealt || shot.returning) {
            return true;
        }
        let owner = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        let Some(player) = owner.and_then(|id| self.players.get(&id)) else {
            return true;
        };
        if !player.vitals.alive() || player.game_mode == SPECTATOR {
            if shot.pickup == ANYONE
                && let Some(item) = shot.item.clone()
            {
                let at = shot.position().map(|v| v.floor() as i32);
                self.drop_contents((at[0], at[1], at[2]), item);
            }
            return false;
        }
        let eyes = eye_position(player);
        let from = shot.position();
        let to: [f64; 3] = std::array::from_fn(|a| eyes[a] - from[a]);
        let size = to.iter().map(|v| v * v).sum::<f64>().sqrt().max(1.0e-5);
        let pull = f64::from(shot.loyalty);
        shot.shift([0.0, to[1] * 0.015 * pull, 0.0]);
        shot.velocity =
            std::array::from_fn(|a| shot.velocity[a] * 0.95 + to[a] / size * 0.05 * pull);
        if !shot.returning {
            shot.returning = true;
            shot.stuck = false;
            self.sound_at(from, "minecraft:item.trident.return", 10.0, 1.0, None);
        }
        true
    }

    /// `onHitEntity` трезубца: бьет один раз и отскакивает.
    pub(super) fn trident_strikes(
        &mut self,
        id: i32,
        shot: &mut Shot,
        target: Target,
        service: &ChunkService,
    ) -> Struck {
        let enchantments = shot
            .item
            .as_ref()
            .map_or_else(Vec::new, |s| self.shared.loot.enchantments(s));
        let kind = match target {
            Target::Player(_) => Some("minecraft:player"),
            Target::Mob(victim) => self.mob_kind_name(victim),
            Target::Crystal(_) => Some("minecraft:end_crystal"),
            Target::Dragon(_) => Some("minecraft:ender_dragon"),
        };
        let kind = kind.and_then(|name| self.shared.registries.id("entity_type", name).ok());
        let boost: f32 = enchantments
            .iter()
            .map(|(name, level)| self.shared.enchants.damage(name, *level))
            .sum();
        let against = kind.map_or(0.0, |kind| self.against(&enchantments, kind));
        let damage = DAMAGE + boost + against;
        shot.dealt = true;
        let shooter = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
        let entity = self.owner_entity(shot.owner).unwrap_or(id);
        let speed = shot.velocity;
        let behind = |at: [f64; 3]| [at[0] - speed[0], at[1], at[2] - speed[2]];
        let (hurt, place) = match target {
            Target::Crystal(crystal) => {
                let at = self.decor_position(crystal);
                self.burst_crystal(crystal, true, shooter, service);
                (true, at)
            }
            Target::Player(victim) => match self.players.get(&victim).map(|p| p.position) {
                Some(at) => {
                    let attacker = Attacker {
                        id: shooter,
                        entity,
                        position: behind(at),
                    };
                    let hurt =
                        self.shot_player(victim, Cause::Trident, damage, attacker, shot, service);
                    (hurt, Some(at))
                }
                None => (false, None),
            },
            Target::Mob(victim) => {
                let at = self.mob_position(victim);
                let blow = Blow {
                    player: shooter,
                    from: at.map(behind),
                    kind: Some("minecraft:trident"),
                };
                (self.shot_mob(victim, damage, blow, service), at)
            }
            Target::Dragon(part) => {
                let from = behind(shot.position());
                let harm = if shooter.is_some() {
                    Harm::Arrow
                } else {
                    Harm::Other
                };
                let found = self.dragon_part(part);
                let hurt = found.is_some_and(|(dragon, part)| {
                    self.hurt_dragon(dragon, part, damage, harm, Some(from))
                });
                (hurt, None)
            }
        };
        let channels = enchantments.iter().any(|e| e.0 == "minecraft:channeling");
        if hurt
            && channels
            && self.thundering()
            && let Some(at) = place
            && self.sees_sky((
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ))
        {
            self.channel_lightning(at, shooter);
            self.sound_at(at, "minecraft:item.trident.thunder", 5.0, 1.0, None);
        }
        // отскок назад и почти полная остановка
        shot.velocity = [speed[0] * -0.01, speed[1] * -0.1, speed[2] * -0.01];
        shot.turn_around(170.0 + self.random.next_float() * 20.0);
        self.sound_at(
            shot.position(),
            "minecraft:item.trident.hit",
            1.0,
            1.0,
            None,
        );
        Struck::Bounced
    }

    /// Трезубец с громом, воткнувшийся в громоотвод в грозу, притягивает молнию.
    pub(super) fn trident_on_block(&mut self, shot: &Shot, hit: Pos) {
        let channels = shot.item.as_ref().is_some_and(|s| {
            let found = self.shared.loot.enchantments(s);
            found.iter().any(|e| e.0 == "minecraft:channeling")
        });
        if !channels || !self.thundering() || !self.rods.contains(&hit) {
            return;
        }
        if self.sees_sky((hit.0, hit.1 + 1, hit.2)) {
            let at = [
                f64::from(hit.0) + 0.5,
                f64::from(hit.1) + 1.0,
                f64::from(hit.2) + 0.5,
            ];
            let by = shot.owner.and_then(|uuid| self.player_by_uuid(uuid));
            self.channel_lightning(at, by);
            self.sound_at(at, "minecraft:item.trident.thunder", 5.0, 1.0, None);
        }
    }

    /// Рывок: врезавшись в кого-то, игрок бьет его и останавливается.
    pub(super) fn spin_tick(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(spin) = &mut player.combat.spin else {
            return;
        };
        spin.ticks -= 1;
        if spin.ticks <= 0 || !player.vitals.alive() {
            player.combat.spin = None;
            return;
        }
        let (width, height) = player.size();
        let at = player.position;
        let moved = player.combat.movement();
        let half = width / 2.0;
        let low: [f64; 3] = [at[0] - half, at[1], at[2] - half];
        let high: [f64; 3] = [at[0] + half, at[1] + height, at[2] + half];
        let low: [f64; 3] = std::array::from_fn(|a| low[a].min(low[a] - moved[a]));
        let high: [f64; 3] = std::array::from_fn(|a| high[a].max(high[a] - moved[a]));
        let entity = player.entity_id;
        let meets =
            |min: [f64; 3], max: [f64; 3]| (0..3).all(|a| min[a] < high[a] && max[a] > low[a]);
        let mob = self
            .mobs_around(low, high)
            .into_iter()
            .find(|&mob| self.mob_box(mob).is_some_and(|(min, max)| meets(min, max)));
        let other = self.players.iter().find(|&(&other, p)| {
            let (width, height) = p.size();
            let [x, y, z] = p.position;
            let half = width / 2.0;
            other != id
                && p.vitals.alive()
                && p.game_mode != SPECTATOR
                && meets([x - half, y, z - half], [x + half, y + height, z + half])
        });
        let other = other.map(|(&other, _)| other);
        if let Some(mob) = mob {
            let blow = Blow {
                player: Some(id),
                from: Some(at),
                kind: None,
            };
            self.shot_mob(mob, SPIN_DAMAGE, blow, service);
        } else if let Some(other) = other {
            let attacker = Attacker {
                id: Some(id),
                entity,
                position: at,
            };
            self.strike(other, Cause::Attack, SPIN_DAMAGE, Some(attacker), service);
        } else {
            return;
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.combat.spin = None;
        }
    }
}
