//! Лодки и плоты (`AbstractBoat`): спуск на воду, посадка, ход, поломка и сохранение.

use std::ops::Range;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::fluid::Fluid;
use column_worldgen::nbt::Tag;

use super::actions::eye_position;
use super::cargo::Cargo;
use super::drops::friction_of;
use super::grid::Placed;
use super::stored::Common;
use super::survival::{ADVENTURE, SPECTATOR};
use super::vehicles::{
    Look, Rider, Seen, keep_passengers, mob_riders, show, take_passengers, with_record,
};
use super::{Game, chunk_of, ticking};
use crate::items::{Items, Stack};
use crate::placement::{Pos, ray};
use crate::rules::Rule;

const WIDTH: f64 = 1.375;
const HEIGHT: f64 = 0.5625;
const GRAVITY: f64 = 0.04;
/// Размеры игрока в позах, в которых его можно высадить: стоя, присев и лежа на воде.
const POSES: [f64; 3] = [1.8, 1.5, 0.6];
const PLAYER_WIDTH: f64 = 0.6;
/// Столько тиков под водой лодка держит седоков.
const DROWNING: u32 = 60;

/// Что под лодкой (`AbstractBoat.Status`).
#[derive(Clone, Copy, PartialEq)]
enum Status {
    InWater,
    UnderWater,
    UnderFlowing,
    OnLand,
    InAir,
}

pub(super) struct Boat {
    uuid: u128,
    /// Вид сущности, он же предмет: `minecraft:oak_boat`.
    pub(super) kind: String,
    position: [f64; 3],
    velocity: [f64; 3],
    yaw: f32,
    on_ground: bool,
    damage: f32,
    hurt_time: i32,
    hurt_dir: i32,
    /// Первый правит.
    riders: Vec<Rider>,
    paddles: (bool, bool),
    status: Status,
    water: f64,
    friction: f32,
    /// Вертикальная скорость прошлого шага.
    fell: f64,
    under: u32,
    pub(super) cargo: Option<Cargo>,
    pub(super) record: Vec<(String, Tag)>,
    seen: Seen,
}

impl Placed for Boat {
    fn position(&self) -> [f64; 3] {
        self.position
    }
}

/// Лодка или плот, с сундуком и без.
pub(super) fn is_boat(name: &str) -> bool {
    name.ends_with("_boat") || name.ends_with("_raft")
}

