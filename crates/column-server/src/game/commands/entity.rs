//! Команды над существами: `damage`, `enchant`, `swing`, `rotate`, `spectate`.

use column_protocol::clientbound::play;
use column_protocol::text::Text;

use super::super::Game;
use super::super::combat::Foe;
use super::super::dimensions::Dimensions;
use super::super::dragon::Harm;
use super::super::grid::Placed;
use super::super::health::{Attacker, Cause};
use super::super::mobs::Blow;
use super::super::survival::SPECTATOR;
use super::{EYE_HEIGHT, Found, Other, Outcome, Source, error, look, number, translate, wrap_degrees};
use crate::command::entity::{EntityCommand, Turn};
use crate::command::{Coords, Selector};
use crate::damage::DamageType;
use crate::stations::Stations;

/// Пояс и вторая рука в инвентаре.
const HOTBAR: usize = 36;

/// Что `/damage` знает об ударе.
struct Strike {
    kind: &'static DamageType,
    amount: f32,
    /// Чем ударили и кто за этим стоит.
    by: Option<Found>,
    from: Option<Found>,
    at: Option<[f64; 3]>,
}

impl Game<'_> {
    /// Номер сущности игрока или существа из списка селектора.
    fn entity_of(&self, found: &Found) -> Option<i32> {
        match found.mob {
            Some((entity, _)) => Some(entity),
            None => self.players.get(&found.id).map(|p| p.entity_id),
        }
    }

    /// Где сейчас тот, на кого смотрят камерой.
    pub(in super::super) fn camera_view(&self, entity: i32) -> Option<([f64; 3], (f32, f32))> {
        if let Some(player) = self.players.values().find(|p| p.entity_id == entity) {
            return player.vitals.alive().then_some((player.position, player.rotation));
        }
        if let Some(mob) = self.mobs.get(&entity) {
            return mob.alive().then_some((mob.position(), mob.rotation()));
        }
        let dragon = self.dragons.get(&entity)?;
        Some((dragon.position, (dragon.yaw, 0.0)))
    }

    /// Наблюдатель ударил по сущности: дальше он смотрит ее глазами.
    pub(in super::super) fn look_through(&mut self, id: u64, entity: i32) {
        if self.camera_view(entity).is_some() {
            self.set_camera(id, Some(entity));
        }
    }

    /// Переключает камеру игрока; `None` возвращает ее ему самому.
    pub(in super::super) fn set_camera(&mut self, id: u64, target: Option<i32>) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let own = player.entity_id;
        let target = target.filter(|&t| t != own);
        player.camera = target;
        player.out.packet(play::set_camera(target.unwrap_or(own)));
    }
}

impl Dimensions<'_, '_> {
    pub(super) fn entity_command(&mut self, source: &Source, command: EntityCommand) -> Outcome {
        match command {
            EntityCommand::Damage {
                target,
                amount,
                kind,
                at,
                by,
                from,
            } => {
                let target = self.entities(source, &target)?.remove(0);
                let name = kind.as_deref().unwrap_or("minecraft:generic");
                let Some(&kind) = self.shared.damage_types.get(name) else {
                    return Err(error("commands.damage.invulnerable"));
                };
                let by = self.one(source, by.as_ref())?;
                let from = self.one(source, from.as_ref())?.or_else(|| by.clone());
                let at = at.map(|c: Coords| source.point(&c));
                let strike = Strike {
                    kind,
                    amount,
                    by,
                    from,
                    at,
                };
                self.damage(source, &target, strike)
            }
            EntityCommand::Enchant(targets, name, level) => {
                self.enchant(source, &targets, &name, level)
            }
            EntityCommand::Swing(targets, offhand) => self.swing(source, targets, offhand),
            EntityCommand::Rotate(target, turn) => self.rotate(source, &target, turn),
            EntityCommand::Spectate(target, player) => self.spectate(source, target, player),
        }
    }

    fn one(&mut self, source: &Source, selector: Option<&Selector>) -> Result<Option<Found>, Text> {
        match selector {
            Some(selector) => Ok(Some(self.entities(source, selector)?.remove(0))),
            None => Ok(None),
        }
    }

