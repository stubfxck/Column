//! Сферы опыта (`ExperienceOrb`): падение, полет к игроку, слияние, подбор и починка.

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::actions::{HOTBAR, OFFHAND};
use super::drops::normalize;
use super::grid::{Grid, Placed};
use super::stored::Common;
use super::survival::SPECTATOR;
use super::{Game, chunk_of};
use crate::rules::Rule;

/// Ширина и высота сферы (`EntityType.EXPERIENCE_ORB`).
const SIZE: f64 = 0.5;
const EYE: f64 = SIZE * 0.85;
const GRAVITY: f64 = 0.03;
/// Урон огнем, лавой и кактусом, который сфера переживает.
const HEALTH: i32 = 5;
/// Сфера пропадает через пять минут.
const LIFETIME: i32 = 6000;
/// Дальше этого сфера игрока не замечает.
const FOLLOW: f64 = 8.0;
/// Сливаются сферы, чьи номера совпадают по этому модулю.
const GROUPS: i32 = 40;
/// Дальность, с которой клиент видит сферу, в блоках.
const RANGE: f64 = 6.0 * 16.0;
/// Место рассылается раз в двадцать тиков.
const INTERVAL: i32 = 20;
/// Пауза между подборами у одного игрока (`takeXpDelay`).
const TAKE_DELAY: i32 = 2;

pub(super) struct Orb {
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    value: i32,
    /// Сколько одинаковых сфер слито в эту.
    count: i32,
    age: i32,
    health: i32,
    on_ground: bool,
    following: Option<u64>,
    sent: [f64; 3],
    pub(super) watchers: BTreeSet<u64>,
}

impl Placed for Orb {
    fn position(&self) -> [f64; 3] {
        self.position
    }
}

pub(super) type Orbs = Grid<Orb>;

/// Крупнейшая сфера не дороже `amount` (`getExperienceValue`).
fn portion(amount: i32) -> i32 {
    const SIZES: [i32; 10] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3];
    SIZES.into_iter().find(|&s| amount >= s).unwrap_or(1)
}

fn bounds(position: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let [x, y, z] = position;
    let half = SIZE / 2.0;
    ([x - half, y, z - half], [x + half, y + SIZE, z + half])
}

fn shrunk(position: [f64; 3], by: f64) -> ([f64; 3], [f64; 3]) {
    let (min, max) = bounds(position);
    (min.map(|v| v + by), max.map(|v| v - by))
}

fn overlap(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|i| a.0[i] < b.1[i] && a.1[i] > b.0[i])
}

impl Orb {
    pub(super) fn save(&self) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: self.on_ground,
        };
        common.write(
            "minecraft:experience_orb",
            vec![
                ("Health", Tag::Short(self.health as i16)),
                ("Age", Tag::Short(self.age as i16)),
                ("Value", Tag::Short(self.value as i16)),
                ("Count", Tag::Int(self.count)),
            ],
        )
    }

    pub(super) fn load(record: &Tag) -> Option<Self> {
        let common = Common::read(record)?;
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        Some(Self {
            uuid: common.uuid,
            position: common.position,
            velocity: common.velocity,
            value: number("Value").unwrap_or(0),
            count: number("Count").filter(|&c| c > 0).unwrap_or(1),
            age: number("Age").unwrap_or(0),
            health: number("Health").unwrap_or(HEALTH),
            on_ground: common.on_ground,
            following: None,
            sent: common.position,
            watchers: BTreeSet::new(),
        })
    }
}

