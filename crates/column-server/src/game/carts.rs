//! Вагонетки: постановка на рельсы, посадка, ход, толчки, груз, поломка и сохранение. Сам ход
//! по рельсам считает `rails.rs`.

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::blocks::StateId;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::cargo::Cargo;
use super::grid::Placed;
use super::health::Cause;
use super::rails::{self, Motion, Ride};
use super::stored::Common;
use super::survival::{ADVENTURE, SPECTATOR};
use super::tnt::Boom;
use super::vehicles::{
    Look, PLAYER_SEAT, Rider, Seen, keep_passengers, show, take_passengers, with_record,
};
use super::{Game, chunk_of, ticking};
use crate::items::{Items, Stack};
use crate::placement::{self, Pos, tagged};
use crate::rules::Rule;

/// Где над низом вагонетки сидит седок.
const SEAT: f64 = 0.1875;
/// Дальность, на которой вагонетку видно.
const RANGE: f64 = 128.0;
/// Фитиль вагонетки с динамитом от активирующей рельсы.
const FUSE: i32 = 80;
/// Столько тиков горения дает один уголь печной вагонетке и столько в ней помещается.
const FUEL: i32 = 3600;
const FUEL_LIMIT: i32 = 32000;
/// Событие сущности: фитиль подожжен.
const PRIMED: u8 = 70;
/// Как часто нажатая сенсорная рельса проверяет, на месте ли вагонетка.
const DETECT: i64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    /// Обычная: в ней ездят.
    Rideable,
    Chest,
    Furnace,
    Tnt,
    Hopper,
    /// Командная и со спавнером: только катаются.
    Other,
}

impl Sort {
    fn of(name: &str) -> Option<Self> {
        Some(match name.strip_prefix("minecraft:")? {
            "minecart" => Self::Rideable,
            "chest_minecart" => Self::Chest,
            "furnace_minecart" => Self::Furnace,
            "tnt_minecart" => Self::Tnt,
            "hopper_minecart" => Self::Hopper,
            "command_block_minecart" | "spawner_minecart" => Self::Other,
            _ => return None,
        })
    }

    /// Ячеек груза.
    fn slots(self) -> Option<usize> {
        match self {
            Self::Chest => Some(27),
            Self::Hopper => Some(5),
            _ => None,
        }
    }
}

pub(super) fn is_cart(name: &str) -> bool {
    Sort::of(name).is_some()
}

pub(super) struct Cart {
    pub(super) uuid: u128,
    /// Вид сущности, он же предмет.
    pub(super) name: String,
    pub(super) sort: Sort,
    pub(super) motion: Motion,
    damage: f32,
    hurt_time: i32,
    hurt_dir: i32,
    pub(super) riders: Vec<Rider>,
    wet: bool,
    pub(super) cargo: Option<Cargo>,
    /// Воронка выключена активирующей рельсой.
    enabled: bool,
    fuel: i32,
    fuse: i32,
    pub(super) record: Vec<(String, Tag)>,
    pub(super) seen: Seen,
}

impl Placed for Cart {
    fn position(&self) -> [f64; 3] {
        self.motion.position
    }
}

/// Поля записи, за которые отвечает вагонетка.
const OWN: [&str; 7] = [
    "FlippedRotation",
    "HasTicked",
    "Enabled",
    "Fuel",
    "PushX",
    "PushZ",
    "fuse",
];