    fn damage(&mut self, source: &Source, target: &Found, strike: Strike) -> Outcome {
        let name = self.display(target);
        let attacker = strike.by.as_ref().and_then(|by| {
            let entity = self.games[by.game].entity_of(by)?;
            Some(Attacker {
                id: by.mob.is_none().then_some(by.id),
                entity,
                position: by.position,
            })
        });
        let foe = strike.from.as_ref().map(|from| self.display(from));
        let from = attacker.map(|a| a.position).or(strike.at);
        let cause = Cause::named(strike.kind, attacker.is_some());
        let service = self.services[target.game];
        let game = &mut self.games[target.game];
        let amount = strike.amount;
        let landed = match target.mob {
            None => {
                let now = game.game_time;
                if let (Some(name), Some(player)) = (foe, game.players.get_mut(&target.id)) {
                    player.vitals.foe = Some(Foe {
                        name,
                        weapon: None,
                        at: now,
                    });
                }
                let landed = game.strike(target.id, cause, amount, attacker, service);
                if landed == Some(true) && !strike.kind.no_knockback && !strike.kind.drowning {
                    if attacker.is_none()
                        && let Some(at) = strike.at
                    {
                        game.repel(target.id, at, true);
                    }
                    game.send_motion(target.id);
                }
                landed.is_some()
            }
            Some((entity, Other::Mob(_))) => {
                let Some(mut mob) = game.mobs.remove(&entity) else {
                    return Err(error("commands.damage.invulnerable"));
                };
                let blow = Blow {
                    player: attacker.and_then(|a| a.id),
                    from: from.filter(|_| !strike.kind.no_knockback),
                    kind: Some(strike.kind.name.as_str()),
                };
                let armored = !strike.kind.bypasses_armor;
                let landed = game.harm_mob(entity, &mut mob, amount, blow, armored, service);
                game.mobs.insert(entity, mob);
                landed
            }
            // вещи и снаряды урона от команды не получают
            Some((_, Other::Object(_))) => false,
            Some((entity, Other::Dragon)) => {
                let Some(mut dragon) = game.dragons.remove(&entity) else {
                    return Err(error("commands.damage.invulnerable"));
                };
                // дракона берут игроки и взрывы
                let harm = if attacker.is_some_and(|a| a.id.is_some()) {
                    Harm::Player
                } else if strike.kind.explosion {
                    Harm::Explosion
                } else {
                    Harm::Other
                };
                let landed = game.wound_dragon(entity, &mut dragon, 0, amount, harm, from);
                game.dragons.insert(entity, dragon);
                landed
            }
        };
        if !landed {
            return Err(error("commands.damage.invulnerable"));
        }
        let shown = Text::literal(crate::command::args::java_float(amount));
        self.report(source, translate("commands.damage.success", vec![shown, name]));
        self.settle();
        Ok(1)
    }

    /// Название чар с уровнем (`Enchantment.getFullname`).
    fn enchantment_name(&self, name: &str, level: i32, max: i32, curse: bool) -> Text {
        let mut text = Text::translate(format!("enchantment.{}", name.replace(':', ".")), Vec::new())
            .colored(if curse { "red" } else { "gray" });
        if level != 1 || max != 1 {
            let level = Text::translate(format!("enchantment.level.{level}"), Vec::new());
            text = text.append(Text::literal(" ")).append(level);
        }
        text
    }

    fn enchant(&mut self, source: &Source, targets: &Selector, name: &str, level: i32) -> Outcome {
        let targets = self.entities(source, targets)?;
        let shared = self.shared;
        let found = (0..)
            .map_while(|i| shared.loot.enchantment(i).map(|e| (i, e)))
            .find(|(_, e)| e.name == name);
        let Some((number_of, known)) = found else {
            return Err(error("commands.enchant.failed"));
        };
        if level > known.max_level {
            let args = vec![number(level), number(known.max_level)];
            return Err(translate("commands.enchant.failed.level", args));
        }
        let full = self.enchantment_name(name, level, known.max_level, known.curse);
        let stations = Stations {
            items: &shared.item_table,
            loot: &shared.loot,
            language: &shared.language,
        };
        let one = targets.len() == 1;
        let mut success = 0;
        for target in &targets {
            let shown = self.display(target);
            let game = &mut self.games[target.game];
            let held = match target.mob {
                // у дракона рук нет, а в руках существ вещей сервер пока не держит
                Some((_, Other::Dragon)) => {
                    if one {
                        return Err(translate("commands.enchant.failed.entity", vec![shown]));
                    }
                    continue;
                }
                Some(_) => None,
                None => game
                    .players
                    .get_mut(&target.id)
                    .and_then(|p| p.inventory[HOTBAR + p.held].as_mut()),
            };
            let Some(stack) = held else {
                if one {
                    return Err(translate("commands.enchant.failed.itemless", vec![shown]));
                }
                continue;
            };
            if stations.enchant(stack, number_of, level) {
                success += 1;
            } else if one {
                let item = shared.item_table.hover_name(stack);
                let args = vec![item];
                return Err(translate("commands.enchant.failed.incompatible", args));
            }
        }
        if success == 0 {
            return Err(error("commands.enchant.failed"));
        }
        let text = match targets.as_slice() {
            [single] => {
                let args = vec![full, self.display(single)];
                translate("commands.enchant.success.single", args)
            }
            many => {
                let args = vec![full, number(many.len())];
                translate("commands.enchant.success.multiple", args)
            }
        };
        self.report(source, text);
        self.settle();
        Ok(success)
    }

