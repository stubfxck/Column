//! Скорость душ (`soul_speed.json`, действия `location_changed` и `tick`): добавки на песке и почве
//! душ, износ сапог, огоньки и шелест под ногами.

use column_protocol::clientbound::play;
use column_worldgen::random::Random;

use super::Game;
use crate::placement::{self, Pos};

const SOUL_SPEED: &str = "minecraft:soul_speed";
/// Ячейка сапог в инвентаре.
const BOOTS: usize = 8;
/// Как часто сыплются огоньки (`periodic_tick`).
const PERIOD: i32 = 5;

#[derive(Clone, Copy, Default)]
pub(super) struct Soul {
    /// Добавки сейчас действуют.
    pub active: bool,
    /// Клетка и уровень чары, при которых это решали.
    seen: Option<(Pos, i32)>,
    /// Где стоял тиком раньше: по этому видно, идет ли.
    from: [f64; 3],
}

impl Game<'_> {
    pub(super) fn soul_tick(&mut self, id: u64) {
        let level = self.level_on(id, BOOTS, SOUL_SPEED);
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let soul = player.vitals.soul;
        if level == 0 && !soul.active {
            return;
        }
        let at @ [x, y, z] = player.position;
        let [bx, by, bz] = [x, y - 0.500_001, z].map(|v| v.floor() as i32);
        let data = &self.shared.world.blocks;
        let under = self.block((bx, by, bz));
        let on_soul = placement::tagged(data, "minecraft:soul_speed_blocks", under);
        let (on_ground, flying) = (player.on_ground, player.flying);
        let riding = player.riding.is_some();
        let cell = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        // решается заново, только когда сменились клетка или чара
        let changed = soul.seen != Some((cell, level));
        // уже разогнавшийся не теряет добавки в прыжке над чем угодно
        let active = if changed {
            let held = soul.active && !on_ground;
            level > 0 && !riding && !flying && (on_soul || held)
        } else {
            soul.active
        };
        let moved = [x - soul.from[0], z - soul.from[2]];
        let lived = player.vitals.lived;
        if let Some(player) = self.players.get_mut(&id) {
            player.vitals.soul = Soul {
                active,
                seen: Some((cell, level)),
                from: at,
            };
        }
        if active != soul.active {
            self.refit(id);
        }
        let standing = on_ground && on_soul && level > 0;
        if changed && standing && self.random.next_float() < 0.04 {
            self.wear(id, BOOTS, 1);
        }
        let walking = moved[0].hypot(moved[1]) * 20.0 >= 1.0e-5;
        if standing && !flying && walking && lived % PERIOD == 0 {
            self.soul_trail(at, moved);
        }
    }

    fn soul_trail(&mut self, [x, y, z]: [f64; 3], moved: [f64; 2]) {
        let Ok(particle) = self.shared.registries.id("particle_type", "minecraft:soul") else {
            return;
        };
        let across = (self.random.next_double() - 0.5) * f64::from(0.6_f32);
        let along = (self.random.next_double() - 0.5) * f64::from(0.6_f32);
        let at = [x + across, y + 0.1, z + along];
        let speed = [moved[0] * -0.2, 0.1, moved[1] * -0.2].map(|v| v as f32);
        // без количества разброс читается клиентом как скорость одного огонька
        let packet = play::level_particles(particle, at, speed, 1.0, 0);
        self.send_near(at, 32.0, &packet);
        if self.random.next_float() < 0.35 {
            let pitch = 0.6 + self.random.next_float() * 0.4;
            self.sound_at(
                [x, y, z],
                "minecraft:particle.soul_escape",
                0.6,
                pitch,
                None,
            );
        }
    }
}
