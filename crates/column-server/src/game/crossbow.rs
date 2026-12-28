//! Арбалет (`CrossbowItem`): натяжение, заряжание и выстрел веером стрел или фейерверков.

use column_worldgen::random::Random;

use crate::advancements::Event;
use super::Game;
use super::actions::{OFFHAND, eye_position};
use super::combat::Drawing;
use super::flight::Launch;
use super::projectiles::{ANYONE, CREATIVE_ONLY, Flies, Shot};
use crate::items::Stack;

const NAME: &str = "minecraft:crossbow";
const ROCKET: &str = "minecraft:firework_rocket";
/// Скорость фейерверка из арбалета и износ за него.
const ROCKET_POWER: f64 = 1.6;
const ROCKET_WEAR: i32 = 3;
/// Натяжение без чар, секунды.
const CHARGE_SECONDS: f32 = 1.25;
/// Скорость стрелы из арбалета.
const POWER: f64 = 3.15;
/// Разброс выстрела (`shoot`).
const SPREAD: f64 = 0.017_227_5;
/// Угол между стрелами тройного выстрела, градусы.
const MULTISHOT_ANGLE: f32 = 10.0;

/// Сколько тиков натягивать: быстрая зарядка снимает по четверти секунды.
fn charge_ticks(quick: i32) -> i32 {
    (((CHARGE_SECONDS - 0.25 * quick as f32).max(0.0)) * 20.0).floor() as i32
}

/// Доля натяжения после стольких тиков.
fn charged_share(used: i32, duration: i32) -> f32 {
    used as f32 / duration as f32
}

/// Взгляд (`calculateViewVector`).
pub(super) fn view(pitch: f32, yaw: f32) -> [f64; 3] {
    let (x, y) = (pitch.to_radians(), (-yaw).to_radians());
    [
        f64::from(y.sin() * x.cos()),
        f64::from(-x.sin()),
        f64::from(y.cos() * x.cos()),
    ]
}

/// Поворот `v` вокруг перпендикулярной ему оси `axis` на `degrees`.
fn rotated(v: [f64; 3], axis: [f64; 3], degrees: f32) -> [f64; 3] {
    let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
    let cross = [
        axis[1] * v[2] - axis[2] * v[1],
        axis[2] * v[0] - axis[0] * v[2],
        axis[0] * v[1] - axis[1] * v[0],
    ];
    std::array::from_fn(|a| v[a] * cos + cross[a] * sin)
}

/// Угол стрелы номер `index` из `count`: средняя прямо, остальные по очереди в стороны.
fn fan(index: usize, count: usize, widest: f32) -> f32 {
    let step = match count {
        0 | 1 => 0.0,
        _ => 2.0 * widest / (count - 1) as f32,
    };
    let offset = (count.saturating_sub(1) % 2) as f32 * step / 2.0;
    let side = if index.is_multiple_of(2) { 1.0 } else { -1.0 };
    offset + side * index.div_ceil(2) as f32 * step
}

