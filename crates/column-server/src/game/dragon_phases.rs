//! Фазы дракона: круг над башнями, обстрел, посадка на подиум, дыхание, таран, взлет и гибель.

use column_protocol::clientbound::play;
use column_worldgen::features::level::Heightmap;
use column_worldgen::jmath;
use column_worldgen::random::Random;

use super::Game;
use super::dragon::{Dragon, HEAD, Phase, cos, normalize, sin, squared, wrap};
use super::dragon_path::{Route, closest, find};
use crate::placement::Pos;

/// Звук плевка огненным шаром.
const SPIT: i32 = 1017;
/// Дальше этого квадрата расстояния цель полета считается потерянной.
const LOST: f64 = 22_500.0;

/// Пришел ли: ближе десяти блоков или уже слишком далеко.
fn arrived(dragon: &Dragon) -> bool {
    let distance = dragon.target.map_or(0.0, |at| squared(at, dragon.position));
    !(100.0..=LOST).contains(&distance)
}

impl Game<'_> {
    pub(super) fn dragon_phase(&mut self, dragon: &mut Dragon) {
        match dragon.phase {
            Phase::Holding => self.holding(dragon),
            Phase::Strafe => self.strafing(dragon),
            Phase::Approach => self.approaching(dragon),
            Phase::Landing => self.perching(dragon),
            Phase::Takeoff => self.taking_off(dragon),
            Phase::Flaming => self.flaming(dragon),
            Phase::Scanning => self.scanning(dragon),
            Phase::Attacking => {
                dragon.timer += 1;
                if dragon.timer > 40 {
                    dragon.set_phase(Phase::Flaming);
                }
            }
            Phase::Charging => {
                if dragon.target.is_none() || dragon.timer >= 10 {
                    dragon.set_phase(Phase::Holding);
                } else if dragon.timer > 0 || arrived(dragon) {
                    dragon.timer += 1;
                }
            }
            Phase::Dying => {
                let target = *dragon.target.get_or_insert_with(|| {
                    let top = self.podium_top(Heightmap::MotionBlocking, 0, 0);
                    [0.5, f64::from(top), 0.5]
                });
                let distance = squared(target, dragon.position);
                dragon.health = if (100.0..=LOST).contains(&distance) {
                    1.0
                } else {
                    0.0
                };
            }
            Phase::Hover => {
                dragon.target.get_or_insert(dragon.position);
            }
        }
    }

    /// Верх подиума над (0, 0).
    fn egg(&self) -> Pos {
        (
            0,
            self.podium_top(Heightmap::MotionBlockingNoLeaves, 0, 0),
            0,
        )
    }

    /// Ближайший к точке игрок, на которого можно напасть.
    fn nearest_foe(&self, point: [f64; 3]) -> Option<(u64, [f64; 3])> {
        self.players
            .keys()
            .filter_map(|&id| Some((id, self.prey(id)?)))
            .min_by(|a, b| {
                squared(a.1, point)
                    .total_cmp(&squared(b.1, point))
                    .then(a.0.cmp(&b.0))
            })
    }

    /// Виден ли игрок дракону.
    fn dragon_sees(&self, dragon: &Dragon, foe: u64) -> bool {
        let Some(player) = self.players.get(&foe) else {
            return false;
        };
        let mut eyes = player.position;
        eyes[1] += player.eye_height();
        let from = dragon.eyes();
        squared(from, eyes) <= 128.0 * 128.0 && self.sees(from, eyes)
    }

    fn closest_node(&self, dragon: &mut Dragon, at: [f64; 3]) -> usize {
        let nodes = self.dragon_nodes(dragon);
        closest(&nodes, at, self.fight_crystals() > 0)
    }

    fn path(
        &self,
        dragon: &mut Dragon,
        from: usize,
        to: usize,
        last: Option<Pos>,
    ) -> Option<Route> {
        let nodes = self.dragon_nodes(dragon);
        find(&nodes, self.fight_crystals() > 0, from, to, last)
    }

    /// Следующий узел пути: цель над ним на случайной высоте до двадцати блоков.
    fn next_node(&mut self, dragon: &mut Dragon) {
        let Some(route) = &mut dragon.route else {
            return;
        };
        let Some(node) = route.next() else {
            return;
        };
        route.advance();
        let y = node.1 as f32 + self.random.next_float() * 20.0;
        dragon.target = Some([f64::from(node.0), f64::from(y), f64::from(node.2)]);
    }

    /// Шаг по кругу от ближайшего узла, изредка с разворотом на другую сторону.
    fn circle(&mut self, dragon: &mut Dragon, which: usize, outer: bool) {
        let at = self.closest_node(dragon, dragon.position);
        let mut to = at as i32;
        if self.random.next_int_bounded(8) == 0 {
            dragon.circling[which] = !dragon.circling[which];
            to += 6;
        }
        to += if dragon.circling[which] { 1 } else { -1 };
        let to = if outer {
            to.rem_euclid(12)
        } else {
            ((to - 12) & 7) + 12
        };
        dragon.route = self.path(dragon, at, to as usize, None);
        if let Some(route) = &mut dragon.route {
            route.advance();
        }
    }

    fn done(dragon: &Dragon) -> bool {
        dragon.route.as_ref().is_some_and(Route::done)
    }

    fn holding(&mut self, dragon: &mut Dragon) {
        if !arrived(dragon) {
            return;
        }
        if Self::done(dragon) {
            let egg = self.egg();
            let crystals = self.fight_crystals();
            if self.random.next_int_bounded(crystals + 3) == 0 {
                dragon.set_phase(Phase::Approach);
                return;
            }
            let center = [
                f64::from(egg.0) + 0.5,
                f64::from(egg.1) + 0.5,
                f64::from(egg.2) + 0.5,
            ];
            let nearest = self.nearest_foe([f64::from(egg.0), f64::from(egg.1), f64::from(egg.2)]);
            if let Some((foe, at)) = nearest {
                let far = squared(center, at) / 512.0;
                if self.random.next_int_bounded((far + 2.0) as i32) == 0
                    || self.random.next_int_bounded(crystals + 2) == 0
                {
                    self.dragon_strafes(dragon, foe);
                    return;
                }
            }
        }
        if dragon.route.as_ref().is_none_or(Route::done) {
            self.circle(dragon, 0, true);
        }
        self.next_node(dragon);
    }

    /// Переход к обстрелу игрока (`setTarget` фазы `STRAFE_PLAYER`).
    pub(super) fn dragon_strafes(&mut self, dragon: &mut Dragon, foe: u64) {
        dragon.set_phase(Phase::Strafe);
        let Some(at) = self.players.get(&foe).map(|p| p.position) else {
            return;
        };
        dragon.foe = Some(foe);
        let from = self.closest_node(dragon, dragon.position);
        let to = self.closest_node(dragon, at);
        let (x, z) = (jmath::floor(at[0]), jmath::floor(at[2]));
        let across = (f64::from(x) - dragon.position[0]).hypot(f64::from(z) - dragon.position[2]);
        let lift = (f64::from(0.4f32) + across / 80.0 - 1.0).min(10.0);
        let last = (x, jmath::floor(at[1] + lift), z);
        dragon.route = self.path(dragon, from, to, Some(last));
        if let Some(route) = &mut dragon.route {
            route.advance();
            self.next_node(dragon);
        }
    }

    fn strafing(&mut self, dragon: &mut Dragon) {
        let foe = dragon.foe.and_then(|foe| {
            let player = self.players.get(&foe)?;
            Some((foe, player.position, player.size().1))
        });
        let Some((foe, at, height)) = foe else {
            dragon.set_phase(Phase::Holding);
            return;
        };
        if Self::done(dragon) {
            let across = (at[0] - dragon.position[0]).hypot(at[2] - dragon.position[2]);
            let lift = (f64::from(0.4f32) + across / 80.0 - 1.0).min(10.0);
            dragon.target = Some([at[0], at[1] + lift, at[2]]);
        }
        if arrived(dragon) {
            if dragon.route.as_ref().is_none_or(Route::done) {
                let outer = self.fight_crystals() > 0;
                self.circle(dragon, 1, outer);
            }
            self.next_node(dragon);
        }
        if squared(at, dragon.position) >= 4096.0 || !self.dragon_sees(dragon, foe) {
            dragon.charge = (dragon.charge - 1).max(0);
            return;
        }
        dragon.charge += 1;
        if dragon.charge < 5 || off_heading(dragon, at) >= 10.0 {
            return;
        }
        let view = dragon.view(0.0);
        let head = dragon.parts[HEAD];
        let from = [head[0] - view[0], head[1] + 1.0, head[2] - view[2]];
        let aim = [
            at[0] - from[0],
            at[1] + height * 0.5 - from[1],
            at[2] - from[2],
        ];
        let block = dragon.position.map(jmath::floor);
        let packet = play::level_event(SPIT, (block[0], block[1], block[2]), 0);
        self.send_near(dragon.position, 64.0, &packet);
        self.spit_fireball(dragon, from, normalize(aim));
        dragon.charge = 0;
        if let Some(route) = &mut dragon.route {
            route.finish();
        }
        dragon.set_phase(Phase::Holding);
    }

    fn approaching(&mut self, dragon: &mut Dragon) {
        if !arrived(dragon) {
            return;
        }
        if dragon.route.as_ref().is_none_or(Route::done) {
            let from = self.closest_node(dragon, dragon.position);
            let egg = self.egg();
            let near = self.nearest_foe([f64::from(egg.0), f64::from(egg.1), f64::from(egg.2)]);
            let goal = match near {
                Some((_, at)) => {
                    let aim = normalize([at[0], 0.0, at[2]]);
                    [-aim[0] * 40.0, 105.0, -aim[2] * 40.0]
                }
                None => [40.0, f64::from(egg.1), 0.0],
            };
            let to = self.closest_node(dragon, goal);
            dragon.route = self.path(dragon, from, to, Some(egg));
            if let Some(route) = &mut dragon.route {
                route.advance();
            }
        }
        self.next_node(dragon);
        if Self::done(dragon) {
            dragon.set_phase(Phase::Landing);
        }
    }

    fn perching(&mut self, dragon: &mut Dragon) {
        let target = *dragon.target.get_or_insert_with(|| {
            let top = self.podium_top(Heightmap::MotionBlockingNoLeaves, 0, 0);
            [0.5, f64::from(top), 0.5]
        });
        if squared(target, dragon.position) < 1.0 {
            dragon.flames = 0;
            dragon.set_phase(Phase::Scanning);
        }
    }

    /// Куда смотрит голова (`getHeadLookVector`).
    fn head_look(&self, dragon: &Dragon) -> [f64; 3] {
        match dragon.phase {
            Phase::Landing | Phase::Takeoff => {
                let egg = self.egg();
                let center = [
                    f64::from(egg.0) + 0.5,
                    f64::from(egg.1) + 0.5,
                    f64::from(egg.2) + 0.5,
                ];
                let far = (squared(center, dragon.position).sqrt() as f32 / 4.0).max(1.0);
                dragon.view(-(6.0 / far) * 1.5 * 5.0)
            }
            phase if phase.sitting() => dragon.view(-45.0),
            _ => dragon.view(0.0),
        }
    }

    fn taking_off(&mut self, dragon: &mut Dragon) {
        if !dragon.rising && dragon.route.is_some() {
            let egg = self.egg();
            let center = [
                f64::from(egg.0) + 0.5,
                f64::from(egg.1) + 0.5,
                f64::from(egg.2) + 0.5,
            ];
            if squared(center, dragon.position) >= 100.0 {
                dragon.set_phase(Phase::Holding);
            }
            return;
        }
        dragon.rising = false;
        let from = self.closest_node(dragon, dragon.position);
        let look = self.head_look(dragon);
        let to = self.closest_node(dragon, [-look[0] * 40.0, 105.0, -look[2] * 40.0]) as i32;
        let to = if self.fight_crystals() > 0 {
            to.rem_euclid(12)
        } else {
            ((to - 12) & 7) + 12
        };
        dragon.route = self.path(dragon, from, to as usize, None);
        if let Some(route) = &mut dragon.route {
            route.advance();
            self.next_node(dragon);
        }
    }

    fn scanning(&mut self, dragon: &mut Dragon) {
        dragon.timer += 1;
        let near = self.watched(dragon, 20.0, Some(10.0));
        if let Some(at) = near {
            if dragon.timer > 25 {
                dragon.set_phase(Phase::Attacking);
                return;
            }
            if off_heading(dragon, at) > 10.0 {
                turn_to(dragon, at);
            }
        } else if dragon.timer >= 100 {
            let far = self.watched(dragon, 150.0, None);
            dragon.set_phase(Phase::Takeoff);
            if let Some(at) = far {
                dragon.set_phase(Phase::Charging);
                dragon.target = Some(at);
            }
        }
    }

    /// Ближайший видимый противник не дальше `range`.
    fn watched(&self, dragon: &Dragon, range: f64, height: Option<f64>) -> Option<[f64; 3]> {
        self.players
            .keys()
            .filter_map(|&id| Some((id, self.prey(id)?)))
            .filter(|&(id, at)| {
                squared(at, dragon.position) <= range * range
                    && height.is_none_or(|h| (at[1] - dragon.position[1]).abs() <= h)
                    && self.dragon_sees(dragon, id)
            })
            .min_by(|a, b| {
                squared(a.1, dragon.position)
                    .total_cmp(&squared(b.1, dragon.position))
                    .then(a.0.cmp(&b.0))
            })
            .map(|(_, at)| at)
    }

    fn flaming(&mut self, dragon: &mut Dragon) {
        dragon.timer += 1;
        if dragon.timer >= 200 {
            dragon.set_phase(if dragon.flames >= 4 {
                Phase::Takeoff
            } else {
                Phase::Scanning
            });
        } else if dragon.timer == 10 {
            self.dragon_breathes(dragon);
        }
    }
}