impl Boat {
    fn new(uuid: u128, kind: String, position: [f64; 3], yaw: f32, items: &Items) -> Self {
        let cargo = kind.contains("chest").then(|| Cargo::load(items, None, 27));
        Self {
            cargo,
            uuid,
            kind,
            position,
            velocity: [0.0; 3],
            yaw,
            on_ground: false,
            damage: 0.0,
            hurt_time: 0,
            hurt_dir: 1,
            riders: Vec::new(),
            paddles: (false, false),
            status: Status::InAir,
            water: f64::MIN,
            friction: 0.0,
            fell: 0.0,
            under: 0,
            record: Vec::new(),
            seen: Seen::default(),
        }
    }

    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        boat_box(self.position)
    }

    fn chest(&self) -> bool {
        self.kind.contains("chest")
    }

    /// Мест двое, в лодке с сундуком одно.
    fn seats(&self) -> usize {
        if self.chest() { 1 } else { 2 }
    }

    /// Правит тот, кто сел первым, если это игрок.
    pub(super) fn velocity(&self) -> [f64; 3] {
        self.velocity
    }

    /// Убирает седока, не трогая его самого.
    pub(super) fn empty_seat(&mut self, rider: Rider) {
        self.riders.retain(|&r| r != rider);
        self.paddles = (false, false);
        self.seen.changed = true;
    }

    fn driver(&self) -> Option<u64> {
        match self.riders.first() {
            Some(&Rider::Player(id)) => Some(id),
            _ => None,
        }
    }

    pub(super) fn mob_riders(&self) -> impl Iterator<Item = i32> {
        mob_riders(&self.riders)
    }

    /// Где сидит седок с этим номером (`getPassengerAttachmentPoint`); животное сидит чуть
    /// впереди своего места.
    fn seat(&self, index: usize, animal: bool) -> [f64; 3] {
        let shift = if animal && self.riders.len() > 1 {
            0.2
        } else {
            0.0
        };
        let offset: f64 = match (self.riders.len(), index) {
            (0 | 1, _) if self.chest() => 0.15,
            (0 | 1, _) => 0.0,
            (_, 0) => 0.2,
            _ => -0.6,
        };
        let height = if self.kind.ends_with("raft") {
            HEIGHT * 0.888_888_9
        } else {
            HEIGHT / 3.0
        };
        let offset = offset + shift;
        let angle = f64::from(-self.yaw).to_radians();
        [
            self.position[0] + offset * angle.sin(),
            self.position[1] + height,
            self.position[2] + offset * angle.cos(),
        ]
    }

    /// Запись лодки; `aboard` это записи сидящих в ней существ.
    pub(super) fn save(&self, items: &Items, aboard: Vec<Tag>) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: self.on_ground,
        };
        let mut record = self.record.clone();
        if let Some(cargo) = &self.cargo {
            cargo.save(items, &mut record);
        }
        let tag = common.write(&self.kind, Vec::new());
        with_record(tag, self.yaw, &record, aboard)
    }

    /// Забирает из записи пассажиров: кого сервер знает, тех он посадит сам.
    pub(super) fn take_passengers(&mut self) -> Vec<Tag> {
        take_passengers(&mut self.record)
    }

    /// Возвращает в запись пассажира, которого посадить не вышло.
    pub(super) fn keep_passengers(&mut self, left: Vec<Tag>) {
        keep_passengers(&mut self.record, left);
    }

    pub(super) fn mount(&mut self, rider: Rider) {
        self.riders.push(rider);
        self.seen.changed = true;
    }

    pub(super) fn load(record: &Tag, items: &Items) -> Option<Self> {
        let common = Common::read(record)?;
        let kind = record.get("id").and_then(Tag::as_str)?;
        if !is_boat(kind) {
            return None;
        }
        let yaw = match record.get("Rotation").and_then(Tag::as_list) {
            Some([Tag::Float(yaw), _]) if yaw.is_finite() => *yaw,
            _ => 0.0,
        };
        let mut boat = Self::new(common.uuid, kind.to_string(), common.position, yaw, items);
        boat.velocity = common.velocity;
        boat.on_ground = common.on_ground;
        let mut own = Vec::new();
        if boat.cargo.is_some() {
            boat.cargo = Some(Cargo::load(items, Some(record), 27));
            own.extend(Cargo::OWN);
        }
        boat.record = Common::foreign(record, &own);
        Some(boat)
    }

    fn data(&self) -> [EntityData; 5] {
        [
            EntityData::HurtTime(self.hurt_time),
            EntityData::HurtDir(self.hurt_dir),
            EntityData::Damage(self.damage),
            EntityData::Paddle(0, self.paddles.0),
            EntityData::Paddle(1, self.paddles.1),
        ]
    }
}

fn boat_box(position: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let [x, y, z] = position;
    let half = WIDTH / 2.0;
    ([x - half, y, z - half], [x + half, y + HEIGHT, z + half])
}

/// Клетки коробки: от пола нижнего края до потолка верхнего, не включая его.
fn span(low: f64, high: f64) -> Range<i32> {
    low.floor() as i32..high.ceil() as i32
}

/// Сдвиг в сторону от лодки, на котором высаживают (`getCollisionHorizontalEscapeVector`).
fn aside(yaw: f32) -> (f64, f64) {
    let distance = (WIDTH * f64::from(std::f32::consts::SQRT_2) + PLAYER_WIDTH + 1.0e-5) / 2.0;
    let angle = f64::from(yaw).to_radians();
    let (sin, cos) = (-angle.sin(), angle.cos());
    let longest = sin.abs().max(cos.abs());
    (sin * distance / longest, cos * distance / longest)
}

