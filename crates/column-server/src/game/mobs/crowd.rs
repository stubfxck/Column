//! Толкотня: `LivingEntity.pushEntities`, расталкивание игроками и давка (`maxEntityCramming`).

use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Blow, Mob};
use crate::game::Game;
use crate::game::health::Cause;
use crate::game::survival::SPECTATOR;
use crate::mobs::Kind;
use crate::ops::format_uuid;
use crate::rules::Rule;

/// `Entity.push`: сила расталкивания и смещение, меньше которого ее нет.
const PUSH: f32 = 0.05;
const NEAR: f32 = 0.01;
/// Урон от давки.
const CRUSH: f32 = 6.0;

/// Насколько `of` отодвигается от `from`.
fn apart(of: [f64; 3], from: [f64; 3]) -> Option<[f64; 2]> {
    let (x, z) = (of[0] - from[0], of[2] - from[2]);
    let largest = x.abs().max(z.abs());
    if largest < f64::from(NEAR) {
        return None;
    }
    let distance = largest.sqrt();
    let scale = (1.0 / distance).min(1.0) * f64::from(PUSH);
    Some([x / distance * scale, z / distance * scale])
}

type Box3 = ([f64; 3], [f64; 3]);

fn touching(a: Box3, b: Box3) -> bool {
    (0..3).all(|i| a.0[i] < b.1[i] && a.1[i] > b.0[i])
}

impl Game<'_> {
    /// Раздвигает пересекшихся существ и отодвигает от игроков; в давке задыхается.
    pub(super) fn crowd(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) {
        let body = mob.bounds(kind);
        let low = [body.0[0] - 3.0, body.0[1] - 4.0, body.0[2] - 3.0];
        let high = [body.1[0] + 3.0, body.1[1], body.1[2] + 3.0];
        let mut pushed = 0;
        let shared = self.shared;
        let board = shared.scoreboard.lock().expect("табло");
        // правила команд спрашиваются, только когда в них кто-то есть
        let own = board.has_members().then(|| format_uuid(mob.uuid));
        let pushes = |other: &dyn Fn() -> String| {
            own.as_ref().is_none_or(|own| board.pushes(own, &other()))
        };
        for other in self.mobs.around(low, high) {
            let Some(near) = self.mobs.get_mut(&other) else {
                continue;
            };
            if !near.alive() || near.riding.is_some() {
                continue;
            }
            if !touching(body, near.bounds(shared.kinds.get(near.kind)))
                || !pushes(&|| format_uuid(near.uuid))
            {
                continue;
            }
            pushed += 1;
            if let Some([x, z]) = apart(mob.position, near.position) {
                mob.velocity[0] += x;
                mob.velocity[2] += z;
                near.velocity[0] -= x;
                near.velocity[2] -= z;
            }
        }
        for player in self.players.values() {
            if player.game_mode == SPECTATOR || !player.vitals.alive() || player.won {
                continue;
            }
            if !touching(body, player_box(player.position, player.size()))
                || !pushes(&|| player.name.clone())
            {
                continue;
            }
            pushed += 1;
            // раздвигают оба: и существо, и игрок на своем тике
            if let Some([x, z]) = apart(mob.position, player.position) {
                mob.velocity[0] += 2.0 * x;
                mob.velocity[2] += 2.0 * z;
            }
        }
        // убитое давкой идет в счет, а для него табло нужно свободным
        drop(board);
        let limit = self.shared.rules.get(Rule::MaxEntityCramming);
        if limit > 0 && pushed > limit - 1 && self.random.next_int_bounded(4) == 0 {
            let around = Blow {
                player: None,
                from: None,
                kind: None,
            };
            self.harm_mob(id, mob, CRUSH, around, false, service);
        }
    }

    /// Игроков в толпе давит так же, как существ.
    pub(in crate::game) fn crush_players(&mut self, service: &ChunkService) {
        let limit = self.shared.rules.get(Rule::MaxEntityCramming);
        // пока существ и игроков меньше предела, давить некому
        if limit <= 0 || (self.mobs.len() + self.players.len()) < limit as usize {
            return;
        }
        let mut crushed = Vec::new();
        let board = self.shared.scoreboard.lock().expect("табло");
        let teams = board.has_members();
        for (&id, player) in &self.players {
            if player.game_mode == SPECTATOR || !player.vitals.alive() || player.won {
                continue;
            }
            let own = player_box(player.position, player.size());
            let low = [own.0[0] - 3.0, own.0[1] - 4.0, own.0[2] - 3.0];
            let high = [own.1[0] + 3.0, own.1[1], own.1[2] + 3.0];
            let mobs = self.mobs.around(low, high).into_iter();
            let mobs = mobs.filter(|other| {
                self.mobs.get(other).is_some_and(|m| {
                    m.alive()
                        && touching(own, m.bounds(self.shared.kinds.get(m.kind)))
                        && (!teams || board.pushes(&player.name, &format_uuid(m.uuid)))
                })
            });
            let others = self.players.iter().filter(|(other, p)| {
                **other != id
                    && p.game_mode != SPECTATOR
                    && p.vitals.alive()
                    && touching(own, player_box(p.position, p.size()))
                    && (!teams || board.pushes(&player.name, &p.name))
            });
            if mobs.count() + others.count() > limit as usize - 1 {
                crushed.push(id);
            }
        }
        drop(board);
        for id in crushed {
            if self.random.next_int_bounded(4) == 0 {
                self.hurt(id, Cause::Cramming, CRUSH, service);
            }
        }
    }
}

fn player_box([x, y, z]: [f64; 3], (width, height): (f64, f64)) -> Box3 {
    let half = width / 2.0;
    ([x - half, y, z - half], [x + half, y + height, z + half])
}