/// Угол между взглядом дракона и направлением на точку, градусы с поправкой на полградуса.
fn off_heading(dragon: &Dragon, at: [f64; 3]) -> f32 {
    let aim = normalize([at[0] - dragon.position[0], 0.0, at[2] - dragon.position[2]]);
    let ahead = normalize([f64::from(sin(dragon.yaw)), 0.0, f64::from(-cos(dragon.yaw))]);
    let dot = (aim[0] * ahead[0] + aim[2] * ahead[2]) as f32;
    (f64::from(dot).acos() * f64::from(180.0f32) / f64::from(std::f32::consts::PI)) as f32 + 0.5
}

/// Сидящий дракон доворачивается головой к игроку.
fn turn_to(dragon: &mut Dragon, at: [f64; 3]) {
    let head = dragon.parts[HEAD];
    let (x, z) = (at[0] - head[0], at[2] - head[2]);
    let heading = 180.0 - jmath::mth_atan2(x, z) * f64::from(180.0f32 / std::f32::consts::PI);
    let wanted = wrap((heading - f64::from(dragon.yaw)) as f32).clamp(-100.0, 100.0);
    dragon.turn *= 0.8;
    let mut far = (x * x + z * z).sqrt() as f32 + 1.0;
    let speed = far;
    far = far.min(40.0);
    dragon.turn += wanted * (0.7 / far / speed);
    dragon.yaw += dragon.turn;
}