impl Game<'_> {
    /// `ExperienceOrb.award`: опыт ложится в мир сферами.
    pub(super) fn award(&mut self, position: [f64; 3], mut amount: i32) {
        while amount > 0 {
            let value = portion(amount);
            amount -= value;
            if !self.join_orb(position, value) {
                self.spawn_orb(position, value);
            }
        }
    }

    /// Опыт из блока (`Block.popExperience`).
    pub(super) fn pop_experience(&mut self, pos: (i32, i32, i32), amount: i32) {
        if self.shared.rules.on(Rule::BlockDrops) {
            let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
            self.award(center, amount);
        }
    }

    /// Новая порция добавляется к лежащей рядом (`tryMergeToExisting`).
    fn join_orb(&mut self, position: [f64; 3], value: i32) -> bool {
        let area = (position.map(|v| v - 0.5), position.map(|v| v + 0.5));
        let pick = self.random.next_int_bounded(GROUPS);
        let found = self.orbs.around(area.0, area.1).into_iter().find(|id| {
            self.orbs.get(id).is_some_and(|orb| {
                (id - pick) % GROUPS == 0
                    && orb.value == value
                    && overlap(bounds(orb.position), area)
            })
        });
        let Some(orb) = found.and_then(|id| self.orbs.get_mut(&id)) else {
            return false;
        };
        orb.count += 1;
        orb.age = 0;
        true
    }

    fn spawn_orb(&mut self, position: [f64; 3], value: i32) {
        let uuid = (self.random.next_long() as u64 as u128) << 64
            | u128::from(self.random.next_long() as u64);
        let mut side = || (self.random.next_double() * 0.2 - 0.1) * 2.0;
        let (x, z) = (side(), side());
        let velocity = [x, self.random.next_double() * 0.2 * 2.0, z];
        let orb = Orb {
            uuid,
            position,
            velocity,
            value,
            count: 1,
            age: 0,
            health: HEALTH,
            on_ground: false,
            following: None,
            sent: position,
            watchers: BTreeSet::new(),
        };
        self.orbs.insert(self.shared.entity_id(), orb);
    }

    pub(super) fn tick_orbs(&mut self) {
        let ids: Vec<i32> = self.orbs.keys().copied().collect();
        for id in ids {
            let Some(mut orb) = self.orbs.remove(&id) else {
                continue;
            };
            let chunk = chunk_of(orb.position);
            let ready = self.slots.get(&chunk).is_some_and(|s| s.chunk.is_some());
            if !ready || !self.running || self.advance_orb(id, &mut orb) {
                self.orbs.insert(id, orb);
            } else {
                self.forget_orb(id, &orb);
            }
        }
        self.take_orbs();
        self.sync_orbs();
    }

    /// Тик одной сферы; `false`, если она пропала.
    fn advance_orb(&mut self, id: i32, orb: &mut Orb) -> bool {
        let mut v = orb.velocity;
        let (min, max) = shrunk(orb.position, 0.001);
        let [water, _] = self.wade_box(min, max, orb.position[1], &mut v);
        let (min, max) = shrunk(orb.position, 1.0e-7);
        let colliding = self.stuck(min, max);
        if water.height > EYE {
            let slow = f64::from(0.99f32);
            let rise = f64::from(5.0e-4f32);
            v = [
                v[0] * slow,
                (v[1] + rise).min(f64::from(0.06f32)),
                v[2] * slow,
            ];
        } else if !colliding {
            v[1] -= GRAVITY;
        }
        if self.name_at_is(orb.position, "minecraft:lava") {
            let mut spread =
                || f64::from((self.random.next_float() - self.random.next_float()) * 0.2);
            let x = spread();
            v = [x, f64::from(0.2f32), spread()];
        }
        if orb.age % 20 == 1 {
            self.merge_orbs(id, orb);
        }
        self.follow(orb, &mut v);
        if orb.following.is_none() && colliding {
            let ahead: [f64; 3] = std::array::from_fn(|i| orb.position[i] + v[i]);
            let (min, max) = shrunk(ahead, 1.0e-7);
            if self.stuck(min, max) {
                self.push_out(orb.position, SIZE, &mut v);
            }
        }
        let fall = v[1];
        let (min, max) = bounds(orb.position);
        let moved = self.collide(min, max, v);
        for axis in 0..3 {
            orb.position[axis] += moved[axis];
        }
        orb.on_ground = moved[1] != fall && fall < 0.0;
        for axis in 0..3 {
            if moved[axis] != v[axis] {
                v[axis] = 0.0;
            }
        }
        if self.sticky(orb.position) {
            let factor = f64::from(0.4f32);
            v = [v[0] * factor, v[1], v[2] * factor];
        }
        let mut drag = 0.98f32;
        if orb.on_ground {
            drag *= self.friction(orb.position);
        }
        v = v.map(|a| a * f64::from(drag));
        if orb.on_ground && fall < -GRAVITY {
            v[1] = -fall * 0.4;
        }
        orb.velocity = v;
        orb.age += 1;
        let (min, max) = shrunk(orb.position, 1.0e-5);
        orb.health -= self.harm(min, max, true);
        let floor = f64::from(self.dimension.vert.min_y) - 64.0;
        orb.health > 0 && orb.age < LIFETIME && orb.position[1] > floor
    }

    fn name_at_is(&self, position: [f64; 3], name: &str) -> bool {
        let [x, y, z] = position.map(|v| v.floor() as i32);
        self.shared.world.blocks.reg.name(self.block((x, y, z))) == name
    }

    /// `scanForMerges`: соседние сферы той же цены сливаются в эту.
    fn merge_orbs(&mut self, id: i32, orb: &mut Orb) {
        let (mut min, mut max) = bounds(orb.position);
        min = min.map(|v| v - 0.5);
        max = max.map(|v| v + 0.5);
        for other in self.orbs.around(min, max) {
            let matches = self.orbs.get(&other).is_some_and(|o| {
                (other - id) % GROUPS == 0
                    && o.value == orb.value
                    && overlap(bounds(o.position), (min, max))
            });
            if let Some(taken) = matches.then(|| self.orbs.remove(&other)).flatten() {
                orb.count += taken.count;
                orb.age = orb.age.min(taken.age);
                self.forget_orb(other, &taken);
            }
        }
    }

    /// `followNearbyPlayer`: сфера тянется к ближайшему игроку.
    fn follow(&self, orb: &mut Orb, v: &mut [f64; 3]) {
        let distance =
            |at: [f64; 3]| -> f64 { (0..3).map(|i| (at[i] - orb.position[i]).powi(2)).sum() };
        let kept = orb
            .following
            .and_then(|id| self.players.get(&id))
            .filter(|p| p.game_mode != SPECTATOR && distance(p.position) <= FOLLOW * FOLLOW);
        if kept.is_none() {
            orb.following = self
                .players
                .iter()
                .filter(|(_, p)| !p.won && p.game_mode != SPECTATOR)
                .filter(|(_, p)| distance(p.position) < FOLLOW * FOLLOW)
                .min_by(|a, b| distance(a.1.position).total_cmp(&distance(b.1.position)))
                // мертвый ближайший не заменяется следующим
                .filter(|(_, p)| p.vitals.alive())
                .map(|(&id, _)| id);
        }
        let Some(player) = orb.following.and_then(|id| self.players.get(&id)) else {
            return;
        };
        let [x, y, z] = player.position;
        let delta = [
            x - orb.position[0],
            y + player.eye_height() / 2.0 - orb.position[1],
            z - orb.position[2],
        ];
        let length: f64 = delta.iter().map(|d| d * d).sum();
        let power = 1.0 - length.sqrt() / FOLLOW;
        let pull = power * power * 0.1;
        for (speed, toward) in v.iter_mut().zip(normalize(delta)) {
            *speed += toward * pull;
        }
    }

    /// Молния сжигает сферы в коробке: здоровья у них на один ее удар.
    pub(super) fn shock_orbs(&mut self, low: [f64; 3], high: [f64; 3]) {
        let wide = (low.map(|v| v - 1.0), high.map(|v| v + 1.0));
        for id in self.orbs.around(wide.0, wide.1) {
            let hit = self.orbs.get(&id).is_some_and(|orb| {
                let (min, max) = bounds(orb.position);
                overlap((min, max), (low, high))
            });
            if hit && let Some(orb) = self.orbs.remove(&id) {
                self.forget_orb(id, &orb);
            }
        }
    }

    pub(super) fn forget_orb(&self, id: i32, orb: &Orb) {
        self.send_to_all(&orb.watchers, &play::remove_entities(&[id]));
    }

    /// Каждый игрок берет по одной из касающихся его сфер не чаще раза в два тика.
    fn take_orbs(&mut self) {
        let ids: Vec<u64> = self.players.keys().copied().collect();
        for player_id in ids {
            let Some(player) = self.players.get_mut(&player_id) else {
                continue;
            };
            player.xp.delay = (player.xp.delay - 1).max(0);
            let present = !player.won && player.vitals.alive() && player.game_mode != SPECTATOR;
            if !present || self.orbs.is_empty() {
                continue;
            }
            let [x, y, z] = player.position;
            let (width, height) = player.size();
            let reach = width / 2.0 + 1.0;
            let area = (
                [x - reach, y - 0.5, z - reach],
                [x + reach, y + height + 0.5, z + reach],
            );
            let (entity, ready) = (player.entity_id, player.xp.delay == 0);
            let mut touching = self
                .orbs
                .around(area.0.map(|v| v - SIZE), area.1.map(|v| v + SIZE));
            touching.retain(|id| {
                self.orbs
                    .get(id)
                    .is_some_and(|o| overlap(bounds(o.position), area))
            });
            if touching.is_empty() || !ready {
                continue;
            }
            let id = touching[self.random.next_int_bounded(touching.len() as i32) as usize];
            let Some(mut orb) = self.orbs.remove(&id) else {
                continue;
            };
            let packet = play::take_item_entity(id, entity, 1);
            self.send_to_all(&orb.watchers, &packet);
            let left = self.mend(player_id, orb.value);
            if left > 0 {
                self.give_points(player_id, left);
            }
            if let Some(player) = self.players.get_mut(&player_id) {
                player.xp.delay = TAKE_DELAY;
            }
            // сферу клиент пакетом подбора не убирает: это делает только конец запаса
            orb.count -= 1;
            if orb.count > 0 {
                self.orbs.insert(id, orb);
            } else {
                self.forget_orb(id, &orb);
            }
        }
    }

    /// Починка (`repairPlayerItems`): изношенная вещь с ней берет опыт себе. Возвращает остаток.
    fn mend(&mut self, id: u64, mut amount: i32) -> i32 {
        loop {
            let Some(player) = self.players.get(&id) else {
                return amount;
            };
            let table = &self.shared.item_table;
            let worn = [HOTBAR + player.held, OFFHAND, 5, 6, 7, 8];
            let damaged: Vec<usize> = worn
                .into_iter()
                .filter(|&slot| {
                    player.inventory[slot].as_ref().is_some_and(|stack| {
                        table.damage(stack) > 0
                            && self
                                .shared
                                .loot
                                .enchantments(stack)
                                .iter()
                                .any(|(name, _)| name == "minecraft:mending")
                    })
                })
                .collect();
            if damaged.is_empty() {
                return amount;
            }
            let slot = damaged[self.random.next_int_bounded(damaged.len() as i32) as usize];
            let Some(player) = self.players.get_mut(&id) else {
                return amount;
            };
            let Some(stack) = &mut player.inventory[slot] else {
                return amount;
            };
            // чинит по две единицы прочности за очко
            let table = &self.shared.item_table;
            let offered = amount.saturating_mul(2);
            let damage = table.damage(stack);
            let repair = offered.min(damage);
            table.set_damage(stack, damage - repair);
            self.send_inventory(id);
            if repair <= 0 {
                return 0;
            }
            amount -= (i64::from(repair) * i64::from(amount) / i64::from(offered)) as i32;
            if amount <= 0 {
                return 0;
            }
        }
    }

    fn sync_orbs(&mut self) {
        let kind = self.shared.orb_type;
        let limit = self.shared.config.view_distance.max(2);
        for (&id, orb) in self.orbs.iter_mut() {
            let chunk = chunk_of(orb.position);
            let now: BTreeSet<u64> = self
                .players
                .iter()
                .filter(|(_, p)| {
                    let view = p.view_distance.clamp(2, limit);
                    let range = RANGE.min(f64::from(view * 16));
                    let dx = p.position[0] - orb.position[0];
                    let dz = p.position[2] - orb.position[2];
                    !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
                })
                .map(|(&viewer, _)| viewer)
                .collect();
            let moved = orb.age % INTERVAL == 0 && orb.sent != orb.position;
            let update = moved.then(|| {
                play::entity_position_sync(
                    id,
                    orb.position,
                    orb.velocity,
                    (0.0, 0.0),
                    orb.on_ground,
                )
            });
            for viewer in orb.watchers.difference(&now) {
                if let Some(other) = self.players.get(viewer) {
                    other.out.packet(play::remove_entities(&[id]));
                }
            }
            for viewer in &now {
                let Some(other) = self.players.get(viewer) else {
                    continue;
                };
                if orb.watchers.contains(viewer) {
                    if let Some(packet) = &update {
                        other.out.packet(packet.clone());
                    }
                    continue;
                }
                other.out.packet(play::bundle_delimiter());
                other.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: orb.uuid,
                    kind,
                    position: orb.position,
                    velocity: orb.velocity,
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }));
                let data = [EntityData::Experience(orb.value)];
                other.out.packet(play::set_entity_data(id, &data));
                other.out.packet(play::bundle_delimiter());
            }
            if update.is_some() {
                orb.sent = orb.position;
            }
            orb.watchers = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experience_splits_into_vanilla_portions() {
        let mut left = 100;
        let mut parts = Vec::new();
        while left > 0 {
            let part = portion(left);
            parts.push(part);
            left -= part;
        }
        assert_eq!(parts, [73, 17, 7, 3]);
        assert_eq!(portion(2), 1);
    }
}