    fn swing(&mut self, source: &Source, targets: Option<Selector>, offhand: bool) -> Outcome {
        let targets = match targets {
            Some(selector) => self.entities(source, &selector)?,
            None if source.entity.is_some() => self.entities(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.entity")),
        };
        let action = if offhand { 3 } else { 0 };
        let living: Vec<&Found> = targets
            .iter()
            .filter(|t| !matches!(t.mob, Some((_, Other::Dragon))))
            .collect();
        if living.is_empty() {
            return Err(error("commands.swing.failed.notliving"));
        }
        for target in &living {
            let game = &self.games[target.game];
            let Some(entity) = game.entity_of(target) else {
                continue;
            };
            let packet = play::animate(entity, action);
            match target.mob {
                Some(_) => {
                    if let Some(mob) = game.mobs.get(&entity) {
                        game.send_to_all(&mob.watchers, &packet);
                    }
                }
                None => {
                    if let Some(player) = game.players.get(&target.id) {
                        player.out.packet(packet.clone());
                        game.send_to_watchers(target.id, &packet);
                    }
                }
            }
        }
        let text = match living.as_slice() {
            [single] => {
                let args = vec![self.display(single)];
                translate("commands.swing.success.single", args)
            }
            many => translate("commands.swing.success.multiple", vec![number(many.len())]),
        };
        self.report(source, text);
        Ok(living.len() as i32)
    }

    fn rotate(&mut self, source: &Source, target: &Selector, turn: Turn) -> Outcome {
        let target = self.entities(source, target)?.remove(0);
        let rotation = match turn {
            Turn::To(yaw, pitch) => (
                wrap_degrees(yaw.resolve(f64::from(source.rotation.0)) as f32),
                (pitch.resolve(f64::from(source.rotation.1)) as f32).clamp(-90.0, 90.0),
            ),
            Turn::Point(at) => {
                let at = source.point(&at);
                look(target.position, at)
            }
            Turn::Entity {
                target: other,
                eyes,
            } => {
                let other = self.entities(source, &other)?.remove(0);
                let [x, y, z] = other.position;
                let y = if eyes { y + EYE_HEIGHT } else { y };
                look(target.position, [x, y, z])
            }
        };
        let name = self.display(&target);
        let game = &mut self.games[target.game];
        match target.mob {
            Some((entity, Other::Mob(_))) => {
                if let Some(mob) = game.mobs.get_mut(&entity) {
                    mob.set_rotation(rotation);
                }
            }
            Some((entity, Other::Dragon)) => {
                if let Some(dragon) = game.dragons.get_mut(&entity) {
                    dragon.yaw = rotation.0;
                }
            }
            Some((_, Other::Object(_))) => {}
            None => {
                if let Some(player) = game.players.get_mut(&target.id) {
                    player.rotation = rotation;
                    player
                        .out
                        .packet(play::player_rotation(rotation.0, rotation.1));
                }
            }
        }
        self.report(source, translate("commands.rotate.success", vec![name]));
        Ok(1)
    }

    fn spectate(
        &mut self,
        source: &Source,
        target: Option<Selector>,
        player: Option<Selector>,
    ) -> Outcome {
        let target = self.one(source, target.as_ref())?;
        let player = match player {
            Some(selector) => self.players(source, &selector)?.remove(0),
            None if source.player.is_some() => self.players(source, &Selector::Source)?.remove(0),
            None => return Err(error("permissions.requires.player")),
        };
        if let Some(target) = &target
            && target.mob.is_none()
            && target.id == player.id
        {
            return Err(error("commands.spectate.self"));
        }
        if player.mode != SPECTATOR {
            let args = vec![self.display(&player)];
            return Err(translate("commands.spectate.not_spectator", args));
        }
        match &target {
            Some(target) => {
                if target.game != player.game {
                    self.move_player(&player, target.game, target.position, target.rotation);
                }
                let entity = self.games[target.game].entity_of(target);
                self.games[target.game].set_camera(player.id, entity);
                let args = vec![self.display(target)];
                self.tell(source, translate("commands.spectate.success.started", args));
            }
            None => {
                self.games[player.game].set_camera(player.id, None);
                self.tell(source, error("commands.spectate.success.stopped"));
            }
        }
        self.settle();
        Ok(1)
    }

    /// Наблюдатели с камерой идут за тем, на кого смотрят (`ServerPlayer.tick`).
    pub(in super::super) fn follow_cameras(&mut self) {
        for at in 0..self.games.len() {
            let watching: Vec<(u64, i32)> = self.games[at]
                .players
                .iter()
                .filter_map(|(&id, p)| Some((id, p.camera?)))
                .collect();
            for (id, camera) in watching {
                let game = &mut self.games[at];
                let Some(player) = game.players.get(&id) else {
                    continue;
                };
                let stop = player.sneaking || player.game_mode != SPECTATOR;
                let here = player.position;
                match game.camera_view(camera) {
                    Some((position, rotation)) if !stop => {
                        let Some(player) = game.players.get_mut(&id) else {
                            continue;
                        };
                        player.position = position;
                        player.rotation = rotation;
                        if super::super::chunk_of(position) != super::super::chunk_of(here) {
                            game.update_view(id);
                        }
                    }
                    _ => {
                        game.set_camera(id, None);
                        let look = game.players.get(&id).map(|p| p.rotation);
                        game.teleport(id, here, look.unwrap_or_default());
                    }
                }
            }
        }
    }
}
