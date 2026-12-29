//! Раздатчик и выбрасыватель (`DispenserBlock`, `DropperBlock`, `DispenseItemBehavior`).

use column_protocol::clientbound::play;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::random::{LegacyRandom, Random};
use column_worldgen::service::{ChunkService, EditView};

use super::Game;
use super::actions::chunk_of_block;
use super::boats::is_boat;
use super::containers::Storage;
use super::flight::Launch;
use super::projectiles::{ANYONE, Flies, Shot};
use super::survival::SPECTATOR;
use crate::items::Stack;
use crate::placement::{self, Bucket, Effect, Pos, offset, opposite};

/// События мира: щелчок выдачи и отказа, бросок, выстрел огненным шаром, дым из отверстия.
const CLICK: i32 = 1000;
const FAIL: i32 = 1001;
const LAUNCH: i32 = 1002;
const FIRE_CHARGE: i32 = 1018;
const ROCKET: i32 = 1004;
const SMOKE: i32 = 2000;
const WIND_SHOT: i32 = 1051;
/// Частицы костной муки.
const BONE_MEAL_USED: i32 = 1505;
/// Разброс выдачи и выстрела на единицу неточности.
const SPREAD: f64 = 0.017_227_5;
/// Разброс огненного шара по осям.
const CHARGE_SPREAD: f64 = 0.114_85;

/// Чем кончилась выдача.
struct Done {
    /// Что осталось в ячейке.
    left: Option<Stack>,
    /// Набранное или пустая посуда: в ячейку, в другую или наружу.
    spare: Option<Stack>,
    sound: i32,
}

impl Done {
    /// Из стопки ушел один.
    fn spent(stack: Stack, sound: i32) -> Self {
        Self {
            left: fewer(stack),
            spare: None,
            sound,
        }
    }

    /// Ничего не потрачено.
    fn kept(stack: Stack, sound: i32) -> Self {
        Self {
            left: Some(stack),
            spare: None,
            sound,
        }
    }
}

fn fewer(mut stack: Stack) -> Option<Stack> {
    stack.count -= 1;
    (stack.count > 0).then_some(stack)
}

fn one(stack: &Stack) -> Stack {
    let mut single = stack.clone();
    single.count = 1;
    single
}

fn center(pos: Pos) -> [f64; 3] {
    [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5)
}

fn step(facing: Pos) -> [f64; 3] {
    [facing.0, facing.1, facing.2].map(f64::from)
}

/// Поворот по стороне света (`Direction.toYRot`); вверх и вниз смотрят на восток.
fn yaw_of(facing: Pos) -> f32 {
    match (facing.0, facing.2) {
        (0, 1) => 0.0,
        (-1, 0) => 90.0,
        (0, -1) => 180.0,
        _ => 270.0,
    }
}

/// Что и как вылетает из раздатчика: вид, сила, неточность.
fn missile(name: &str) -> Option<(Flies, f64, f64)> {
    Some(match name {
        "minecraft:arrow" | "minecraft:tipped_arrow" => (Flies::Arrow, 1.1, 6.0),
        "minecraft:spectral_arrow" => (Flies::SpectralArrow, 1.1, 6.0),
        "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => (Flies::Egg, 1.1, 6.0),
        "minecraft:snowball" => (Flies::Snowball, 1.1, 6.0),
        "minecraft:experience_bottle" => (Flies::Bottle, 1.375, 3.0),
        "minecraft:splash_potion" => (Flies::Potion, 1.375, 3.0),
        "minecraft:lingering_potion" => (Flies::Lingering, 1.375, 3.0),
        _ => return None,
    })
}