impl Cart {
    fn new(uuid: u128, name: String, sort: Sort, position: [f64; 3], items: &Items) -> Self {
        let mut motion = Motion::default();
        motion.position = position;
        Self {
            uuid,
            name,
            sort,
            motion,
            damage: 0.0,
            hurt_time: 0,
            hurt_dir: 1,
            riders: Vec::new(),
            wet: false,
            cargo: sort.slots().map(|size| Cargo::load(items, None, size)),
            enabled: true,
            fuel: 0,
            fuse: -1,
            record: Vec::new(),
            seen: Seen::default(),
        }
    }

    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        rails::bounds(self.motion.position)
    }

    /// Запись вагонетки; `aboard` это записи сидящих в ней существ.
    pub(super) fn save(&self, items: &Items, aboard: Vec<Tag>) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.motion.position,
            velocity: self.motion.velocity,
            on_ground: self.motion.on_ground,
        };
        let mut own = vec![
            ("FlippedRotation", Tag::Byte(i8::from(self.motion.flipped))),
            ("HasTicked", Tag::Byte(1)),
        ];
        match self.sort {
            Sort::Hopper => own.push(("Enabled", Tag::Byte(i8::from(self.enabled)))),
            Sort::Furnace => {
                own.push(("PushX", Tag::Double(self.motion.engine[0])));
                own.push(("PushZ", Tag::Double(self.motion.engine[1])));
                own.push(("Fuel", Tag::Short(self.fuel as i16)));
            }
            Sort::Tnt => own.push(("fuse", Tag::Int(self.fuse))),
            _ => {}
        }
        let mut record = self.record.clone();
        if let Some(cargo) = &self.cargo {
            cargo.save(items, &mut record);
        }
        let tag = common.write(&self.name, own);
        with_record(tag, self.motion.yaw, &record, aboard)
    }

    pub(super) fn load(record: &Tag, items: &Items) -> Option<Self> {
        let common = Common::read(record)?;
        let name = record.get("id").and_then(Tag::as_str)?;
        let sort = Sort::of(name)?;
        let mut cart = Self::new(common.uuid, name.to_string(), sort, common.position, items);
        cart.motion.velocity = common.velocity;
        cart.motion.on_ground = common.on_ground;
        if let Some([Tag::Float(yaw), _]) = record.get("Rotation").and_then(Tag::as_list)
            && yaw.is_finite()
        {
            cart.motion.yaw = *yaw;
        }
        let number = |field| record.get(field).and_then(Tag::as_int);
        let double = |field| match record.get(field) {
            Some(&Tag::Double(value)) if value.is_finite() => value,
            _ => 0.0,
        };
        cart.motion.flipped = number("FlippedRotation") == Some(1);
        cart.enabled = number("Enabled") != Some(0);
        cart.fuel = number("Fuel").unwrap_or(0).max(0);
        cart.motion.engine = [double("PushX"), double("PushZ")];
        cart.fuse = number("fuse").unwrap_or(-1);
        cart.cargo = sort
            .slots()
            .map(|size| Cargo::load(items, Some(record), size));
        let mut own = OWN.to_vec();
        if cart.cargo.is_some() {
            own.extend(Cargo::OWN);
        }
        cart.record = Common::foreign(record, &own);
        Some(cart)
    }

    pub(super) fn take_passengers(&mut self) -> Vec<Tag> {
        take_passengers(&mut self.record)
    }

    pub(super) fn keep_passengers(&mut self, left: Vec<Tag>) {
        keep_passengers(&mut self.record, left);
    }

    pub(super) fn mount(&mut self, rider: Rider) {
        self.riders.push(rider);
        self.seen.changed = true;
    }

    fn data(&self) -> Vec<EntityData> {
        let mut data = vec![
            EntityData::HurtTime(self.hurt_time),
            EntityData::HurtDir(self.hurt_dir),
            EntityData::Damage(self.damage),
        ];
        if self.sort == Sort::Furnace {
            data.push(EntityData::CartFuel(self.fuel > 0));
        }
        data
    }

    /// Квадрат горизонтальной скорости.
    fn pace(&self) -> f64 {
        let [x, _, z] = self.motion.velocity;
        x * x + z * z
    }

    fn shake(&mut self) {
        self.hurt_dir = -self.hurt_dir;
        self.hurt_time = 10;
        self.seen.changed = true;
    }

    fn shove(&mut self, x: f64, z: f64) {
        self.motion.velocity[0] += x;
        self.motion.velocity[2] += z;
    }
}

/// Направление от `from` к `to` длиной не больше единицы, ослабленное с расстоянием.
fn apart(from: [f64; 3], to: [f64; 3], square: bool) -> Option<(f64, f64)> {
    let (x, z) = (to[0] - from[0], to[2] - from[2]);
    let mut far = if square {
        x * x + z * z
    } else {
        x.abs().max(z.abs())
    };
    let least = if square {
        f64::from(1.0e-4_f32)
    } else {
        f64::from(0.01_f32)
    };
    if far < least {
        return None;
    }
    far = far.sqrt();
    let (x, z) = (x / far, z / far);
    let power = (1.0 / far).min(1.0);
    Some((x * power, z * power))
}

/// `pushOtherMinecart`: `mine` толкнулась о `other`.
fn collide_carts(mine: &mut Cart, other: &mut Cart) {
    let Some((x, z)) = apart(mine.motion.position, other.motion.position, true) else {
        return;
    };
    let half = f64::from(0.1_f32) * 0.5;
    let (xa, za) = (x * half, z * half);
    let dx = other.motion.position[0] - mine.motion.position[0];
    let dz = other.motion.position[2] - mine.motion.position[2];
    let length = (dx * dx + dz * dz).sqrt();
    let angle = f64::from(mine.motion.yaw).to_radians();
    let dot = ((dx * angle.cos() + dz * angle.sin()) / length).abs();
    if dot < f64::from(0.8_f32) {
        return;
    }
    let [mx, _, mz] = mine.motion.velocity;
    let [ox, _, oz] = other.motion.velocity;
    let scale = |cart: &mut Cart, factor: f64| {
        cart.motion.velocity[0] *= factor;
        cart.motion.velocity[2] *= factor;
    };
    match (other.sort == Sort::Furnace, mine.sort == Sort::Furnace) {
        (true, false) => {
            scale(mine, 0.2);
            mine.shove(ox - xa, oz - za);
            scale(other, 0.95);
        }
        (false, true) => {
            scale(other, 0.2);
            other.shove(mx + xa, mz + za);
            scale(mine, 0.95);
        }
        _ => {
            let (x, z) = ((ox + mx) / 2.0, (oz + mz) / 2.0);
            scale(mine, 0.2);
            mine.shove(x - xa, z - za);
            scale(other, 0.2);
            other.shove(x + xa, z + za);
        }
    }
}