impl Game<'_> {
    /// Высота воды в клетке (`FluidState.getHeight`), если это вода.
    fn water_height(&self, pos: Pos) -> Option<(f32, Fluid)> {
        let data = &self.shared.world.blocks;
        let water = |pos| Fluid::of(data, self.block(pos)).filter(|f| !f.lava);
        let fluid = water(pos)?;
        let height = if water((pos.0, pos.1 + 1, pos.2)).is_some() {
            1.0
        } else {
            f32::from(fluid.amount) / 9.0
        };
        Some((height, fluid))
    }

    /// `AbstractBoat.getStatus`.
    fn afloat(&self, boat: &mut Boat) -> Status {
        let (low, high) = boat.bounds();
        // под водой
        let top = high[1] + 0.001;
        let mut under = false;
        for x in span(low[0], high[0]) {
            for y in span(high[1], top) {
                for z in span(low[2], high[2]) {
                    if let Some((height, fluid)) = self.water_height((x, y, z))
                        && top < f64::from(y) + f64::from(height)
                    {
                        if !fluid.source {
                            boat.water = high[1];
                            return Status::UnderFlowing;
                        }
                        under = true;
                    }
                }
            }
        }
        if under {
            boat.water = high[1];
            return Status::UnderWater;
        }
        boat.water = f64::MIN;
        let mut wet = false;
        for x in span(low[0], high[0]) {
            for y in span(low[1], low[1] + 0.001) {
                for z in span(low[2], high[2]) {
                    if let Some((height, _)) = self.water_height((x, y, z)) {
                        let height = f64::from(y) + f64::from(height);
                        boat.water = boat.water.max(height);
                        wet |= low[1] < height;
                    }
                }
            }
        }
        if wet {
            return Status::InWater;
        }
        let friction = self.ground_friction(low, high);
        if friction > 0.0 {
            boat.friction = friction;
            Status::OnLand
        } else {
            Status::InAir
        }
    }

    /// `getGroundFriction`: среднее трение блоков под днищем и вокруг него.
    fn ground_friction(&self, low: [f64; 3], high: [f64; 3]) -> f32 {
        let data = &self.shared.world.blocks;
        let sole = ([low[0], low[1] - 0.001, low[2]], [high[0], low[1], high[2]]);
        let around =
            |a: usize| span(sole.0[a], sole.1[a]).start - 1..span(sole.0[a], sole.1[a]).end + 1;
        let (xs, ys, zs) = (around(0), around(1), around(2));
        let mut total = 0.0;
        let mut count = 0;
        for x in xs.clone() {
            for z in zs.clone() {
                let edges = i32::from(x == xs.start || x == xs.end - 1)
                    + i32::from(z == zs.start || z == zs.end - 1);
                if edges == 2 {
                    continue;
                }
                for y in ys.clone() {
                    if edges > 0 && (y == ys.start || y == ys.end - 1) {
                        continue;
                    }
                    let state = self.block((x, y, z));
                    let name = data.reg.name(state);
                    if name == "minecraft:lily_pad" {
                        continue;
                    }
                    let corner = [x, y, z].map(f64::from);
                    let touches = data.collision.boxes(state, (x, y, z)).iter().any(|b| {
                        (0..3).all(|a| {
                            sole.0[a] < b[a + 3] + corner[a] && sole.1[a] > b[a] + corner[a]
                        })
                    });
                    if touches {
                        total += friction_of(name);
                        count += 1;
                    }
                }
            }
        }
        if count == 0 {
            0.0
        } else {
            total / count as f32
        }
    }

    /// `getWaterLevelAbove`: где поверхность воды над лодкой.
    fn water_surface(&self, boat: &Boat) -> f64 {
        let (low, high) = boat.bounds();
        let rows = span(high[1], high[1] - boat.fell);
        let end = rows.end;
        'rows: for y in rows {
            let mut filled = 0.0_f32;
            for x in span(low[0], high[0]) {
                for z in span(low[2], high[2]) {
                    if let Some((height, _)) = self.water_height((x, y, z)) {
                        filled = filled.max(height);
                    }
                    if filled >= 1.0 {
                        continue 'rows;
                    }
                }
            }
            return f64::from(y) + f64::from(filled);
        }
        f64::from(end + 1)
    }

    /// Ход лодки без игрока на веслах (`floatBoat` и шаг).
    fn float_boat(&mut self, boat: &mut Boat, old: Status) {
        let dry = matches!(boat.status, Status::InAir | Status::OnLand);
        if old == Status::InAir && !dry {
            // упавшая в воду садится на ее поверхность
            boat.water = boat.position[1] + HEIGHT;
            let target = self.water_surface(boat) - HEIGHT + 0.101;
            let (low, high) = boat_box([boat.position[0], target, boat.position[2]]);
            if !self.stuck(low, high) {
                boat.position[1] = target;
                boat.velocity[1] = 0.0;
                boat.fell = 0.0;
            }
            boat.status = Status::InWater;
        } else {
            let mut fall = -GRAVITY;
            let mut buoyancy = 0.0;
            let keep = match boat.status {
                Status::InWater => {
                    buoyancy = (boat.water - boat.position[1]) / HEIGHT;
                    0.9
                }
                Status::UnderFlowing => {
                    fall = -7.0e-4;
                    0.9
                }
                Status::UnderWater => {
                    buoyancy = f64::from(0.01_f32);
                    0.45
                }
                Status::InAir => 0.9,
                Status::OnLand => boat.friction,
            };
            let keep = f64::from(keep);
            let [x, y, z] = boat.velocity;
            boat.velocity = [x * keep, y + fall, z * keep];
            if buoyancy > 0.0 {
                boat.velocity[1] = (boat.velocity[1] + buoyancy * (GRAVITY / 0.65)) * 0.75;
            }
        }
        let (low, high) = boat.bounds();
        let moved = self.collide(low, high, boat.velocity);
        boat.fell = boat.velocity[1];
        boat.on_ground = boat.velocity[1] < 0.0 && moved[1] > boat.velocity[1];
        for axis in 0..3 {
            if moved[axis] != boat.velocity[axis] {
                boat.velocity[axis] = 0.0;
            }
            boat.position[axis] += moved[axis];
        }
    }

    pub(super) fn tick_boats(&mut self) {
        if self.boats.is_empty() {
            return;
        }
        let ids: Vec<i32> = self.boats.keys().copied().collect();
        for id in ids {
            let Some(mut boat) = self.boats.remove(&id) else {
                continue;
            };
            // умершие и пропавшие больше не сидят
            let gone: Vec<Rider> = boat
                .riders
                .iter()
                .copied()
                .filter(|&rider| match rider {
                    Rider::Player(p) => !self
                        .players
                        .get(&p)
                        .is_some_and(|p| p.vitals.alive() && p.game_mode != SPECTATOR),
                    Rider::Mob(m) => !self.mobs.get(&m).is_some_and(|m| m.alive()),
                })
                .collect();
            for rider in gone {
                self.unseat_from(&mut boat, rider);
            }
            if boat.hurt_time > 0 {
                boat.hurt_time -= 1;
                boat.seen.changed = true;
            }
            if boat.damage > 0.0 {
                boat.damage = (boat.damage - 1.0).max(0.0);
                boat.seen.changed = true;
            }
            // в неготовом чанке лодка стоит: вокруг нее ничего не видно
            if self.running && ticking(&self.slots, chunk_of(boat.position)) {
                let old = boat.status;
                boat.status = self.afloat(&mut boat);
                if matches!(boat.status, Status::UnderWater | Status::UnderFlowing) {
                    boat.under += 1;
                } else {
                    boat.under = 0;
                }
                if boat.under >= DROWNING {
                    for rider in boat.riders.clone() {
                        self.unseat_from(&mut boat, rider);
                    }
                }
                // с игроком на веслах ход считает его клиент
                if boat.driver().is_none() {
                    boat.paddles = (false, false);
                    self.float_boat(&mut boat, old);
                    self.take_aboard(id, &mut boat);
                }
            }
            let yaw = boat.yaw;
            let seats = self.seats_of(&boat);
            self.boats.insert(id, boat);
            for (rider, seat) in seats {
                self.carry(rider, seat, yaw);
            }
            self.sync_boat(id);
        }
    }

    /// Лодка без игрока на веслах подбирает тех, кто в нее забрел и уже нее.
    fn take_aboard(&mut self, id: i32, boat: &mut Boat) {
        if boat.riders.len() >= boat.seats() {
            return;
        }
        let (low, high) = boat.bounds();
        let low = [low[0] - 0.2, low[1] + 0.01, low[2] - 0.2];
        let high = [high[0] + 0.2, high[1] - 0.01, high[2] + 0.2];
        let shared = self.shared;
        let refused = shared
            .registries
            .tag("entity_type", "minecraft:cannot_be_pushed_onto_boats");
        // ближние клетки с запасом на ширину самого существа
        let near = self
            .mobs
            .around(low.map(|v| v - WIDTH), high.map(|v| v + WIDTH));
        for entity in near {
            let Some(mob) = self.mobs.get_mut(&entity) else {
                continue;
            };
            if !mob.alive() || mob.riding.is_some() || mob.boarding > 0 {
                continue;
            }
            let kind = shared.kinds.get(mob.kind);
            if mob.dimensions(kind).0 >= WIDTH || refused.is_some_and(|l| l.contains(&kind.id)) {
                continue;
            }
            let (min, max) = mob.bounds(kind);
            if !(0..3).all(|a| min[a] < high[a] && max[a] > low[a]) {
                continue;
            }
            mob.riding = Some(id);
            boat.mount(Rider::Mob(entity));
            if boat.riders.len() >= boat.seats() {
                break;
            }
        }
    }

    /// Места всех сидящих.
    fn seats_of(&self, boat: &Boat) -> Vec<(Rider, [f64; 3])> {
        let riders = boat.riders.iter().enumerate();
        riders
            .map(|(i, &rider)| {
                let animal = match rider {
                    Rider::Mob(m) => self
                        .mobs
                        .get(&m)
                        .is_some_and(|m| !self.shared.kinds.get(m.kind).monster),
                    Rider::Player(_) => false,
                };
                (rider, boat.seat(i, animal))
            })
            .collect()
    }

    /// `BoatItem.use`: лодка ставится туда, куда смотрят. `true`, если в ячейке лодка.
    pub(super) fn launch_boat(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(item) = player.inventory[slot].as_ref().map(|s| s.item) else {
            return false;
        };
        let name = self.shared.item_table.name(item).to_string();
        if !is_boat(&name) {
            return false;
        }
        if player.game_mode == SPECTATOR || player.riding.is_some() {
            return true;
        }
        let eyes = eye_position(player);
        let (yaw, pitch) = player.rotation;
        let look = ray::view_vector(yaw, pitch);
        let reach = if player.creative() { 5.0 } else { 4.5 };
        let end: [f64; 3] = std::array::from_fn(|a| eyes[a] + look[a] * reach);
        let data = &self.shared.world.blocks;
        let Some(point) = ray::sight(data, |pos| self.block(pos), eyes, end) else {
            return true;
        };
        let (low, high) = boat_box(point);
        if self.stuck(low, high) {
            return true;
        }
        self.launch_boat_at(name, point, yaw);
        self.used_slot(id, slot);
        self.consume(id, slot);
        true
    }

    /// Ставит лодку этим предметом в точку.
    pub(super) fn launch_boat_at(&mut self, name: String, point: [f64; 3], yaw: f32) {
        let uuid = self.new_uuid();
        let entity = self.shared.entity_id();
        let boat = Boat::new(uuid, name, point, yaw, &self.shared.item_table);
        self.boats.insert(entity, boat);
        self.sync_boat(entity);
    }

    /// Правый щелчок: садится, если есть место. `false`, если это не лодка.
    pub(super) fn board(&mut self, id: u64, entity: i32) -> bool {
        if self.boats.get(&entity).is_none() {
            return false;
        }
        let Some(player) = self.players.get(&id) else {
            return true;
        };
        let at = player.position;
        if player.game_mode == SPECTATOR || player.teleport.is_some() || !player.vitals.alive() {
            return true;
        }
        let (sneaking, riding) = (player.sneaking, player.riding.is_some());
        let Some(boat) = self.boats.get_mut(&entity) else {
            return true;
        };
        let far: f64 = (0..3).map(|a| (boat.position[a] - at[a]).powi(2)).sum();
        if far > 36.0 {
            return true;
        }
        let full = boat.riders.len() >= boat.seats();
        // сундук в лодке открывают присев или когда сесть уже некуда
        if boat.cargo.is_some() && (sneaking || full) {
            self.open_cargo(id, entity);
            return true;
        }
        if sneaking || riding || full || boat.under >= DROWNING {
            return true;
        }
        boat.mount(Rider::Player(id));
        let seat = boat.seat(boat.riders.len() - 1, false);
        let yaw = boat.yaw;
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
        self.sync_boat(entity);
        true
    }

    /// Убирает седока из лодки, взятой из списка.
    fn unseat_from(&mut self, boat: &mut Boat, rider: Rider) {
        boat.riders.retain(|&r| r != rider);
        boat.paddles = (false, false);
        boat.seen.changed = true;
        let yaw = match rider {
            Rider::Mob(entity) => self.mobs.get(&entity).map_or(boat.yaw, |m| m.yaw()),
            Rider::Player(_) => boat.yaw,
        };
        let landing = self.landing(boat.position, yaw);
        self.put_ashore(rider, landing);
    }

    /// Ссаживает без переноса: перед телепортом, смертью и уходом.
    pub(super) fn unseat(&mut self, id: u64) -> Option<i32> {
        let entity = self.players.get_mut(&id).and_then(|p| p.riding.take())?;
        let gone = Rider::Player(id);
        if let Some(cart) = self.carts.get_mut(&entity) {
            cart.riders.retain(|&r| r != gone);
            cart.seen.changed = true;
            self.sync_cart(entity);
            return Some(entity);
        }
        let boat = self.boats.get_mut(&entity)?;
        boat.riders.retain(|&r| r != gone);
        boat.paddles = (false, false);
        boat.seen.changed = true;
        self.sync_boat(entity);
        Some(entity)
    }

    /// Присед ссаживает (`Player.wantsToStopRiding`) на сушу рядом с бортом.
    pub(super) fn dismount(&mut self, id: u64) {
        if let Some(entity) = self.players.get(&id).and_then(|p| p.riding)
            && self.dismount_mob(id, entity)
        {
            return;
        }
        let Some(entity) = self.unseat(id) else {
            return;
        };
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let look = player.rotation;
        let landing = if let Some(cart) = self.carts.get(&entity) {
            self.cart_landing(cart)
        } else if let Some(boat) = self.boats.get(&entity) {
            self.landing(boat.position, look.0)
        } else {
            return;
        };
        self.teleport(id, landing, look);
    }

    /// `getDismountLocationForPassenger`.
    fn landing(&self, boat: [f64; 3], yaw: f32) -> [f64; 3] {
        let roof = [boat[0], boat[1] + HEIGHT, boat[2]];
        let (dx, dz) = aside(yaw);
        let (x, z) = (boat[0] + dx, boat[2] + dz);
        let cell = (x.floor() as i32, roof[1].floor() as i32, z.floor() as i32);
        let below = (cell.0, cell.1 - 1, cell.2);
        if self.water_height(below).is_some() {
            return roof;
        }
        let floors: Vec<f64> = [cell, below]
            .into_iter()
            .filter_map(|at| Some(f64::from(at.1) + self.floor_of(at)?))
            .collect();
        let half = PLAYER_WIDTH / 2.0;
        for height in POSES {
            for &y in &floors {
                if !self.stuck([x - half, y, z - half], [x + half, y + height, z + half]) {
                    return [x, y, z];
                }
            }
        }
        roof
    }

    /// Ход от правящего игрока (`handleMoveVehicle`).
    pub(super) fn steer(&mut self, id: u64, position: [f64; 3], yaw: f32, on_ground: bool) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(entity) = player.riding.filter(|_| player.teleport.is_none()) else {
            return;
        };
        if self.steer_mob(id, entity, position, yaw, on_ground) {
            return;
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(boat) = self.boats.get(&entity) else {
            return;
        };
        if boat.driver() != Some(id) || !position.iter().all(|v| v.is_finite()) || !yaw.is_finite()
        {
            return;
        }
        let far: f64 = (0..3)
            .map(|a| (position[a] - boat.position[a]).powi(2))
            .sum();
        let was = boat.bounds();
        let will = boat_box(position);
        if far > 100.0 || self.stuck(will.0, will.1) && !self.stuck(was.0, was.1) {
            player
                .out
                .packet(play::move_vehicle(boat.position, boat.yaw, 0.0));
            return;
        }
        // место в сетке меняется только переносом
        let Some(mut boat) = self.boats.remove(&entity) else {
            return;
        };
        boat.velocity = std::array::from_fn(|a| position[a] - boat.position[a]);
        boat.position = position;
        boat.yaw = yaw;
        boat.on_ground = on_ground;
        let seats = self.seats_of(&boat);
        self.boats.insert(entity, boat);
        for (rider, seat) in seats {
            self.carry(rider, seat, yaw);
        }
        self.sync_boat(entity);
    }

    /// Весла правящего видны остальным.
    pub(super) fn paddle(&mut self, id: u64, left: bool, right: bool) {
        let Some(entity) = self.players.get(&id).and_then(|p| p.riding) else {
            return;
        };
        if let Some(boat) = self.boats.get_mut(&entity)
            && boat.driver() == Some(id)
            && boat.paddles != (left, right)
        {
            boat.paddles = (left, right);
            boat.seen.changed = true;
        }
    }

    /// Удар (`VehicleEntity.hurtServer`). `false`, если это не лодка.
    pub(super) fn hit_boat(&mut self, id: u64, entity: i32) -> bool {
        if self.boats.get(&entity).is_none() {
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
        let Some(boat) = self.boats.get_mut(&entity) else {
            return true;
        };
        let far: f64 = (0..3).map(|a| (boat.position[a] - at[a]).powi(2)).sum();
        if far > 49.0 {
            return true;
        }
        boat.hurt_dir = -boat.hurt_dir;
        boat.hurt_time = 10;
        boat.damage += power * 10.0;
        boat.seen.changed = true;
        if creative || boat.damage > 40.0 {
            self.wreck(entity, !creative);
        } else {
            self.sync_boat(entity);
        }
        true
    }

    /// Взрыв бьет лодку как существо рядом; заслоны не учитываются.
    pub(super) fn blast_boats(&mut self, center: [f64; 3], radius: f64) {
        let low = center.map(|v| v - radius);
        let high = center.map(|v| v + radius);
        for entity in self.boats.around(low, high) {
            let Some(boat) = self.boats.get_mut(&entity) else {
                continue;
            };
            let square: f64 = (0..3).map(|a| (boat.position[a] - center[a]).powi(2)).sum();
            let near = 1.0 - square.sqrt() / radius;
            if near < 0.0 {
                continue;
            }
            boat.hurt_dir = -boat.hurt_dir;
            boat.hurt_time = 10;
            boat.damage += ((near * near + near) / 2.0 * 7.0 * radius + 1.0) as f32 * 10.0;
            boat.seen.changed = true;
            if boat.damage > 40.0 {
                self.wreck(entity, true);
            }
        }
    }

    /// Молния ломает лодку с одного удара: урон 5 дает 50 повреждений при пороге 40.
    pub(super) fn shock_boats(&mut self, low: [f64; 3], high: [f64; 3]) {
        let wide = (low.map(|v| v - WIDTH), high.map(|v| v + WIDTH));
        for entity in self.boats.around(wide.0, wide.1) {
            let hit = self.boats.get(&entity).is_some_and(|boat| {
                let (min, max) = boat.bounds();
                (0..3).all(|a| min[a] < high[a] && max[a] > low[a])
            });
            if hit {
                self.wreck(entity, true);
            }
        }
    }

    /// Убирает лодку без добычи, пассажиры сходят на берег.
    pub(super) fn discard_boat(&mut self, entity: i32) {
        let Some(boat) = self.boats.remove(&entity) else {
            return;
        };
        for &rider in &boat.riders {
            let landing = self.landing(boat.position, boat.yaw);
            self.put_ashore(rider, landing);
        }
        self.send_to_all(&boat.seen.watchers, &play::remove_entities(&[entity]));
    }

    /// Ломает лодку; груз сундука высыпается всегда, когда вещи вообще выпадают.
    fn wreck(&mut self, entity: i32, whole: bool) {
        let Some(boat) = self.boats.remove(&entity) else {
            return;
        };
        for &rider in &boat.riders {
            let landing = self.landing(boat.position, boat.yaw);
            self.put_ashore(rider, landing);
        }
        self.send_to_all(&boat.seen.watchers, &play::remove_entities(&[entity]));
        if !self.shared.rules.on(Rule::EntityDrops) {
            return;
        }
        if whole && let Ok(item) = self.shared.registries.id("item", &boat.kind) {
            self.drop_item(boat.position, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
        }
        if let Some(cargo) = boat.cargo {
            self.spill_cargo(boat.position, cargo);
        }
    }

    pub(super) fn sync_boat(&mut self, id: i32) {
        let shared = self.shared;
        let Some(boat) = self.boats.get_mut(&id) else {
            return;
        };
        let Ok(kind) = shared.registries.id("entity_type", &boat.kind) else {
            return;
        };
        let data = boat.data();
        let look = Look {
            id,
            uuid: boat.uuid,
            kind,
            position: boat.position,
            velocity: boat.velocity,
            yaw: boat.yaw,
            on_ground: boat.on_ground,
            range: 160.0,
            data: &data,
            riders: &boat.riders,
            driver: boat.driver(),
        };
        show(
            &self.players,
            &self.mobs,
            shared.config.view_distance.max(2),
            |player, chunk| player.tracker.has_sent(chunk),
            &look,
            &mut boat.seen,
        );
    }

    /// Лодка уходит на диск вместе с чанком.
    pub(super) fn unload_boat(&mut self, entity: i32) {
        let Some(boat) = self.boats.remove(&entity) else {
            return;
        };
        self.leave_vehicle(entity, &boat.riders, &boat.seen.watchers);
    }

    pub(super) fn forget_boats(&mut self, viewer: u64) {
        for (_, boat) in self.boats.iter_mut() {
            boat.seen.forget(viewer);
            let gone = Rider::Player(viewer);
            if boat.riders.contains(&gone) {
                boat.riders.retain(|&r| r != gone);
                boat.paddles = (false, false);
                boat.seen.changed = true;
            }
        }
        if let Some(player) = self.players.get_mut(&viewer) {
            player.riding = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use column_worldgen::data::DataDir;

    use super::*;
    use crate::registries::Registries;

    /// Записанное читается обратно, чужие поля записи не теряются и не двоятся.
    #[test]
    fn records_read_back_as_written() {
        let Some(data) = DataDir::vanilla() else {
            eprintln!("reference/vanilla-data не найден, тест пропущен");
            return;
        };
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let mut boat = Boat::new(
            7,
            "minecraft:oak_chest_boat".into(),
            [1.0, 63.5, -4.0],
            135.0,
            &items,
        );
        boat.record = vec![("CustomName".into(), Tag::String("Box".into()))];
        let diamond = Stack::new(items.id("minecraft:diamond").unwrap(), 3);
        boat.cargo.as_mut().unwrap().items[4] = Some(diamond.clone());
        let record = boat.save(&items, Vec::new());
        let again = Boat::load(&record, &items).unwrap();
        assert_eq!(again.save(&items, Vec::new()), record);
        assert_eq!(again.cargo.as_ref().unwrap().items[4], Some(diamond));
        assert_eq!(again.yaw, 135.0);
        assert_eq!(again.seats(), 1);
    }
}