impl Game<'_> {
    /// Выдает из всех сработавших за этот тик.
    pub(super) fn run_dispensers(&mut self, service: &ChunkService) {
        for pos in std::mem::take(&mut self.dispensing) {
            self.dispense(pos, service);
        }
    }

    fn dispense(&mut self, pos: Pos, service: &ChunkService) {
        let kind = self.kind_at(pos);
        let Some(storage @ (Storage::Dispenser | Storage::Dropper)) = Storage::of(kind) else {
            return;
        };
        let state = self.block(pos);
        let property = self.shared.world.blocks.reg.property(state, "facing");
        let Some((face, facing)) = property.and_then(placement::facing_step) else {
            return;
        };
        let Some(mut slots) = self.storage_slots(storage, &[pos], service) else {
            return;
        };
        // случайная из занятых (`getRandomSlot`)
        let mut chosen = None;
        let mut odds = 1;
        for (slot, stack) in slots.iter().enumerate() {
            if stack.is_some() {
                if self.random.next_int_bounded(odds) == 0 {
                    chosen = Some(slot);
                }
                odds += 1;
            }
        }
        let Some(slot) = chosen else {
            return self.world_event(pos, FAIL, 0);
        };
        let Some(stack) = slots[slot].clone() else {
            return;
        };
        let done = if storage == Storage::Dropper {
            let front = offset(pos, facing);
            match self.push_into(front, one(&stack), opposite(facing), service) {
                Some(true) => {
                    slots[slot] = fewer(stack);
                    return self.write_storage(storage, &[pos], &slots, None, service);
                }
                // ящик впереди полон: вещь остается на месте
                Some(false) => return,
                None => self.toss_one(pos, facing, stack),
            }
        } else {
            self.behave(pos, facing, stack, service)
        };
        slots[slot] = done.left;
        if let Some(spare) = done.spare {
            if slots[slot].is_none() {
                slots[slot] = Some(spare);
            } else if let Some(spare) = self.stash(&mut slots, spare) {
                self.toss_out(pos, facing, spare);
                self.world_event(pos, CLICK, 0);
                self.world_event(pos, SMOKE, face as i32);
            }
        }
        self.write_storage(storage, &[pos], &slots, None, service);
        self.world_event(pos, done.sound, 0);
        self.world_event(pos, SMOKE, face as i32);
    }

    fn world_event(&self, pos: Pos, event: i32, data: i32) {
        let packet = play::level_event(event, pos, data);
        self.send_to_viewers(chunk_of_block(pos), &packet, None);
    }

    /// `insertItem`: докладывает в ячейки раздатчика и возвращает, что не влезло.
    fn stash(&self, slots: &mut [Option<Stack>], mut stack: Stack) -> Option<Stack> {
        let table = &self.shared.item_table;
        for slot in slots {
            match slot {
                None => {
                    *slot = Some(stack);
                    return None;
                }
                Some(held) if held.same(&stack) => {
                    let room = (table.max_stack(held) - held.count).max(0);
                    let moved = room.min(stack.count);
                    held.count += moved;
                    stack.count -= moved;
                    if stack.count == 0 {
                        return None;
                    }
                }
                Some(_) => {}
            }
        }
        Some(stack)
    }

    /// Вещь вылетает из отверстия (`DefaultDispenseItemBehavior.spawnItem`).
    fn toss_out(&mut self, pos: Pos, facing: Pos, stack: Stack) {
        let way = step(facing);
        let mut at = center(pos);
        at = std::array::from_fn(|a| at[a] + 0.7 * way[a]);
        at[1] -= if facing.1 != 0 { 0.125 } else { 0.156_25 };
        let power = self.random.next_double() * 0.1 + 0.2;
        let mean = [way[0] * power, 0.2, way[2] * power];
        let velocity = mean.map(|m| self.random.triangle(m, SPREAD * 6.0));
        self.drop_item(at, velocity, stack, 0);
    }

    fn toss_one(&mut self, pos: Pos, facing: Pos, stack: Stack) -> Done {
        self.toss_out(pos, facing, one(&stack));
        Done::spent(stack, CLICK)
    }

    /// Правка чанка ради раздатчика; `None`, если чанк не готов.
    fn touch_block<T>(
        &mut self,
        at: Pos,
        service: &ChunkService,
        act: impl FnOnce(&BlockData, &mut EditView<'_>, &mut LegacyRandom) -> T,
    ) -> Option<T> {
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let (result, edited) = service.edit(chunk_of_block(at), |view| act(data, view, random))?;
        self.publish(edited);
        Some(result)
    }

    fn behave(&mut self, pos: Pos, facing: Pos, stack: Stack, service: &ChunkService) -> Done {
        let name = self.shared.item_table.name(stack.item).to_string();
        let front = offset(pos, facing);
        if let Some((flies, power, uncertainty)) = missile(&name) {
            self.fire(pos, facing, flies, (power, uncertainty), one(&stack));
            return Done::spent(stack, LAUNCH);
        }
        match name.as_str() {
            // заряд ветра вылетает на клетку вперед и без силы: скорость это сам разброс
            "minecraft:wind_charge" => {
                let way = step(facing);
                let from = center(pos);
                let at = std::array::from_fn(|a| from[a] + way[a]);
                let velocity = way.map(|v| self.random.triangle(v, CHARGE_SPREAD));
                let uuid = self.new_uuid();
                let mut shot = Shot::new(Flies::WindCharge, uuid, at);
                shot.launch(velocity);
                shot.item = Some(one(&stack));
                self.add_shot(shot);
                Done::spent(stack, WIND_SHOT)
            }
            "minecraft:fire_charge" => {
                self.fire_charge(pos, facing);
                Done::spent(stack, FIRE_CHARGE)
            }
            "minecraft:firework_rocket" => {
                let way = step(facing);
                let from = center(pos);
                let at = std::array::from_fn(|a| from[a] + 0.500_01 * way[a]);
                let velocity = way.map(|v| self.random.triangle(v, SPREAD) * 0.5);
                self.launch_rocket(one(&stack), at, 0, Launch::Aimed(velocity));
                Done::spent(stack, ROCKET)
            }
            "minecraft:tnt" => {
                if !self.shared.rules.on(crate::rules::Rule::TntExplodes) {
                    return Done::kept(stack, FAIL);
                }
                let primed = placement::primed(front, &mut self.random);
                self.spawn_tnt(primed);
                Done::spent(stack, CLICK)
            }
            "minecraft:flint_and_steel" => {
                let lit = self.touch_block(front, service, |data, view, random| {
                    placement::light_ahead(data, view, front, facing, random)
                });
                if lit != Some(true) {
                    return Done::kept(stack, FAIL);
                }
                let mut tool = stack;
                let broke = self.damage_stack(&mut tool, 1) && tool.count == 0;
                Done {
                    left: (!broke).then_some(tool),
                    spare: None,
                    sound: CLICK,
                }
            }
            "minecraft:bone_meal" => self.fertilize(front, stack, service),
            "minecraft:water_bucket"
            | "minecraft:lava_bucket"
            | "minecraft:powder_snow_bucket"
            | "minecraft:cod_bucket"
            | "minecraft:salmon_bucket"
            | "minecraft:tropical_fish_bucket"
            | "minecraft:pufferfish_bucket"
            | "minecraft:axolotl_bucket"
            | "minecraft:tadpole_bucket" => {
                let fishy = !matches!(
                    name.as_str(),
                    "minecraft:water_bucket"
                        | "minecraft:lava_bucket"
                        | "minecraft:powder_snow_bucket"
                );
                let bucket = match name.as_str() {
                    _ if fishy => Some(Bucket::Water),
                    "minecraft:water_bucket" => Some(Bucket::Water),
                    "minecraft:lava_bucket" => Some(Bucket::Lava),
                    _ => None,
                };
                let poured = self.touch_block(front, service, |data, view, random| match bucket {
                    Some(bucket) => placement::pour_ahead(data, view, bucket, front, random),
                    None => placement::heap_snow(data, view, front, random),
                });
                match (poured, self.item("minecraft:bucket")) {
                    (Some(true), Some(empty)) => {
                        if fishy {
                            self.release_fish(&name, front);
                        }
                        self.swapped(stack, empty, CLICK)
                    }
                    _ => self.toss_one(pos, facing, stack),
                }
            }
            "minecraft:bucket" => {
                let taken = self.touch_block(front, service, |data, view, random| {
                    placement::scoop_ahead(data, view, front, random)
                });
                match taken.flatten().and_then(|filled| self.item(filled)) {
                    Some(filled) => self.swapped(stack, filled, CLICK),
                    None => self.toss_one(pos, facing, stack),
                }
            }
            "minecraft:glass_bottle" => self.bottle(pos, facing, stack, service),
            "minecraft:potion" => {
                let shared = self.shared;
                let water = shared.recipes.brewing.is_water(&shared.item_table, &stack);
                let mud = water
                    && self.touch_block(front, service, |data, view, random| {
                        placement::muddy(data, view, front, random)
                    }) == Some(true);
                match self.item("minecraft:glass_bottle") {
                    Some(empty) if mud => self.swapped(stack, empty, CLICK),
                    _ => self.toss_one(pos, facing, stack),
                }
            }
            "minecraft:glowstone" => {
                let charged = self.touch_block(front, service, |data, view, random| {
                    placement::charge_anchor(data, view, front, random)
                });
                match charged.flatten() {
                    Some(true) => Done::spent(stack, CLICK),
                    Some(false) => Done::kept(stack, FAIL),
                    None => self.toss_one(pos, facing, stack),
                }
            }
            "minecraft:honeycomb" => {
                let waxed = self.touch_block(front, service, |data, view, random| {
                    placement::wax_ahead(data, view, front, random)
                });
                if waxed == Some(true) {
                    Done::spent(stack, CLICK)
                } else {
                    self.toss_one(pos, facing, stack)
                }
            }
            "minecraft:shears" => self.clip(front, stack, service),
            "minecraft:armor_stand" => {
                let at = [center(front)[0], f64::from(front.1), center(front)[2]];
                self.stand_up(at, yaw_of(facing));
                Done::spent(stack, CLICK)
            }
            "minecraft:carved_pumpkin" | "minecraft:wither_skeleton_skull" => {
                self.stand_figure(pos, facing, stack, service)
            }
            other if is_boat(other) => self.launch(pos, facing, stack),
            other if other.ends_with("minecart") => self.roll_out(pos, facing, stack),
            other if other.ends_with("shulker_box") => {
                let data = &self.shared.world.blocks;
                let side = self
                    .shared
                    .world
                    .blocks
                    .reg
                    .property(self.block(pos), "facing");
                let side = side.unwrap_or("up").to_string();
                if !data.has(self.block(front), flag::REPLACEABLE) {
                    return Done::kept(stack, FAIL);
                }
                let set = self.touch_block(front, service, |data, view, random| {
                    placement::set_box(data, view, front, other, &side, random)
                });
                if set != Some(true) {
                    return Done::kept(stack, FAIL);
                }
                self.apply_item_data(front, &stack, service);
                Done::spent(stack, CLICK)
            }
            _ => self.equip_or_toss(pos, facing, stack),
        }
    }

    /// Тыкву и череп раздатчик ставит, только если так соберется голем или иссушитель, иначе
    /// надевает на стоящего впереди.
    fn stand_figure(&mut self, pos: Pos, facing: Pos, stack: Stack, service: &ChunkService) -> Done {
        let front = offset(pos, facing);
        let shared = self.shared;
        let name = shared.item_table.name(stack.item).to_string();
        let data = &shared.world.blocks;
        if data.is_air_state(self.block(front))
            && self.would_assemble(front, &name)
            && let Some(mut state) = data.reg.default_state(&name)
        {
            // череп смотрит туда же, куда раздатчик
            let turn = ((yaw_of(facing) / 22.5) as u8).to_string();
            if let Some(turned) = data.reg.with_property(state, "rotation", &turn) {
                state = turned;
            }
            self.touch_block(front, service, |data, view, random| {
                placement::replace(data, view, front, state, random);
            });
            if super::construct::wither_skull(&name) {
                self.constructs.push(front);
            }
            return Done::spent(stack, CLICK);
        }
        if let Some(slot) = shared.item_table.equip_slot(stack.item)
            && self.dress(front, slot, one(&stack))
        {
            return Done::spent(stack, CLICK);
        }
        Done::kept(stack, FAIL)
    }

    fn item(&self, name: &str) -> Option<i32> {
        self.shared.registries.id("item", name).ok()
    }

    /// Один предмет стопки становится другим (`consumeWithRemainder`).
    fn swapped(&self, stack: Stack, made: i32, sound: i32) -> Done {
        Done {
            left: fewer(stack),
            spare: Some(Stack::new(made, 1)),
            sound,
        }
    }

    /// Снаряд из отверстия (`ProjectileDispenseBehavior`).
    fn fire(&mut self, pos: Pos, facing: Pos, flies: Flies, aim: (f64, f64), stack: Stack) {
        let (power, uncertainty) = aim;
        let way = step(facing);
        let from = center(pos);
        let mut at: [f64; 3] = std::array::from_fn(|a| from[a] + 0.7 * way[a]);
        at[1] += 0.1;
        let velocity = way.map(|v| self.random.triangle(v, SPREAD * uncertainty) * power);
        let uuid = self.new_uuid();
        let mut shot = Shot::new(flies, uuid, at);
        shot.launch(velocity);
        if matches!(flies, Flies::Arrow | Flies::SpectralArrow) {
            shot.pickup = ANYONE;
        }
        shot.item = Some(stack);
        self.add_shot(shot);
    }

    /// Огненный шар летит сам, с разгоном всполоха.
    fn fire_charge(&mut self, pos: Pos, facing: Pos) {
        let way = step(facing);
        let from = center(pos);
        let at: [f64; 3] = std::array::from_fn(|a| from[a] + way[a]);
        let aim = way.map(|v| self.random.triangle(v, CHARGE_SPREAD));
        let length = aim.iter().map(|v| v * v).sum::<f64>().sqrt().max(1.0e-9);
        let uuid = self.new_uuid();
        let mut shot = Shot::new(Flies::SmallFireball, uuid, at);
        shot.blast = 0;
        shot.launch(aim.map(|v| v / length * shot.accel));
        self.add_shot(shot);
    }

    fn fertilize(&mut self, front: Pos, stack: Stack, service: &ChunkService) -> Done {
        let fed = self.touch_block(front, service, |data, view, random| {
            let fed = placement::bone_meal(data, view, front, random)?;
            view.level_event(front, BONE_MEAL_USED, 15);
            Some(matches!(fed.0, Some(Effect::Grow)))
        });
        match fed.flatten() {
            Some(sapling) => {
                if sapling {
                    self.grow(service, front);
                }
                Done::spent(stack, CLICK)
            }
            None => Done::kept(stack, FAIL),
        }
    }

    fn bottle(&mut self, pos: Pos, facing: Pos, stack: Stack, service: &ChunkService) -> Done {
        let front = offset(pos, facing);
        let hive = self.touch_block(front, service, |data, view, random| {
            placement::drain_hive(data, view, front, random)
        });
        let shared = self.shared;
        let filled = if hive == Some(true) {
            self.item("minecraft:honey_bottle")
                .map(|item| Stack::new(item, 1))
        } else if shared.world.blocks.has(self.block(front), flag::WATER) {
            Some(shared.recipes.brewing.water_bottle(&shared.item_table))
        } else {
            None
        };
        match filled {
            Some(filled) => Done {
                left: fewer(stack),
                spare: Some(filled),
                sound: CLICK,
            },
            // пустая склянка вылетает со звуком отказа
            None => {
                self.toss_out(pos, facing, one(&stack));
                Done::spent(stack, FAIL)
            }
        }
    }

    /// Ножницы: мед из улья или шерсть с овцы.
    fn clip(&mut self, front: Pos, stack: Stack, service: &ChunkService) -> Done {
        let hive = self.touch_block(front, service, |data, view, random| {
            placement::drain_hive(data, view, front, random)
        });
        let done = if hive == Some(true) {
            if let Some(comb) = self.item("minecraft:honeycomb") {
                self.pop_resource(front, Stack::new(comb, 3));
            }
            self.block_sound(front, "block.beehive.shear");
            true
        } else {
            let low = [front.0, front.1, front.2].map(f64::from);
            let high = low.map(|v| v + 1.0);
            let mobs = self.mobs.around(low, high);
            mobs.into_iter().any(|mob| self.shear_mob(mob, (low, high)))
        };
        if !done {
            return Done::kept(stack, FAIL);
        }
        let mut tool = stack;
        let broke = self.damage_stack(&mut tool, 1) && tool.count == 0;
        Done {
            left: (!broke).then_some(tool),
            spare: None,
            sound: CLICK,
        }
    }

    /// Лодка на воду впереди или под клеткой впереди (`BoatDispenseItemBehavior`).
    fn launch(&mut self, pos: Pos, facing: Pos, stack: Stack) -> Done {
        let front = offset(pos, facing);
        let data = &self.shared.world.blocks;
        let water = |at| data.has(self.block(at), flag::WATER);
        let lift = if water(front) {
            1.0
        } else if data.is_air_state(self.block(front)) && water(offset(front, (0, -1, 0))) {
            0.0
        } else {
            return self.toss_one(pos, facing, stack);
        };
        let way = step(facing);
        let from = center(pos);
        // ширина всех лодок и плотов 1.375
        let out = 0.5625 + 1.375 / 2.0;
        let at = [
            from[0] + way[0] * out,
            from[1] + way[1] * 1.125 + lift,
            from[2] + way[2] * out,
        ];
        let name = self.shared.item_table.name(stack.item).to_string();
        self.launch_boat_at(name, at, yaw_of(facing));
        Done::spent(stack, CLICK)
    }

    /// Вагонетка на рельс впереди или под клеткой впереди (`MinecartDispenseItemBehavior`).
    fn roll_out(&mut self, pos: Pos, facing: Pos, stack: Stack) -> Done {
        let front = offset(pos, facing);
        let data = &self.shared.world.blocks;
        let slope = |state| {
            data.reg
                .property(state, "shape")
                .is_some_and(|shape| shape.starts_with("ascending"))
        };
        let rails = |state| placement::tagged(data, "minecraft:rails", state);
        let ahead = self.block(front);
        let below = self.block(offset(front, (0, -1, 0)));
        let lift = if rails(ahead) {
            if slope(ahead) { 0.6 } else { 0.1 }
        } else if data.is_air_state(ahead) && rails(below) {
            if facing.1 >= 0 && slope(below) {
                -0.4
            } else {
                -0.9
            }
        } else {
            return self.toss_one(pos, facing, stack);
        };
        let way = step(facing);
        let from = center(pos);
        let at = [
            from[0] + way[0] * 1.125,
            from[1].floor() + way[1] + lift,
            from[2] + way[2] * 1.125,
        ];
        let name = self.shared.item_table.name(stack.item).to_string();
        if !self.set_cart_of(name, at) {
            return self.toss_one(pos, facing, stack);
        }
        Done::spent(stack, CLICK)
    }

    /// Надевает на игрока или стойку в клетке (`EquipmentDispenseItemBehavior`); `slot` это
    /// ячейка инвентаря игрока.
    fn dress(&mut self, front: Pos, slot: usize, stack: Stack) -> bool {
        let low = [front.0, front.1, front.2].map(f64::from);
        let high = low.map(|v| v + 1.0);
        let found = self.players.iter().find(|(_, p)| {
            let (width, height) = p.size();
            let half = width / 2.0;
            let [x, y, z] = p.position;
            let min = [x - half, y, z - half];
            let max = [x + half, y + height, z + half];
            p.game_mode != SPECTATOR
                && p.vitals.alive()
                && p.inventory[slot].is_none()
                && (0..3).all(|a| min[a] < high[a] && max[a] > low[a])
        });
        if let Some(id) = found.map(|(&id, _)| id) {
            if let Some(player) = self.players.get_mut(&id) {
                player.inventory[slot] = Some(stack);
            }
            self.send_inventory(id);
            return true;
        }
        // ячейки стойки: рука, вторая рука, ступни, ноги, тело, голова
        let worn = match slot {
            45 => 1,
            8 => 2,
            7 => 3,
            6 => 4,
            _ => 5,
        };
        self.dress_stand((low, high), worn, &stack)
    }

    /// Яйцо призыва, надеваемое или обычная выдача.
    fn equip_or_toss(&mut self, pos: Pos, facing: Pos, stack: Stack) -> Done {
        let front = offset(pos, facing);
        let shared = self.shared;
        if let Some(slot) = shared.item_table.equip_slot(stack.item)
            && self.dress(front, slot, one(&stack))
        {
            return Done::spent(stack, CLICK);
        }
        let egg = shared.item_table.egg(stack.item);
        if let Some(kind) = egg.and_then(|name| shared.kinds.find(name)) {
            if shared.kinds.get(kind).monster && shared.difficulty() == 0 {
                return Done::kept(stack, CLICK);
            }
            let middle = center(front);
            self.spawn_mob(kind, [middle[0], f64::from(front.1), middle[2]], false);
            return Done::spent(stack, CLICK);
        }
        self.toss_one(pos, facing, stack)
    }
}
