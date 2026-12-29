//! Предметы на земле: падение и столкновения (`ItemEntity.tick`), слияние стопок, подбор игроками и
//! то, что видят клиенты.

use std::collections::BTreeSet;

use column_protocol::clientbound::play::{self, EntityData};
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, flag};
use column_worldgen::fluid::Fluid;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{Destroyed, Spilled};

use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::containers::{Storage, add_to_inventory, read_items};
use super::grid::{Grid, Placed};
use super::holders::{Holder, SONG_STOPPED};
use super::stats::Kind;
use super::stored::Common;
use super::survival::SPECTATOR;
use super::{Game, chunk_of};
use crate::furnace::{Cooker, Furnace};
use crate::items::{Items, Stack};
use crate::loot::{Broken, Held};
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Половина ширины и высота предмета (`EntityType.ITEM`).
const HALF: f64 = 0.125;
const HEIGHT: f64 = 0.25;
const GRAVITY: f64 = 0.04;
/// Воздух и земля гасят скорость (`getAirDrag`).
const DRAG: f32 = 0.98;
/// Урон огнем, лавой и кактусом, который предмет переживает.
const HEALTH: i32 = 5;
/// Соседи по горизонтали в порядке `Direction.Plane.HORIZONTAL`.
const SIDES: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
/// Дальность, с которой клиент видит предмет (`clientTrackingRange`), в блоках.
const RANGE: f64 = 6.0 * 16.0;
/// Место рассылается раз в двадцать тиков (`updateInterval`).
const INTERVAL: i32 = 20;
/// Пауза перед подбором выпавшего из блока (`setDefaultPickUpDelay`).
const DROP_DELAY: i32 = 10;
/// Пауза перед подбором выброшенного игроком.
const THROWN_DELAY: i32 = 40;

pub(super) struct Dropped {
    uuid: u128,
    position: [f64; 3],
    velocity: [f64; 3],
    stack: Stack,
    age: i32,
    pickup_delay: i32,
    health: i32,
    on_ground: bool,
    /// Что разослано зрителям: место и количество.
    sent: ([f64; 3], i32),
    /// Скорость изменилась скачком, клиента пора поправить.
    jolted: bool,
    pub(super) watchers: BTreeSet<u64>,
}

/// `Block.getFriction`.
pub(super) fn friction_of(name: &str) -> f32 {
    match name {
        "minecraft:ice" | "minecraft:packed_ice" | "minecraft:frosted_ice" => 0.98,
        "minecraft:blue_ice" => 0.989,
        "minecraft:slime_block" => 0.8,
        _ => 0.6,
    }
}

impl Dropped {
    pub(super) fn position(&self) -> [f64; 3] {
        self.position
    }

    pub(super) fn item(&self) -> i32 {
        self.stack.item
    }

    pub(super) fn stack(&self) -> &Stack {
        &self.stack
    }

    /// Часть стопки забрали.
    pub(super) fn set_count(&mut self, count: i32) {
        self.stack.count = count;
    }

    pub(super) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        bounds(self.position)
    }

    /// Запись в файле сущностей (`ItemEntity.addAdditionalSaveData`).
    pub(super) fn save(&self, table: &Items) -> Tag {
        let common = Common {
            uuid: self.uuid,
            position: self.position,
            velocity: self.velocity,
            on_ground: self.on_ground,
        };
        common.write(
            "minecraft:item",
            vec![
                ("Health", Tag::Short(self.health as i16)),
                ("Age", Tag::Short(self.age as i16)),
                ("PickupDelay", Tag::Short(self.pickup_delay as i16)),
                ("Item", table.write_item(&self.stack)),
            ],
        )
    }

    /// Предмет из записи; `None`, если понять ее не выходит.
    pub(super) fn load(record: &Tag, table: &Items) -> Option<Self> {
        let common = Common::read(record)?;
        let (_, stack) = table.read(record.get("Item")?)?;
        let number = |name: &str| record.get(name).and_then(Tag::as_int);
        Some(Self {
            uuid: common.uuid,
            position: common.position,
            velocity: common.velocity,
            sent: (common.position, stack.count),
            stack,
            age: number("Age").unwrap_or(0),
            pickup_delay: number("PickupDelay").unwrap_or(0),
            health: number("Health").unwrap_or(HEALTH),
            on_ground: common.on_ground,
            jolted: false,
            watchers: BTreeSet::new(),
        })
    }

    /// Удар взрыва: урон и толчок. `false`, если предмет его не пережил.
    pub(super) fn blasted(&mut self, damage: f32, push: [f64; 3]) -> bool {
        self.health = (self.health as f32 - damage) as i32;
        for (speed, push) in self.velocity.iter_mut().zip(push) {
            *speed += push;
        }
        self.jolted = true;
        self.health > 0
    }
}

impl Placed for Dropped {
    fn position(&self) -> [f64; 3] {
        self.position
    }
}

/// Предметы на земле.
pub(super) type Drops = Grid<Dropped>;

/// Коробка предмета с левым нижним углом и правым верхним.
fn bounds(position: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let [x, y, z] = position;
    ([x - HALF, y, z - HALF], [x + HALF, y + HEIGHT, z + HALF])
}