impl Game<'_> {
    pub(super) fn level_of(&self, stack: &Stack, name: &str) -> i32 {
        let found = self.shared.loot.enchantments(stack);
        found.iter().find(|e| e.0 == name).map_or(0, |e| e.1)
    }

    /// Чем зарядить: фейерверк берется только из второй руки, стрелы откуда угодно.
    fn crossbow_ammo(&self, id: u64) -> Option<usize> {
        let offhand = self.players.get(&id)?.inventory[OFFHAND].as_ref();
        if offhand.is_some_and(|s| self.shared.item_table.name(s.item) == ROCKET) {
            return Some(OFFHAND);
        }
        self.ammo_slot(id)
    }

    /// Правая кнопка с арбалетом: `true`, если в этой ячейке арбалет.
    pub(super) fn use_crossbow(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(stack) = player.inventory[slot].as_ref() else {
            return false;
        };
        let item = stack.item;
        if self.shared.item_table.name(item) != NAME {
            return false;
        }
        if !player.vitals.alive() || player.teleport.is_some() {
            return true;
        }
        if !self.shared.item_table.charged(stack).is_empty() {
            self.fire_crossbow(id, slot);
            return true;
        }
        let loaded = self.crossbow_ammo(id).is_some();
        if let Some(player) = self.players.get_mut(&id)
            && (loaded || player.creative())
        {
            player.vitals.eating = None;
            player.combat.drawing = Some(Drawing {
                slot,
                item,
                ticks: 0,
            });
        }
        true
    }

    /// `onUseTick`: звуки натяжения, а в конце стрела ложится на тетиву.
    pub(super) fn crossbow_tick(&mut self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(drawn) = player.combat.drawing else {
            return;
        };
        let Some(stack) = player.inventory[drawn.slot].clone() else {
            return;
        };
        if self.shared.item_table.name(stack.item) != NAME {
            return;
        }
        let at = player.position;
        let quick = self.level_of(&stack, "minecraft:quick_charge").clamp(0, 5);
        let duration = charge_ticks(quick);
        let used = drawn.ticks - 1;
        let share = charged_share(used, duration);
        // звук звучит в тот тик, когда доля перешла порог
        let passed =
            |mark: f32| share >= mark && (used == 0 || charged_share(used - 1, duration) < mark);
        if passed(0.2) {
            let name = match quick {
                0 => "minecraft:item.crossbow.loading_start".to_string(),
                _ => format!("minecraft:item.crossbow.quick_charge_{}", quick.min(3)),
            };
            self.sound_at(at, &name, 0.5, 1.0, None);
        }
        if quick == 0 && passed(0.5) {
            self.sound_at(at, "minecraft:item.crossbow.loading_middle", 0.5, 1.0, None);
        }
        if share >= 1.0 && self.shared.item_table.charged(&stack).is_empty() {
            self.load_crossbow(id, drawn.slot);
        }
    }

    /// `tryLoadProjectiles`: берет стрелу из инвентаря. Лишние стрелы тройного выстрела даровые.
    fn load_crossbow(&mut self, id: u64, slot: usize) {
        let ammo = self.crossbow_ammo(id);
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(weapon) = player.inventory[slot].clone() else {
            return;
        };
        let creative = player.creative();
        let found = ammo.and_then(|from| Some((Some(from), player.inventory[from].clone()?)));
        let (from, mut arrow) = match found {
            Some(found) => found,
            None if creative => {
                let Ok(arrow) = shared.registries.id("item", "minecraft:arrow") else {
                    return;
                };
                (None, Stack::new(arrow, 1))
            }
            None => return,
        };
        arrow.count = 1;
        let count = 1 + 2 * self.level_of(&weapon, "minecraft:multishot").clamp(0, 8);
        let mut free = arrow.clone();
        shared.item_table.set_intangible(&mut free);
        let projectiles: Vec<Stack> = (0..count)
            .map(|index| {
                if creative || index > 0 {
                    free.clone()
                } else {
                    arrow.clone()
                }
            })
            .collect();
        if !creative && let Some(from) = from {
            self.consume(id, from);
        }
        let at = self.players.get_mut(&id).map(|player| {
            if let Some(stack) = player.inventory[slot].as_mut() {
                shared.item_table.set_charged(stack, &projectiles);
            }
            player.position
        });
        self.send_inventory(id);
        if let Some(at) = at {
            let pitch = 1.0 / (self.random.next_float() * 0.5 + 1.0) + 0.2;
            self.sound_at(at, "minecraft:item.crossbow.loading_end", 1.0, pitch, None);
        }
    }

    /// `performShooting`: все заряженное разом.
    fn fire_crossbow(&mut self, id: u64, slot: usize) {
        let shared = self.shared;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(weapon) = player.inventory[slot].as_mut() else {
            return;
        };
        let projectiles = shared.item_table.charged(weapon);
        shared.item_table.set_charged(weapon, &[]);
        let weapon = weapon.clone();
        self.send_inventory(id);
        self.achieve(id, Event::ShotCrossbow(weapon.item));
        self.used_slot(id, slot);
        let multishot = self.level_of(&weapon, "minecraft:multishot").clamp(0, 8);
        let pierce = self.level_of(&weapon, "minecraft:piercing").clamp(0, 127);
        let count = projectiles.len();
        for (index, mut projectile) in projectiles.into_iter().enumerate() {
            let uuid = self.new_uuid();
            let Some(player) = self.players.get(&id) else {
                return;
            };
            // сломался на прошлой стреле
            if player.inventory[slot]
                .as_ref()
                .is_none_or(|s| s.item != weapon.item)
            {
                return;
            }
            let [x, y, z] = eye_position(player);
            let (yaw, pitch) = player.rotation;
            let (owner, at) = (player.uuid, player.position);
            let angle = fan(index, count, MULTISHOT_ANGLE * multishot as f32);
            let aim = rotated(view(pitch, yaw), view(pitch - 90.0, yaw), angle);
            let size = aim.iter().map(|v| v * v).sum::<f64>().sqrt().max(1.0e-5);
            let velocity = aim.map(|v| {
                let noise = SPREAD * (self.random.next_double() - self.random.next_double());
                (v / size + noise) * POWER
            });
            let name = shared.item_table.name(projectile.item);
            let rocket = name == ROCKET;
            let flies = if name == "minecraft:spectral_arrow" {
                Flies::SpectralArrow
            } else {
                Flies::Arrow
            };
            let intangible = shared.item_table.take_intangible(&mut projectile);
            if rocket {
                let entity = player.entity_id;
                let velocity = velocity.map(|v| v / POWER * ROCKET_POWER);
                let way = Launch::Aimed(velocity);
                self.launch_rocket(projectile, [x, y - 0.15, z], entity, way);
                self.wear(id, slot, ROCKET_WEAR);
            } else {
                let mut shot = Shot::new(flies, uuid, [x, y - 0.1, z]);
                shot.launch(velocity);
                shot.owner = Some(owner);
                shot.item = Some(projectile);
                shot.pickup = if intangible { CREATIVE_ONLY } else { ANYONE };
                shot.critical = true;
                shot.pierce = pierce;
                shot.crossbow = true;
                shot.weapon = Some(weapon.item);
                self.add_shot(shot);
                self.wear(id, slot, 1);
            }
            let pitch = match index {
                0 => 1.0,
                _ => {
                    let base = if index % 2 == 1 { 0.63 } else { 0.43 };
                    1.0 / (self.random.next_float() * 0.5 + 1.8) + base
                }
            };
            self.sound_at(at, "minecraft:item.crossbow.shoot", 1.0, pitch, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{charge_ticks, fan, rotated, view};

    #[test]
    fn charge_time_and_fan() {
        assert_eq!([0, 1, 2, 3].map(charge_ticks), [25, 20, 15, 10]);
        assert_eq!([0, 1, 2].map(|i| fan(i, 3, 10.0)), [0.0, -10.0, 10.0]);
        assert_eq!(fan(0, 1, 0.0), 0.0);
        // на юг и чуть правее: поворот вокруг "вверх" уводит вбок, высота не меняется
        let turned = rotated(view(0.0, 0.0), view(-90.0, 0.0), 90.0);
        assert!(turned[0].abs() > 0.999 && turned[1].abs() < 1.0e-6);
    }
}