fn overlaps(min: [f64; 3], max: [f64; 3], (low, high): ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|a| min[a] < high[a] && max[a] > low[a])
}

/// Где вагонетка нажимает сенсорную рельсу.
fn detector_box(pos: Pos) -> ([f64; 3], [f64; 3]) {
    let [x, y, z] = [pos.0, pos.1, pos.2].map(f64::from);
    ([x + 0.2, y, z + 0.2], [x + 0.8, y + 0.8, z + 0.8])
}

impl Game<'_> {
    /// `MinecartItem.useOn`: щелчок вагонеткой по рельсе. `false`, если в ячейке не вагонетка
    /// или щелкнули не по рельсе.
    pub(super) fn place_cart(&mut self, id: u64, slot: usize, pos: Pos) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if matches!(player.game_mode, ADVENTURE | SPECTATOR) {
            return false;
        }
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        let name = self.shared.item_table.name(item).to_string();
        let Some(sort) = Sort::of(&name) else {
            return false;
        };
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        if !tagged(data, "minecraft:rails", state) {
            return false;
        }
        let slope = data
            .reg
            .property(state, "shape")
            .is_some_and(|shape| shape.starts_with("ascending"));
        let rise = if slope { 0.5 } else { 0.0 };
        let at = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 0.0625 + rise,
            f64::from(pos.2) + 0.5,
        ];
        self.set_cart(name, sort, at);
        self.consume(id, slot);
        true
    }

    fn set_cart(&mut self, name: String, sort: Sort, at: [f64; 3]) {
        let uuid = self.new_uuid();
        let cart = Cart::new(uuid, name, sort, at, &self.shared.item_table);
        let entity = self.shared.entity_id();
        self.carts.insert(entity, cart);
        self.sync_cart(entity);
    }

    /// Ставит вагонетку этим предметом в точку; `false`, если это не она.
    pub(super) fn set_cart_of(&mut self, name: String, at: [f64; 3]) -> bool {
        let Some(sort) = Sort::of(&name) else {
            return false;
        };
        self.set_cart(name, sort, at);
        true
    }

    /// Правый щелчок по вагонетке. `false`, если это не она.
    pub(super) fn use_cart(&mut self, id: u64, entity: i32, hand: i32) -> bool {
        let Some(cart) = self.carts.get(&entity) else {
            return false;
        };
        let (sort, at, taken) = (cart.sort, cart.motion.position, !cart.riders.is_empty());
        let Some(player) = self.players.get(&id) else {
            return true;
        };
        let far: f64 = (0..3).map(|a| (at[a] - player.position[a]).powi(2)).sum();
        if player.game_mode == SPECTATOR
            || !player.vitals.alive()
            || player.teleport.is_some()
            || far > 36.0
        {
            return true;
        }
        match sort {
            Sort::Rideable => {
                if !taken && !player.sneaking && player.riding.is_none() {
                    self.seat_player(id, entity);
                }
            }
            Sort::Chest | Sort::Hopper => self.open_cargo(id, entity),
            Sort::Furnace => {
                let slot = if hand == 0 {
                    HOTBAR + player.held
                } else {
                    OFFHAND
                };
                let from = player.position;
                let fuel = player.inventory[slot].as_ref().is_some_and(|s| {
                    let registries = &self.shared.registries;
                    registries
                        .tag("item", "minecraft:furnace_minecart_fuel")
                        .is_some_and(|items| items.contains(&s.item))
                });
                if fuel
                    && let Some(cart) = self.carts.get_mut(&entity)
                    && cart.fuel + FUEL <= FUEL_LIMIT
                {
                    cart.fuel += FUEL;
                    // толкает от того, кто подбросил топливо
                    cart.motion.engine = [at[0] - from[0], at[2] - from[2]];
                    cart.seen.changed = true;
                    self.consume(id, slot);
                }
            }
            Sort::Tnt | Sort::Other => {}
        }
        true
    }

    fn seat_player(&mut self, id: u64, entity: i32) {
        let Some(cart) = self.carts.get_mut(&entity) else {
            return;
        };
        cart.mount(Rider::Player(id));
        let [x, y, z] = cart.motion.position;
        let seat = [x, y + SEAT - PLAYER_SEAT, z];
        let yaw = cart.motion.yaw;
        let teleport = self.shared.teleport_id();
        if let Some(player) = self.players.get_mut(&id) {
            player.riding = Some(entity);
            player.teleport = Some(teleport);
            player.vitals.fall = 0.0;
            // углы клиента не трогаются: они в пакете относительные и нулевые
            player.out.packet(play::player_position(
                teleport, seat, [0.0; 3], 0.0, 0.0, 0x18,
            ));
        }
        self.carry(Rider::Player(id), seat, yaw);
        self.sync_cart(entity);
    }

    /// `getDismountLocationForPassenger` вагонетки: сбоку по ходу, потом сзади и спереди.
    pub(super) fn cart_landing(&self, cart: &Cart) -> [f64; 3] {
        let [x, y, z] = cart.motion.position;
        // стороны по часовой стрелке от юга
        const SIDES: [(i32, i32); 4] = [(0, 1), (-1, 0), (0, -1), (1, 0)];
        let facing = ((f64::from(cart.motion.yaw) / 90.0 + 0.5).floor() as i32).rem_euclid(4);
        let turned = if cart.motion.flipped {
            facing + 3
        } else {
            facing + 1
        };
        let side = |n: i32| SIDES[((turned + n) % 4) as usize];
        let sum = |a: (i32, i32), b: (i32, i32)| (a.0 + b.0, a.1 + b.1);
        let (forward, right, back, left) = (side(0), side(1), side(2), side(3));
        let around = [
            right,
            left,
            sum(back, right),
            sum(back, left),
            sum(forward, right),
            sum(forward, left),
            back,
            forward,
        ];
        let base = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        for (height, rows) in [(1.8, &[0, 1, -1][..]), (1.5, &[0, 1, -1]), (0.6, &[0, 1])] {
            for &dy in rows {
                for (dx, dz) in around {
                    let cell = (base.0 + dx, base.1 + dy, base.2 + dz);
                    let Some(floor) = self.floor_of(cell) else {
                        continue;
                    };
                    let (cx, cz) = (f64::from(cell.0) + 0.5, f64::from(cell.2) + 0.5);
                    let cy = f64::from(cell.1) + floor;
                    if !self.stuck([cx - 0.3, cy, cz - 0.3], [cx + 0.3, cy + height, cz + 0.3]) {
                        return [cx, cy, cz];
                    }
                }
            }
        }
        [x, y + rails::HEIGHT, z]
    }

    /// Ссаживает всех из вагонетки, взятой из списка.
    fn eject(&mut self, cart: &mut Cart) {
        if cart.riders.is_empty() {
            return;
        }
        let landing = self.cart_landing(cart);
        for rider in std::mem::take(&mut cart.riders) {
            self.put_ashore(rider, landing);
        }
        cart.seen.changed = true;
    }

    /// Удар. `false`, если это не вагонетка.
    pub(super) fn hit_cart(&mut self, id: u64, entity: i32) -> bool {
        if self.carts.get(&entity).is_none() {
            return false;
        }
        let Some(player) = self.players.get(&id) else {
            return true;
        };
        if matches!(player.game_mode, ADVENTURE | SPECTATOR)
            || player.won
            || !player.vitals.alive()
            || player.vitals.loading > 0
            || player.riding == Some(entity)
        {
            return true;
        }
        let creative = player.creative();
        let power = self.attribute(player, "minecraft:attack_damage") as f32;
        let at = player.position;
        let Some(cart) = self.carts.get_mut(&entity) else {
            return true;
        };
        let far: f64 = (0..3)
            .map(|a| (cart.motion.position[a] - at[a]).powi(2))
            .sum();
        if far > 49.0 {
            return true;
        }
        cart.shake();
        cart.damage += power * 10.0;
        if creative {
            self.destroy_cart(entity, false);
        } else if cart.damage > 40.0 {
            self.break_cart(entity, false);
        } else {
            self.sync_cart(entity);
        }
        true
    }

    /// Вагонетку сломали в бою или огнем: та, что с динамитом, на ходу вместо этого загорается.
    fn break_cart(&mut self, entity: i32, fiery: bool) {
        let Some(cart) = self.carts.get(&entity) else {
            return;
        };
        if cart.sort == Sort::Tnt && (fiery || cart.pace() >= f64::from(0.01_f32)) {
            if cart.fuse < 0 {
                let short = self.random.next_int_bounded(20) + self.random.next_int_bounded(20);
                self.prime_cart(entity, short);
            }
            self.sync_cart(entity);
            return;
        }
        self.destroy_cart(entity, true);
    }

    /// Убирает вагонетку без добычи и груза, пассажиры выходят.
    pub(super) fn discard_cart(&mut self, entity: i32) {
        let Some(mut cart) = self.carts.remove(&entity) else {
            return;
        };
        self.eject(&mut cart);
        self.send_to_all(&cart.seen.watchers, &play::remove_entities(&[entity]));
    }

    /// Убирает вагонетку; `drop`: выпадает ли она сама предметом. Груз высыпается всегда, когда
    /// вещи вообще выпадают.
    fn destroy_cart(&mut self, entity: i32, drop: bool) {
        let Some(mut cart) = self.carts.remove(&entity) else {
            return;
        };
        self.eject(&mut cart);
        self.send_to_all(&cart.seen.watchers, &play::remove_entities(&[entity]));
        if !self.shared.rules.on(Rule::EntityDrops) {
            return;
        }
        let position = cart.motion.position;
        if drop {
            let item = if cart.sort == Sort::Other {
                "minecraft:minecart"
            } else {
                &cart.name
            };
            if let Ok(item) = self.shared.registries.id("item", item) {
                self.drop_item(position, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
            }
        }
        if let Some(cargo) = cart.cargo.take() {
            self.spill_cargo(position, cargo);
        }
    }

    fn prime_cart(&mut self, entity: i32, fuse: i32) {
        if !self.shared.rules.on(Rule::TntExplodes) {
            return;
        }
        let Some(cart) = self.carts.get_mut(&entity) else {
            return;
        };
        cart.fuse = fuse;
        let at = cart.motion.position;
        let watchers = cart.seen.watchers.clone();
        self.send_to_all(&watchers, &play::entity_event(entity, PRIMED));
        self.sound_at(at, "minecraft:entity.tnt.primed", 1.0, 1.0, None);
    }

    /// Взрыв вагонетки с динамитом; чем быстрее ехала, тем он может быть сильнее.
    fn explode_cart(&mut self, entity: i32, pace: f64, service: &ChunkService) {
        let Some(cart) = self.carts.get(&entity) else {
            return;
        };
        let primed = cart.fuse >= 0;
        if !self.shared.rules.on(Rule::TntExplodes) {
            if primed {
                self.destroy_cart(entity, false);
            }
            return;
        }
        let center = cart.motion.position;
        let extra = self.random.next_double() * 1.5 * pace.sqrt().min(5.0);
        self.destroy_cart(entity, false);
        let boom = Boom {
            center,
            radius: (4.0 + extra) as f32,
            fire: false,
            decay: self.shared.rules.on(Rule::TntExplosionDropDecay),
            cause: Cause::Explosion,
            flooded: None,
            harmless: false,
            spare_rails: primed,
            gust: None,
            skull: None,
        };
        self.explode(&boom, service);
    }

    /// Взрыв бьет вагонетку как существо рядом; заслоны не учитываются.
    pub(super) fn blast_carts(&mut self, center: [f64; 3], radius: f64) {
        let low = center.map(|v| v - radius);
        let high = center.map(|v| v + radius);
        for entity in self.carts.around(low, high) {
            let Some(cart) = self.carts.get_mut(&entity) else {
                continue;
            };
            let square: f64 = (0..3)
                .map(|a| (cart.motion.position[a] - center[a]).powi(2))
                .sum();
            let near = 1.0 - square.sqrt() / radius;
            if near < 0.0 {
                continue;
            }
            cart.shake();
            cart.damage += ((near * near + near) / 2.0 * 7.0 * radius + 1.0) as f32 * 10.0;
            if cart.damage > 40.0 {
                self.break_cart(entity, true);
            }
        }
    }

    /// Молния ломает вагонетку с одного удара, а динамит поджигает.
    pub(super) fn shock_carts(&mut self, low: [f64; 3], high: [f64; 3]) {
        for entity in self
            .carts
            .around(low.map(|v| v - 1.0), high.map(|v| v + 1.0))
        {
            let hit = self.carts.get(&entity).is_some_and(|cart| {
                let (min, max) = cart.bounds();
                overlaps(min, max, (low, high))
            });
            if hit {
                self.break_cart(entity, true);
            }
        }
    }

    /// Куда жмет игрок в вагонетке.
    fn push_of(&self, cart: &Cart) -> Option<[f64; 3]> {
        let Some(&Rider::Player(id)) = cart.riders.first() else {
            return None;
        };
        let player = self.players.get(&id)?;
        let axis = |plus: u8, minus: u8| {
            let held = |bit: u8| player.keys & bit != 0;
            match (held(plus), held(minus)) {
                (true, false) => 1.0,
                (false, true) => -1.0,
                _ => 0.0,
            }
        };
        Some(rails::intent(axis(1, 2), axis(4, 8), player.rotation.0))
    }

    pub(super) fn tick_carts(&mut self, service: &ChunkService) {
        if !self.carts.is_empty() {
            let ids: Vec<i32> = self.carts.keys().copied().collect();
            for id in ids {
                self.tick_cart(id, service);
            }
        }
        if self.running {
            self.check_detectors(service);
        }
    }

    fn tick_cart(&mut self, id: i32, service: &ChunkService) {
        let Some(mut cart) = self.carts.remove(&id) else {
            return;
        };
        // умершие и пропавшие больше не сидят
        let riders = cart.riders.len();
        cart.riders.retain(|&rider| match rider {
            Rider::Player(p) => self
                .players
                .get(&p)
                .is_some_and(|p| p.vitals.alive() && p.game_mode != SPECTATOR),
            Rider::Mob(m) => self.mobs.get(&m).is_some_and(|m| m.alive()),
        });
        cart.seen.changed |= riders != cart.riders.len();
        if cart.hurt_time > 0 {
            cart.hurt_time -= 1;
            cart.seen.changed = true;
        }
        if cart.damage > 0.0 {
            cart.damage = (cart.damage - 1.0).max(0.0);
            cart.seen.changed = true;
        }
        // в остановленном мире едет только вагонетка с игроком; в неготовом чанке стоит любая:
        // вокруг нее ничего не видно
        let carries = cart.riders.iter().any(|r| matches!(r, Rider::Player(_)));
        if !self.running && !carries || !ticking(&self.slots, chunk_of(cart.motion.position)) {
            self.carts.insert(id, cart);
            self.sync_cart(id);
            return;
        }
        let ride = Ride {
            ridden: !cart.riders.is_empty(),
            wet: cart.wet,
            push: self.push_of(&cart),
            furnace: cart.sort == Sort::Furnace,
            keep: cart.cargo.as_ref().map(|cargo| {
                let room = cargo
                    .signal(&self.shared.item_table)
                    .map_or(0, |s| 15 - i32::from(s));
                0.98 + room as f32 * 0.001
            }),
        };
        let rail = {
            let data = &self.shared.world.blocks;
            rails::step(&mut cart.motion, ride, data, &|pos| self.block(pos))
        };
        if let Some((_, state)) = rail {
            self.activate(id, &mut cart, state);
        }
        self.bump(id, &mut cart);

        let (min, max) = cart.bounds();
        let shrunk = (min.map(|v| v + 0.001), max.map(|v| v - 0.001));
        let feet = cart.motion.position[1];
        let touched = self.wade_box(shrunk.0, shrunk.1, feet, &mut cart.motion.velocity);
        cart.wet = touched[0].height > 0.0;
        let burning = touched[1].height > 0.0;

        if cart.fuel > 0 {
            cart.fuel -= 1;
            cart.seen.changed |= cart.fuel == 0;
        }
        if cart.fuel == 0 {
            cart.motion.engine = [0.0; 2];
        }

        let position = cart.motion.position;
        let yaw = cart.motion.yaw;
        let riders = cart.riders.clone();
        let (sort, pace, fall) = (cart.sort, cart.pace(), cart.motion.landed);
        let crashed = cart.motion.hit_wall && pace >= f64::from(0.01_f32);
        let mut boom = None;
        if sort == Sort::Tnt {
            if cart.fuse > 0 {
                cart.fuse -= 1;
            } else if cart.fuse == 0 || crashed {
                boom = Some(pace);
            }
            if fall >= 3.0 {
                boom = Some((fall / 10.0).powi(2));
            }
        }
        if burning {
            cart.shake();
            cart.damage += 40.0;
        }
        let broken = cart.damage > 40.0;
        self.carts.insert(id, cart);

        for rider in riders {
            let seat = match rider {
                Rider::Player(_) => SEAT - PLAYER_SEAT,
                Rider::Mob(_) => SEAT,
            };
            self.carry(rider, [position[0], position[1] + seat, position[2]], yaw);
        }
        if let Some(pace) = boom {
            self.explode_cart(id, pace, service);
            return;
        }
        if broken && burning {
            self.break_cart(id, true);
        }
        if sort == Sort::Hopper {
            self.suck(id, service);
        }
        self.press_detectors(id, service);
        self.sync_cart(id);
    }

    /// Активирующая рельса под вагонеткой.
    fn activate(&mut self, id: i32, cart: &mut Cart, rail: StateId) {
        let data = &self.shared.world.blocks;
        if data.reg.name(rail) != "minecraft:activator_rail" {
            return;
        }
        let lit = data.reg.property(rail, "powered") == Some("true");
        match cart.sort {
            Sort::Rideable if lit => {
                self.eject(cart);
                if cart.hurt_time == 0 {
                    cart.shake();
                    cart.damage = 50.0;
                }
            }
            Sort::Hopper => cart.enabled = !lit,
            Sort::Tnt if lit && cart.fuse < 0 && self.shared.rules.on(Rule::TntExplodes) => {
                cart.fuse = FUSE;
                self.send_to_all(&cart.seen.watchers, &play::entity_event(id, PRIMED));
                let at = cart.motion.position;
                self.sound_at(at, "minecraft:entity.tnt.primed", 1.0, 1.0, None);
            }
            _ => {}
        }
    }

    /// Толчки с соседями и посадка забредших (`pushAndPickupEntities` и толчки самих существ).
    fn bump(&mut self, id: i32, cart: &mut Cart) {
        let (min, max) = cart.bounds();
        let wide = (
            [min[0] - 0.2, min[1], min[2] - 0.2],
            [max[0] + 0.2, max[1], max[2] + 0.2],
        );
        let picks = cart.sort == Sort::Rideable && cart.pace() >= 0.01;
        let shared = self.shared;

        // существа и игроки, зашедшие в вагонетку, отталкивают ее
        let half = f64::from(0.1_f32) * 0.5;
        for (&player, other) in &self.players {
            if other.game_mode == SPECTATOR
                || !other.vitals.alive()
                || cart.riders.contains(&Rider::Player(player))
            {
                continue;
            }
            let (width, height) = other.size();
            let [x, y, z] = other.position;
            let body = (
                [x - width / 2.0, y, z - width / 2.0],
                [x + width / 2.0, y + height, z + width / 2.0],
            );
            if overlaps(min, max, body)
                && let Some((x, z)) = apart(cart.motion.position, other.position, true)
            {
                cart.shove(-x * half, -z * half);
            }
        }
        let near = self
            .mobs
            .around(wide.0.map(|v| v - 3.0), wide.1.map(|v| v + 3.0));
        for entity in near {
            let Some(mob) = self.mobs.get_mut(&entity) else {
                continue;
            };
            if !mob.alive() || mob.riding.is_some() {
                continue;
            }
            let kind = shared.kinds.get(mob.kind);
            let (low, high) = mob.bounds(kind);
            let at = mob.position();
            if overlaps(min, max, (low, high))
                && let Some((x, z)) = apart(cart.motion.position, at, true)
            {
                cart.shove(-x * half, -z * half);
                mob.shove(x * half / 4.0, z * half / 4.0);
            }
            if !picks || !overlaps(wide.0, wide.1, (low, high)) {
                continue;
            }
            let golem = kind.name == "minecraft:iron_golem";
            if !golem && cart.riders.is_empty() && mob.boarding == 0 {
                mob.riding = Some(id);
                cart.mount(Rider::Mob(entity));
            } else if let Some((x, z)) = apart(at, cart.motion.position, false) {
                let push = f64::from(0.05_f32);
                mob.shove(-x * push, -z * push);
                if cart.riders.is_empty() {
                    cart.shove(x * push, z * push);
                }
            }
        }
        for other in self.carts.around(
            wide.0.map(|v| v - rails::WIDTH),
            wide.1.map(|v| v + rails::WIDTH),
        ) {
            let touches = self.carts.get(&other).is_some_and(|c| {
                let body = c.bounds();
                overlaps(wide.0, wide.1, body)
            });
            if !touches {
                continue;
            }
            if let Some(mut second) = self.carts.remove(&other) {
                collide_carts(&mut second, cart);
                self.carts.insert(other, second);
            }
        }
    }

    /// Сенсорные рельсы под вагонеткой нажимаются.
    fn press_detectors(&mut self, id: i32, service: &ChunkService) {
        let Some(cart) = self.carts.get(&id) else {
            return;
        };
        let (min, max) = cart.bounds();
        let data = &self.shared.world.blocks;
        let low = min.map(|v| v.floor() as i32);
        let high = max.map(|v| v.floor() as i32);
        let mut pressed = Vec::new();
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let pos = (x, y, z);
                    if !self.detectors.contains_key(&pos)
                        && data.reg.name(self.block(pos)) == "minecraft:detector_rail"
                        && overlaps(min, max, detector_box(pos))
                    {
                        pressed.push(pos);
                    }
                }
            }
        }
        for pos in pressed {
            self.detectors.insert(pos, self.game_time + DETECT);
            self.set_detector(pos, true, service);
        }
    }

    /// Нажатые сенсорные рельсы раз в секунду проверяют, осталась ли вагонетка.
    fn check_detectors(&mut self, service: &ChunkService) {
        let now = self.game_time;
        let due: Vec<Pos> = self
            .detectors
            .iter()
            .filter(|&(_, &at)| at <= now)
            .map(|(&pos, _)| pos)
            .collect();
        for pos in due {
            if !ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            let area = detector_box(pos);
            let held = self
                .carts
                .around(area.0.map(|v| v - 1.0), area.1.map(|v| v + 1.0))
                .into_iter()
                .any(|id| {
                    self.carts.get(&id).is_some_and(|c| {
                        let (min, max) = c.bounds();
                        overlaps(min, max, area)
                    })
                });
            if held {
                self.detectors.insert(pos, now + DETECT);
            } else {
                self.detectors.remove(&pos);
                self.set_detector(pos, false, service);
            }
        }
    }

    fn set_detector(&mut self, pos: Pos, pressed: bool, service: &ChunkService) {
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::detect(&shared.world.blocks, view, pos, pressed, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// `suckInItems` вагонетки с воронкой: сначала из хранилища над ней, потом с пола.
    fn suck(&mut self, id: i32, service: &ChunkService) {
        let Some(cart) = self.carts.get(&id) else {
            return;
        };
        if !cart.enabled {
            return;
        }
        let [x, y, z] = cart.motion.position;
        let above = (x.floor() as i32, (y + 1.5).floor() as i32, z.floor() as i32);
        let (min, max) = cart.bounds();
        // вещи в чаше и над ней, да те, что касаются бортов
        let bowl = (
            [x - 0.5, y + 11.0 / 16.0, z - 0.5],
            [x + 0.5, y + 1.5, z + 0.5],
        );
        let sides = (
            [min[0] - 0.25, min[1], min[2] - 0.25],
            [max[0] + 0.25, max[1], max[2] + 0.25],
        );
        self.fill_cargo(id, above, &[bowl, sides], service);
    }

    pub(super) fn sync_cart(&mut self, id: i32) {
        let shared = self.shared;
        let Some(cart) = self.carts.get_mut(&id) else {
            return;
        };
        let Ok(kind) = shared.registries.id("entity_type", &cart.name) else {
            return;
        };
        let data = cart.data();
        let look = Look {
            id,
            uuid: cart.uuid,
            kind,
            position: cart.motion.position,
            velocity: cart.motion.velocity,
            yaw: cart.motion.yaw,
            on_ground: cart.motion.on_ground,
            range: RANGE,
            data: &data,
            riders: &cart.riders,
            driver: None,
        };
        show(
            &self.players,
            &self.mobs,
            shared.config.view_distance.max(2),
            |player, chunk| player.tracker.has_sent(chunk),
            &look,
            &mut cart.seen,
        );
    }

    /// Вагонетка уходит на диск вместе с чанком.
    pub(super) fn unload_cart(&mut self, entity: i32) {
        let Some(cart) = self.carts.remove(&entity) else {
            return;
        };
        self.leave_vehicle(entity, &cart.riders, &cart.seen.watchers);
    }

    pub(super) fn forget_carts(&mut self, viewer: u64) {
        for (_, cart) in self.carts.iter_mut() {
            cart.seen.forget(viewer);
            let gone = Rider::Player(viewer);
            if cart.riders.contains(&gone) {
                cart.riders.retain(|&r| r != gone);
                cart.seen.changed = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use column_worldgen::data::DataDir;

    use super::*;
    use crate::items::Stack;
    use crate::registries::Registries;

    /// Топливо, фитиль, груз и чужие поля переживают запись и чтение.
    #[test]
    fn records_read_back_as_written() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        for name in ["furnace_minecart", "tnt_minecart", "hopper_minecart"] {
            let name = format!("minecraft:{name}");
            let sort = Sort::of(&name).unwrap();
            let mut cart = Cart::new(7, name, sort, [1.5, 63.0625, -4.5], &items);
            cart.record = vec![("CustomName".into(), Tag::String("Cart".into()))];
            cart.fuel = 3600;
            cart.fuse = 12;
            cart.enabled = false;
            cart.motion.flipped = true;
            let diamond = Stack::new(items.id("minecraft:diamond").unwrap(), 3);
            if let Some(cargo) = &mut cart.cargo {
                cargo.items[4] = Some(diamond.clone());
            }
            let record = cart.save(&items, Vec::new());
            let again = Cart::load(&record, &items).unwrap();
            assert_eq!(again.save(&items, Vec::new()), record);
            assert!(again.motion.flipped);
            match again.sort {
                Sort::Furnace => assert_eq!(again.fuel, 3600),
                Sort::Tnt => assert_eq!(again.fuse, 12),
                _ => {
                    assert!(!again.enabled);
                    assert_eq!(again.cargo.unwrap().items[4], Some(diamond));
                }
            }
        }
    }
}