/// `Entity.collide` без сущностей: коробка против форм блоков, которые отдает `block`.
pub(super) fn collide_blocks(
    data: &BlockData,
    block: &impl Fn((i32, i32, i32)) -> StateId,
    mut min: [f64; 3],
    mut max: [f64; 3],
    wanted: [f64; 3],
) -> [f64; 3] {
    let low: [i32; 3] = std::array::from_fn(|a| (min[a] + wanted[a].min(0.0)).floor() as i32);
    let high: [i32; 3] = std::array::from_fn(|a| (max[a] + wanted[a].max(0.0)).floor() as i32);
    let mut shapes = Vec::new();
    // клетка ниже: забор выступает над своей
    for y in low[1] - 1..=high[1] {
        for x in low[0]..=high[0] {
            for z in low[2]..=high[2] {
                let state = block((x, y, z));
                let corner = [x, y, z].map(f64::from);
                let boxes = data.collision.boxes(state, (x, y, z));
                shapes.extend(
                    boxes
                        .iter()
                        .map(|b| std::array::from_fn(|i| b[i] + corner[i % 3])),
                );
            }
        }
    }
    let order = if wanted[0].abs() < wanted[2].abs() {
        [1, 2, 0]
    } else {
        [1, 0, 2]
    };
    let mut done = [0.0; 3];
    for axis in order {
        let step = clip(axis, min, max, &shapes, wanted[axis]);
        done[axis] = step;
        min[axis] += step;
        max[axis] += step;
    }
    done
}

/// Насколько можно сдвинуть коробку вдоль оси, не входя в препятствия (`Shapes.collide`).
fn clip(axis: usize, min: [f64; 3], max: [f64; 3], shapes: &[[f64; 6]], mut step: f64) -> f64 {
    const EPSILON: f64 = 1.0e-7;
    for shape in shapes {
        let beside = (0..3).filter(|&o| o != axis);
        let overlaps = beside
            .into_iter()
            .all(|o| max[o] > shape[o] + EPSILON && min[o] < shape[o + 3] - EPSILON);
        if !overlaps {
            continue;
        }
        if step > 0.0 && shape[axis] >= max[axis] - EPSILON {
            step = step.min(shape[axis] - max[axis]);
        } else if step < 0.0 && shape[axis + 3] <= min[axis] + EPSILON {
            step = step.max(shape[axis + 3] - min[axis]);
        }
    }
    step
}

/// Клетки, которые задевает коробка.
fn cells(min: [f64; 3], max: [f64; 3]) -> impl Iterator<Item = Pos> {
    let low = min.map(|v| v.floor() as i32);
    let high = max.map(|v| v.ceil() as i32 - 1);
    (low[0]..=high[0]).flat_map(move |x| {
        (low[1]..=high[1]).flat_map(move |y| (low[2]..=high[2]).map(move |z| (x, y, z)))
    })
}

/// Коробка предмета, поджатая со всех сторон.
fn shrunk(position: [f64; 3], by: f64) -> ([f64; 3], [f64; 3]) {
    let (min, max) = bounds(position);
    (min.map(|v| v + by), max.map(|v| v - by))
}

/// Жидкость одного вида, задевающая предмет.
#[derive(Default)]
pub(super) struct Touch {
    /// Насколько жидкость выше низа предмета.
    pub(super) height: f64,
    /// Сумма течений клеток.
    flow: [f64; 3],
    cells: u32,
}

fn square(v: [f64; 3]) -> f64 {
    v.iter().map(|c| c * c).sum()
}

/// `Vec3.normalize`.
pub(super) fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = square(v).sqrt();
    if length < f64::from(1.0e-5f32) {
        [0.0; 3]
    } else {
        v.map(|c| c / length)
    }
}

/// `Tracker.applyCurrentTo`: течение сносит предмет.
fn push(velocity: &mut [f64; 3], touch: &Touch, scale: f64) {
    const LEAST: f64 = 0.004_500_000_000_000_000_5;
    if touch.cells == 0 || square(touch.flow) < f64::from(1.0e-5f32) {
        return;
    }
    let mut impulse = normalize(touch.flow).map(|c| c * scale);
    let still = velocity[0].abs() < 0.003 && velocity[2].abs() < 0.003;
    if still && square(impulse).sqrt() < LEAST {
        impulse = normalize(impulse).map(|c| c * LEAST);
    }
    for axis in 0..3 {
        velocity[axis] += impulse[axis];
    }
}

/// Предметы из незерита и древние обломки не горят.
fn fireproof(name: &str) -> bool {
    name == "minecraft:ancient_debris"
        || name.starts_with("minecraft:netherite_") && !name.ends_with("smithing_template")
}

fn cell_of(position: [f64; 3]) -> Pos {
    let [x, y, z] = position.map(|v| v.floor() as i32);
    (x, y, z)
}

/// `Containers.dropItemStack`: место в клетке и толчок.
fn scatter(pos: Pos, random: &mut impl Random) -> [f64; 3] {
    let range = 1.0 - HALF * 2.0;
    let x = f64::from(pos.0) + random.next_double() * range + HALF;
    let y = f64::from(pos.1) + random.next_double() * range;
    let z = f64::from(pos.2) + random.next_double() * range + HALF;
    [x, y, z]
}

/// `RandomSource.triangle`.
fn triangle(random: &mut impl Random, mean: f64, spread: f64) -> f64 {
    mean + spread * (random.next_double() - random.next_double())
}

impl Game<'_> {
    /// Дергает лежащий предмет.
    pub(super) fn tug_drop(&mut self, id: i32, pull: [f64; 3]) {
        if let Some(item) = self.drops.get_mut(&id) {
            for (v, add) in item.velocity.iter_mut().zip(pull) {
                *v += add;
            }
            item.jolted = true;
        }
    }

    pub(super) fn drop_item(
        &mut self,
        position: [f64; 3],
        velocity: [f64; 3],
        stack: Stack,
        pickup_delay: i32,
    ) {
        let uuid = (self.random.next_long() as u64 as u128) << 64
            | u128::from(self.random.next_long() as u64);
        let id = self.shared.entity_id();
        self.drops.insert(
            id,
            Dropped {
                uuid,
                position,
                velocity,
                sent: (position, stack.count),
                stack,
                age: 0,
                pickup_delay,
                health: HEALTH,
                on_ground: false,
                jolted: false,
                watchers: BTreeSet::new(),
            },
        );
    }

    /// `LivingEntity.createItemStackToDrop`: стопка вылетает по взгляду игрока.
    pub(super) fn throw(&mut self, id: u64, stack: Stack) {
        self.throw_after(id, stack, THROWN_DELAY);
    }

    /// То же с задержкой подбора `delay`.
    pub(super) fn throw_after(&mut self, id: u64, stack: Stack, delay: i32) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let [x, y, z] = player.position;
        let eye = if player.crouching() { 1.27 } else { 1.62 };
        let (yaw, pitch) = player.rotation;
        let (sin_pitch, cos_pitch) = pitch.to_radians().sin_cos();
        let (sin_yaw, cos_yaw) = yaw.to_radians().sin_cos();
        let direction = self.random.next_float() * std::f32::consts::TAU;
        let spread = 0.02 * self.random.next_float();
        let lift = (self.random.next_float() - self.random.next_float()) * 0.1;
        let velocity = [
            f64::from(-sin_yaw * cos_pitch * 0.3 + direction.cos() * spread),
            f64::from(-sin_pitch * 0.3 + 0.1 + lift),
            f64::from(cos_yaw * cos_pitch * 0.3 + direction.sin() * spread),
        ];
        let position = [x, y + eye - f64::from(0.3f32), z];
        self.drop_item(position, velocity, stack, delay);
    }

    /// Вещи погибшего разлетаются вокруг (`Player.drop` при смерти).
    pub(super) fn scatter(&mut self, id: u64, stack: Stack) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let [x, y, z] = player.position;
        let power = self.random.next_float() * 0.5;
        let direction = self.random.next_float() * std::f32::consts::TAU;
        let velocity = [
            f64::from(-direction.sin() * power),
            f64::from(0.2f32),
            f64::from(direction.cos() * power),
        ];
        let position = [x, y + 1.62 - f64::from(0.3f32), z];
        self.drop_item(position, velocity, stack, THROWN_DELAY);
    }

    /// Добыча блоков, разрушенных миром (`Block.popResource`).
    pub(super) fn drop_loot(&mut self, destroyed: Vec<Destroyed>, by: Option<&Held>) {
        let shared = self.shared;
        for block in destroyed {
            let broken = Broken {
                data: &shared.world.blocks,
                state: block.state,
                above: block.above,
                below: block.below,
                by,
                explosion: None,
                nbt: block.nbt.as_deref(),
            };
            let loot = &shared.loot;
            for stack in loot.break_block(&shared.item_table, &broken, shared.world.seed) {
                self.pop_resource(block.pos, stack);
            }
        }
    }

    /// `Block.popResource`: вещь появляется в клетке со случайным сдвигом.
    pub(super) fn pop_resource(&mut self, pos: Pos, stack: Stack) {
        if !self.shared.rules.on(Rule::BlockDrops) {
            return;
        }
        let mut side = |spread: f64| (self.random.next_double() * 2.0 - 1.0) * spread;
        let position = [
            f64::from(pos.0) + 0.5 + side(0.25),
            f64::from(pos.1) + 0.5 + side(0.25) - HEIGHT / 2.0,
            f64::from(pos.2) + 0.5 + side(0.25),
        ];
        let velocity = [side(0.1), 0.2, side(0.1)];
        self.drop_item(position, velocity, stack, DROP_DELAY);
    }

    /// Непустой шалкер и в творческом оставляет себя с содержимым (`playerWillDestroy`).
    pub(super) fn drop_packed(&mut self, pos: Pos, state: StateId, nbt: Option<&Tag>) {
        let data = &self.shared.world.blocks;
        if placement::kind(data, state) != "shulker_box" {
            return;
        }
        let filled = |nbt: &&Tag| matches!(nbt.get("Items"), Some(Tag::List(l)) if !l.is_empty());
        let Some(nbt) = nbt.filter(filled) else {
            return;
        };
        let table = &self.shared.item_table;
        let Some(item) = table.id(data.reg.name(state)) else {
            return;
        };
        let mut stack = Stack::new(item, 1);
        table.collect(nbt, &crate::block_data::carried(), &mut stack);
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        let mut side = || self.random.next_double() * 0.2 - 0.1;
        let velocity = [side(), 0.2, side()];
        self.drop_item(center, velocity, stack, DROP_DELAY);
    }

    /// `Entity.spawnAtLocation`: сам блок предметом, с паузой перед подбором.
    pub(super) fn drop_as_item(&mut self, position: [f64; 3], state: StateId) {
        if !self.shared.rules.on(Rule::EntityDrops) {
            return;
        }
        let name = self.shared.world.blocks.reg.name(state);
        let Some(item) = self.shared.item_table.id(name) else {
            return;
        };
        let mut side = || self.random.next_double() * 0.2 - 0.1;
        let velocity = [side(), 0.2, side()];
        self.drop_item(position, velocity, Stack::new(item, 1), DROP_DELAY);
    }

    /// Клавиша выброса: одна вещь из руки или вся стопка.
    pub(super) fn throw_held(&mut self, id: u64, all: bool) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let slot = HOTBAR + player.held;
        let Some(held) = player.inventory[slot].as_mut() else {
            return;
        };
        let taken = if all { held.count } else { 1 };
        let mut thrown = held.clone();
        thrown.count = taken;
        held.count -= taken;
        if held.count == 0 {
            player.inventory[slot] = None;
        }
        self.toss(id, thrown);
    }

    /// Предмет из руки меняется местами с тем, что во второй.
    pub(super) fn swap_hands(&mut self, id: u64) {
        if let Some(player) = self.players.get_mut(&id) {
            player.inventory.swap(HOTBAR + player.held, OFFHAND);
        }
    }

    /// Содержимое сломанных хранилищ высыпается (`Containers.dropContents`).
    pub(super) fn spill(&mut self, spilled: Vec<Spilled>) {
        for gone in spilled {
            let data = &self.shared.world.blocks;
            let kind = placement::kind(data, gone.old);
            if kind == "campfire" {
                self.spill_campfire(&gone);
                continue;
            }
            if kind == "lectern" {
                let table = &self.shared.item_table;
                let book = gone.nbt.as_deref().and_then(|n| n.get("Book"));
                if let Some((_, book)) = book.and_then(|b| table.read(b)) {
                    self.drop_contents(gone.pos, book);
                }
                continue;
            }
            if let Some(cooker) = Cooker::of(kind) {
                let table = &self.shared.item_table;
                let used = Furnace::load(cooker, table, gone.nbt.as_deref()).used;
                let center = [gone.pos.0, gone.pos.1, gone.pos.2].map(|v| f64::from(v) + 0.5);
                self.furnace_reward(&used, center);
            }
            let storage = Storage::of(kind);
            // шалкер уносит свое с собой, эндер-сундук у каждого свой
            if matches!(storage, Some(Storage::ShulkerBox | Storage::EnderChest)) {
                continue;
            }
            if kind == "jukebox" {
                // музыка у клиента играет, пока ему не скажут
                let event = play::level_event(SONG_STOPPED, gone.pos, 0);
                self.send_to_viewers(chunk_of_block(gone.pos), &event, None);
            }
            let table = &self.shared.item_table;
            let mut items = match Holder::of(kind) {
                Some(holder) => holder.read(table, gone.nbt.as_deref()),
                None => read_items(
                    table,
                    gone.nbt.as_deref(),
                    storage.map_or(27, Storage::size),
                ),
            };
            if let Some((loot, seed)) = gone.loot {
                let seed = if seed == 0 {
                    self.random.next_long()
                } else {
                    seed
                };
                let biome = Some(gone.biome.as_str());
                let explore = self.explorer([gone.pos.0, gone.pos.1, gone.pos.2].map(f64::from));
                let explore = Some(&explore as &crate::maps::Explore);
                let loot_tables = &self.shared.loot;
                loot_tables.fill(table, &loot, seed, biome, explore, &mut items);
            }
            for stack in items.into_iter().flatten() {
                self.drop_contents(gone.pos, stack);
            }
        }
    }

    /// Одна стопка из разрушенного хранилища высыпается частями (`Containers.dropItemStack`).
    pub(super) fn drop_contents(&mut self, pos: Pos, mut stack: Stack) {
        const SPREAD: f64 = 0.114_850_001_711_398_36;
        let position = scatter(pos, &mut self.random);
        while stack.count > 0 {
            let mut part = stack.clone();
            part.count = stack.count.min(self.random.next_int_bounded(21) + 10);
            stack.count -= part.count;
            let random = &mut self.random;
            let velocity = [
                triangle(random, 0.0, SPREAD),
                triangle(random, 0.2, SPREAD),
                triangle(random, 0.0, SPREAD),
            ];
            self.drop_item(position, velocity, part, 0);
        }
    }

    /// Предмет выскакивает из грани блока (`popResourceFromFace`).
    pub(super) fn pop_from_face(&mut self, pos: Pos, face: Pos, item: &str) {
        let Some(item) = self.shared.item_table.id(item) else {
            return;
        };
        let step = [face.0, face.1, face.2].map(f64::from);
        let block = [pos.0, pos.1, pos.2].map(f64::from);
        let random = &mut self.random;
        let mut between = |min: f64, max: f64| min + random.next_double() * (max - min);
        // половина ширины и высоты предмета 0.125
        let mut position: [f64; 3] = std::array::from_fn(|i| {
            let off = if step[i] == 0.0 {
                between(-0.25, 0.25)
            } else {
                step[i] * 0.625
            };
            block[i] + 0.5 + off
        });
        position[1] -= 0.125;
        let velocity = std::array::from_fn(|i| match (step[i] == 0.0, i) {
            (true, 1) => between(0.0, 0.1),
            (true, _) => between(-0.1, 0.1),
            (false, 1) => step[i] * 0.1 + 0.1,
            (false, _) => step[i] * 0.1,
        });
        self.drop_item(position, velocity, Stack::new(item, 1), DROP_DELAY);
    }

    fn fluid_at(&self, pos: Pos) -> Option<Fluid> {
        Fluid::of(&self.shared.world.blocks, self.block(pos))
    }

    /// `Entity.updateFluidInteraction`: вода и лава, которых касается предмет. Течение толкает его.
    fn wade(&self, position: [f64; 3], velocity: &mut [f64; 3]) -> [Touch; 2] {
        let (min, max) = shrunk(position, 0.001);
        self.wade_box(min, max, position[1], velocity)
    }

    /// То же для коробки от `min` до `max` существа, стоящего на высоте `feet`.
    pub(super) fn wade_box(
        &self,
        min: [f64; 3],
        max: [f64; 3],
        feet: f64,
        velocity: &mut [f64; 3],
    ) -> [Touch; 2] {
        let mut touched: [Touch; 2] = Default::default();
        for cell in cells(min, max) {
            let Some(fluid) = self.fluid_at(cell) else {
                continue;
            };
            let above = self.fluid_at((cell.0, cell.1 + 1, cell.2));
            let height = if above.is_some_and(|a| a.lava == fluid.lava) {
                1.0
            } else {
                f32::from(fluid.amount) / 9.0
            };
            let top = f64::from(cell.1) + f64::from(height);
            if top < min[1] {
                continue;
            }
            let touch = &mut touched[usize::from(fluid.lava)];
            touch.height = touch.height.max(top - feet);
            let mut flow = self.flow(cell, fluid);
            if touch.height < 0.4 {
                flow = flow.map(|v| v * touch.height);
            }
            for axis in 0..3 {
                touch.flow[axis] += flow[axis];
            }
            touch.cells += 1;
        }
        let lava = if self.dimension.fast_lava {
            0.007
        } else {
            0.002_333_333_333_333_333_5
        };
        for (touch, scale) in touched.iter().zip([0.014, lava]) {
            if touch.height > 0.0 {
                push(velocity, touch, scale);
            }
        }
        touched
    }

    /// `FlowingFluid.getFlow`: куда течет жидкость в клетке.
    fn flow(&self, cell: Pos, fluid: Fluid) -> [f64; 3] {
        let data = &self.shared.world.blocks;
        let own = f32::from(fluid.amount) / 9.0;
        let (mut x, mut z) = (0.0, 0.0);
        for (dx, dz) in SIDES {
            let side = (cell.0 + dx, cell.1, cell.2 + dz);
            let near = self.fluid_at(side);
            let distance = match near {
                Some(near) if near.lava != fluid.lava => continue,
                Some(near) => own - f32::from(near.amount) / 9.0,
                None => {
                    let state = self.block(side);
                    let open = data.flags(state) & flag::SOLID == 0
                        || matches!(
                            data.reg.name(state),
                            "minecraft:cobweb" | "minecraft:bamboo_sapling"
                        );
                    let below = self.fluid_at((side.0, side.1 - 1, side.2));
                    match below.filter(|b| open && b.lava == fluid.lava) {
                        Some(below) => own - (f32::from(below.amount) / 9.0 - 0.888_888_9),
                        None => 0.0,
                    }
                }
            };
            x += f64::from(dx as f32 * distance);
            z += f64::from(dz as f32 * distance);
        }
        let mut flow = [x, 0.0, z];
        // падающая у стены жидкость тянет вниз
        let walled = fluid.falling
            && SIDES.iter().any(|&(dx, dz)| {
                let side = (cell.0 + dx, cell.1, cell.2 + dz);
                let above = (side.0, side.1 + 1, side.2);
                [side, above].into_iter().any(|at| {
                    let state = self.block(at);
                    let same = self.fluid_at(at).is_some_and(|f| f.lava == fluid.lava);
                    let ice = matches!(
                        data.reg.name(state),
                        "minecraft:ice" | "minecraft:frosted_ice"
                    );
                    !same && !ice && data.flags(state) & flag::sturdy_face((dx, 0, dz)) != 0
                })
            });
        if walled {
            flow = normalize(flow);
            flow[1] -= 6.0;
        }
        normalize(flow)
    }

    /// `Entity.collide`: насколько коробка пройдет из желаемого смещения.
    pub(super) fn collide(&self, min: [f64; 3], max: [f64; 3], wanted: [f64; 3]) -> [f64; 3] {
        let data = &self.shared.world.blocks;
        collide_blocks(data, &|pos| self.block(pos), min, max, wanted)
    }

    /// Пересекается ли коробка с формами блоков (сущность заставили блоком).
    pub(super) fn stuck(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        let data = &self.shared.world.blocks;
        // клетка ниже: забор выступает над своей
        let below = [min[0], min[1] - 1.0, min[2]];
        cells(below, max).any(|cell| {
            let corner = [cell.0, cell.1, cell.2].map(f64::from);
            let boxes = data.collision.boxes(self.block(cell), cell);
            boxes
                .iter()
                .any(|b| (0..3).all(|a| min[a] < b[a + 3] + corner[a] && max[a] > b[a] + corner[a]))
        })
    }

    /// `Entity.moveTowardsClosestSpace`: толчок из блока в ближайшую свободную сторону.
    pub(super) fn push_out(&mut self, position: [f64; 3], height: f64, velocity: &mut [f64; 3]) {
        let center = [position[0], position[1] + height / 2.0, position[2]];
        let cell = cell_of(center);
        let corner = [cell.0, cell.1, cell.2];
        // ось и знак: север, юг, запад, восток, вверх
        const WAYS: [(usize, i32); 5] = [(2, -1), (2, 1), (0, -1), (0, 1), (1, 1)];
        let (mut way, mut closest) = ((1, 1), f64::MAX);
        for (axis, step) in WAYS {
            let mut near = corner;
            near[axis] += step;
            let state = self.block((near[0], near[1], near[2]));
            if self.shared.world.blocks.flags(state) & flag::FULL_COLLISION != 0 {
                continue;
            }
            let inside = center[axis] - f64::from(corner[axis]);
            let away = if step > 0 { 1.0 - inside } else { inside };
            if away < closest {
                (way, closest) = ((axis, step), away);
            }
        }
        let speed = self.random.next_float() * 0.2 + 0.1;
        *velocity = velocity.map(|v| v * 0.75);
        velocity[way.0] = f64::from(way.1 as f32 * speed);
    }

    fn name_at(&self, x: f64, y: f64, z: f64) -> &str {
        let state: StateId = self.block(cell_of([x, y, z]));
        self.shared.world.blocks.reg.name(state)
    }

    /// Отскок от слизи и кроватей (`restituteMovementAfterCollisions`): вертикальная скорость после
    /// падения, прошедшего `moved` из `speed`.
    pub(super) fn bounce(&self, position: [f64; 3], speed: f64, moved: f64) -> f64 {
        let [x, y, z] = position;
        let name = self.name_at(x, y - f64::from(0.2f32), z);
        let restitution = match name {
            "minecraft:slime_block" => 1.0f32,
            _ if name.ends_with("_bed") => 0.75,
            _ => return 0.0,
        };
        if -speed < GRAVITY {
            return 0.0;
        }
        let part = moved / speed;
        let drag = 1.0 + part * (f64::from(DRAG) - 1.0);
        (part * GRAVITY - speed) * drag * f64::from(restitution * 0.8)
    }

    /// Песок душ и мед вязнут (`getBlockSpeedFactor`).
    pub(super) fn sticky(&self, position: [f64; 3]) -> bool {
        let [x, y, z] = position;
        let at = self.name_at(x, y, z);
        let slows = |name: &str| matches!(name, "minecraft:soul_sand" | "minecraft:honey_block");
        slows(at)
            || !matches!(at, "minecraft:water" | "minecraft:bubble_column")
                && slows(self.name_at(x, y - 0.999_999, z))
    }

    /// Насколько скользит то, на чем лежит предмет (`getFriction`).
    pub(super) fn friction(&self, position: [f64; 3]) -> f32 {
        let [x, y, z] = position;
        friction_of(self.name_at(x, y - f64::from(0.999_999f32), z))
    }

    /// Урон за тик от того, в чем оказалась коробка; `burns`, если огонь и лава ей не нипочем.
    pub(super) fn harm(&self, min: [f64; 3], max: [f64; 3], burns: bool) -> i32 {
        let data = &self.shared.world.blocks;
        let (mut lava, mut fire, mut thorns) = (0, 0, 0);
        for cell in cells(min, max) {
            let state = self.block(cell);
            match data.reg.name(state) {
                "minecraft:lava" | "minecraft:lava_cauldron" if burns => lava = 4,
                "minecraft:fire" if burns => fire = fire.max(1),
                "minecraft:soul_fire" if burns => fire = 2,
                "minecraft:cactus" => thorns = 1,
                _ => {}
            }
        }
        lava + fire + thorns
    }

    /// Тик одного предмета. `false`, если он пропал.
    fn advance(&mut self, id: i32, item: &mut Dropped) -> bool {
        item.pickup_delay = (item.pickup_delay - 1).max(0);
        let before = item.velocity;
        let grounded = item.on_ground;
        let mut v = item.velocity;
        let [water, lava] = self.wade(item.position, &mut v);
        let deep = f64::from(0.1f32);
        if water.height > deep || lava.height > deep {
            let slow = f64::from(if water.height > deep { 0.99f32 } else { 0.95 });
            let rise = if v[1] < f64::from(0.06f32) {
                f64::from(5.0e-4f32)
            } else {
                0.0
            };
            v = [v[0] * slow, v[1] + rise, v[2] * slow];
        } else {
            v[1] -= GRAVITY;
        }
        // заставленный блоком предмет идет сквозь стены, пока не выберется
        let (min, max) = shrunk(item.position, 1.0e-7);
        let stuck = self.stuck(min, max);
        if stuck {
            self.push_out(item.position, HEIGHT, &mut v);
        }
        // лежащий неподвижно двигается только каждый четвертый тик
        let resting = item.on_ground && v[0] * v[0] + v[2] * v[2] <= f64::from(1.0e-5f32);
        if !resting || (item.age + 1 + id) % 4 == 0 {
            if stuck {
                for axis in 0..3 {
                    item.position[axis] += v[axis];
                }
            } else {
                let (min, max) = bounds(item.position);
                let moved = self.collide(min, max, v);
                for axis in 0..3 {
                    item.position[axis] += moved[axis];
                }
                item.on_ground = moved[1] != v[1] && v[1] < 0.0;
                for axis in [0, 2] {
                    if moved[axis] != v[axis] {
                        v[axis] = 0.0;
                    }
                }
                if item.on_ground {
                    v[1] = self.bounce(item.position, v[1], moved[1]);
                } else if moved[1] != v[1] {
                    v[1] = 0.0;
                }
            }
            if self.sticky(item.position) {
                let factor = f64::from(0.4f32);
                v = [v[0] * factor, v[1], v[2] * factor];
            }
            let ground = if item.on_ground {
                f64::from(DRAG * self.friction(item.position))
            } else {
                f64::from(DRAG)
            };
            v = [v[0] * ground, v[1] * f64::from(DRAG), v[2] * ground];
            if item.on_ground && v[1] < 0.0 {
                v[1] *= -0.5;
            }
        }
        item.age += 1;
        // течение действует на предмет дважды за тик
        let touched = self.wade(item.position, &mut v);
        let wet = touched.iter().any(|t| t.height > 0.0);
        item.velocity = v;
        let change: f64 = (0..3).map(|a| (v[a] - before[a]).powi(2)).sum();
        item.jolted |= wet || change > 0.01 || grounded != item.on_ground;
        let burns = !fireproof(self.shared.item_table.name(item.stack.item));
        let (min, max) = shrunk(item.position, 1.0e-5);
        item.health -= self.harm(min, max, burns);
        let floor = f64::from(self.dimension.vert.min_y) - 64.0;
        item.health > 0 && item.age < self.tuning.item_lifetime && item.position[1] > floor
    }

    pub(super) fn tick_drops(&mut self) {
        let ids: Vec<i32> = self.drops.keys().copied().collect();
        for &id in &ids {
            let Some(mut item) = self.drops.remove(&id) else {
                continue;
            };
            let chunk = chunk_of(item.position);
            let ready = self.slots.get(&chunk).is_some_and(|s| s.chunk.is_some());
            if !ready || !self.running || self.advance(id, &mut item) {
                self.drops.insert(id, item);
            } else {
                self.forget_drop(id, &item);
            }
        }
        if self.running {
            self.merge_drops(&ids);
        }
        self.pick_up();
        self.sync_drops();
    }

    pub(super) fn forget_drop(&mut self, id: i32, item: &Dropped) {
        let packet = play::remove_entities(&[id]);
        for viewer in &item.watchers {
            if let Some(player) = self.players.get(viewer) {
                player.out.packet(packet.clone());
            }
        }
    }

    /// `ItemEntity.mergeWithNeighbours`: меньшая стопка уходит в большую.
    fn merge_drops(&mut self, ids: &[i32]) {
        for &id in ids {
            let Some(item) = self.drops.get(&id) else {
                continue;
            };
            let moved = cell_of(item.sent.0) != cell_of(item.position);
            if item.age % if moved { 2 } else { 40 } != 0 {
                continue;
            }
            while self.merge_one(id) {}
        }
    }

    /// Сливает предмет с одним соседом. `true`, если сам предмет остался и стоит искать еще.
    fn merge_one(&mut self, id: i32) -> bool {
        let Some(item) = self.drops.get(&id) else {
            return false;
        };
        let max = self.shared.item_table.max_stack(&item.stack);
        if item.stack.count >= max || item.age >= self.tuning.item_lifetime {
            return false;
        }
        let side = self.tuning.item_merge_radius + HALF * 2.0;
        let reach = [side, HEIGHT, side];
        let low = std::array::from_fn(|i| item.position[i] - reach[i]);
        let high = std::array::from_fn(|i| item.position[i] + reach[i]);
        let found = self.drops.around(low, high).into_iter().find_map(|other| {
            let o = self.drops.get(&other)?;
            let near = (0..3).all(|i| (o.position[i] - item.position[i]).abs() < reach[i]);
            (other != id
                && near
                && o.stack.same(&item.stack)
                && o.stack.count + item.stack.count <= max)
                .then_some((other, o))
        });
        let Some((other, o)) = found else {
            return false;
        };
        let (into, from) = if o.stack.count < item.stack.count {
            (id, other)
        } else {
            (other, id)
        };
        let Some(source) = self.drops.remove(&from) else {
            return false;
        };
        if let Some(target) = self.drops.get_mut(&into) {
            target.stack.count += source.stack.count;
            target.pickup_delay = target.pickup_delay.max(source.pickup_delay);
            target.age = target.age.min(source.age);
        }
        self.forget_drop(from, &source);
        from != id
    }

    /// `Player.aiStep`: игрок подбирает все, что касается его расширенной коробки.
    fn pick_up(&mut self) {
        let mut taken = Vec::new();
        for (&id, item) in self.drops.iter() {
            if item.pickup_delay > 0 {
                continue;
            }
            let (low, high) = bounds(item.position);
            let near = self.players.iter().find(|(_, p)| {
                let [x, y, z] = p.position;
                let (width, height) = p.size();
                let reach = width / 2.0 + 1.0;
                let min = [x - reach, y - 0.5, z - reach];
                let max = [x + reach, y + height + 0.5, z + reach];
                let present = !p.won && p.vitals.alive() && p.game_mode != SPECTATOR;
                present && (0..3).all(|a| low[a] < max[a] && high[a] > min[a])
            });
            if let Some((&player, _)) = near {
                taken.push((id, player));
            }
        }
        for (id, player_id) in taken {
            let Some(mut item) = self.drops.remove(&id) else {
                continue;
            };
            let Some(player) = self.players.get_mut(&player_id) else {
                continue;
            };
            let (count, kind) = (item.stack.count, item.stack.item);
            let collector = player.entity_id;
            let left = add_to_inventory(&self.shared.item_table, player, &item.stack);
            // в творческом не влезшее пропадает вместе с предметом, иначе остается лежать
            if left > 0 && !player.creative() {
                if left < count {
                    // клиенту сообщается взятое, иначе остаток пропал бы у него из виду
                    let packet = play::take_item_entity(id, collector, count - left);
                    for viewer in &item.watchers {
                        if let Some(other) = self.players.get(viewer) {
                            other.out.packet(packet.clone());
                        }
                    }
                    item.stack.count = left;
                    self.drops.insert(id, item);
                    self.send_inventory(player_id);
                    // как у ванили, считается вся лежавшая стопка, даже взятая не целиком
                    self.count_stat(player_id, Kind::PickedUp, kind, count);
                } else {
                    self.drops.insert(id, item);
                }
                continue;
            }
            let packet = play::take_item_entity(id, collector, count);
            for viewer in &item.watchers {
                if let Some(other) = self.players.get(viewer) {
                    other.out.packet(packet.clone());
                }
            }
            self.forget_drop(id, &item);
            self.send_inventory(player_id);
            self.count_stat(player_id, Kind::PickedUp, kind, count);
        }
    }

    fn sync_drops(&mut self) {
        let kind = self.shared.item_type;
        let limit = self.shared.config.view_distance.max(2);
        for (&id, item) in self.drops.iter_mut() {
            let chunk = chunk_of_block(cell_of(item.position));
            let now: BTreeSet<u64> = self
                .players
                .iter()
                .filter(|(_, p)| {
                    let view = p.view_distance.clamp(2, limit);
                    let range = RANGE.min(f64::from(view * 16));
                    let dx = p.position[0] - item.position[0];
                    let dz = p.position[2] - item.position[2];
                    !p.won && p.tracker.has_sent(chunk) && dx * dx + dz * dz <= range * range
                })
                .map(|(&viewer, _)| viewer)
                .collect();
            let moved = item.age % INTERVAL == 0 && item.sent.0 != item.position;
            let update = (item.jolted || moved).then(|| {
                play::entity_position_sync(
                    id,
                    item.position,
                    item.velocity,
                    (0.0, 0.0),
                    item.on_ground,
                )
            });
            let content = || play::set_entity_data(id, &[EntityData::Item(item.stack.wire())]);
            let recounted = item.sent.1 != item.stack.count;
            for viewer in item.watchers.difference(&now) {
                if let Some(other) = self.players.get(viewer) {
                    other.out.packet(play::remove_entities(&[id]));
                }
            }
            for viewer in &now {
                let Some(other) = self.players.get(viewer) else {
                    continue;
                };
                if item.watchers.contains(viewer) {
                    if let Some(packet) = &update {
                        other.out.packet(packet.clone());
                    }
                    if recounted {
                        other.out.packet(content());
                    }
                    continue;
                }
                other.out.packet(play::bundle_delimiter());
                other.out.packet(play::add_entity(&play::AddEntity {
                    entity_id: id,
                    uuid: item.uuid,
                    kind,
                    position: item.position,
                    velocity: item.velocity,
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }));
                other.out.packet(content());
                other.out.packet(play::bundle_delimiter());
            }
            if update.is_some() {
                item.sent.0 = item.position;
                item.jolted = false;
            }
            item.sent.1 = item.stack.count;
            item.watchers = now;
        }
    }
}
