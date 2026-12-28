//! Воронки в мире: кто из них тикает и откуда берутся ящики. Паузы живут здесь, предметы в
//! данных блоков.

use super::Game;
use super::actions::chunk_of_block;
use super::containers::{Storage, read_items, write_items};
use super::furnaces::same;
use super::holders::Holder;
use crate::furnace::Cooker;
use crate::hopper::{self, Bin, Goods, Kind, Rules, Yard};
use crate::items::{Items, Stack};
use crate::placement::{self, DOWN, Pos, UP};
use column_worldgen::features::level::flag;
use column_worldgen::features::survival::DIRECTIONS;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Воронка, что уже тикала.
struct Watched {
    cooldown: i32,
    ticked: i64,
    /// Данные блока, из которых прочитаны слоты.
    nbt: Option<Arc<Tag>>,
    slots: Vec<Option<Stack>>,
}

#[derive(Default)]
pub(super) struct Hoppers {
    /// В порядке появления: в нем они и тикают.
    order: Vec<Pos>,
    known: HashSet<Pos>,
    watched: HashMap<Pos, Watched>,
}

impl Hoppers {
    fn add(&mut self, pos: Pos) {
        if self.known.insert(pos) {
            self.order.push(pos);
        }
    }

    fn remove(&mut self, pos: Pos) {
        if self.known.remove(&pos) {
            self.order.retain(|&p| p != pos);
            self.watched.remove(&pos);
        }
    }
}

/// Мир глазами одной воронки.
struct World<'g, 'a, 's, 'c> {
    game: &'g mut Game<'a>,
    service: &'s ChunkService<'c>,
    /// Вагонетка или лодка, выбранная ящиком клетки.
    picked: Option<(Pos, i32)>,
}

impl Rules for World<'_, '_, '_, '_> {
    fn items(&self) -> &Items {
        &self.game.shared.item_table
    }

    fn is_fuel(&self, item: i32) -> bool {
        self.game.shared.recipes.is_fuel(item)
    }

    fn is_bucket(&self, item: i32) -> bool {
        item == self.game.shared.recipes.bucket
    }

    fn is_water_bucket(&self, item: i32) -> bool {
        item == self.game.shared.recipes.water_bucket
    }

    fn is_shulker_box(&self, item: i32) -> bool {
        self.items().name(item).ends_with("shulker_box")
    }

    fn goods(&self) -> &Goods {
        &self.game.shared.goods
    }
}

impl Yard for World<'_, '_, '_, '_> {
    fn bin(&mut self, pos: Pos) -> Option<Bin> {
        if let Some(cooker) = Cooker::of(self.game.kind_at(pos)) {
            let furnace = self.game.furnace_state(pos)?;
            debug_assert_eq!(furnace.cooker, cooker);
            return Some(Bin::new(Kind::Furnace, furnace.items.to_vec()));
        }
        if let Some(holder) = Holder::of(self.game.kind_at(pos)) {
            return self.game.holder_bin(holder, pos, self.service);
        }
        let Some(storage) = Storage::of(self.game.kind_at(pos)) else {
            return self.cargo_bin(pos);
        };
        match storage {
            Storage::EnderChest => None,
            Storage::Hopper => self.game.hopper_bin(pos, self.service),
            _ => {
                let blocks = self.game.storage_blocks(storage, pos);
                let slots = self.game.storage_slots(storage, &blocks, self.service)?;
                let kind = if storage == Storage::ShulkerBox {
                    Kind::Shulker
                } else {
                    Kind::Plain
                };
                Some(Bin::new(kind, slots))
            }
        }
    }

    fn store(&mut self, pos: Pos, bin: Bin) {
        if bin.kind == Kind::Furnace {
            self.game.fill_furnace(pos, &bin.slots, self.service);
            return;
        }
        if bin.kind == Kind::Brewing {
            // счетчики варки живут в мире: стойка принимает вещи сама
            self.game.fill_stand(pos, &bin.slots, self.service);
            self.game.refresh_windows(&[pos]);
            return;
        }
        if let Some(holder) = Holder::of(self.game.kind_at(pos)) {
            self.game.store_holder(holder, pos, bin, self.service);
            return;
        }
        match Storage::of(self.game.kind_at(pos)) {
            Some(Storage::Hopper) => self.game.keep_hopper(pos, bin, self.service),
            Some(storage) => {
                let blocks = self.game.storage_blocks(storage, pos);
                self.game
                    .write_storage(storage, &blocks, &bin.slots, None, self.service);
            }
            None => {
                if let Some((at, entity)) = self.picked
                    && at == pos
                {
                    self.game.store_cargo(entity, bin.slots);
                }
            }
        }
    }

    fn gather(&mut self, pos: Pos, hopper: &mut Bin) -> bool {
        let data = &self.game.shared.world.blocks;
        let above = self.game.block(placement::offset(pos, UP));
        if data.has(above, flag::FULL_COLLISION)
            && !placement::tagged(data, "minecraft:does_not_block_hoppers", above)
        {
            return false;
        }
        // `getSuckAabb`: от чаши воронки до верха клетки над ней
        let [x, y, z] = [pos.0, pos.1, pos.2].map(f64::from);
        let bowl = ([x, y + 11.0 / 16.0, z], [x + 1.0, y + 2.0, z + 1.0]);
        self.take_drops(hopper, &[bowl])
    }
}

impl World<'_, '_, '_, '_> {
    fn cargo_bin(&mut self, pos: Pos) -> Option<Bin> {
        let found = self.game.cargo_at(pos);
        if found.is_empty() {
            return None;
        }
        let at = self.game.random.next_int_bounded(found.len() as i32);
        let entity = found[at as usize];
        self.game.unpack_cargo(entity);
        self.picked = Some((pos, entity));
        let items = self.game.cargo(entity)?.items.clone();
        Some(Bin::new(Kind::Plain, items))
    }

    /// Забирает первую из лежащих в этих коробках вещей, что помещается.
    fn take_drops(&mut self, into: &mut Bin, areas: &[([f64; 3], [f64; 3])]) -> bool {
        let mut near = Vec::new();
        for &(low, high) in areas {
            // предмет лежит не дальше своего размера от коробки
            let around = self.game.drops.around(
                [low[0] - 1.0, low[1] - 1.0, low[2] - 1.0],
                [high[0] + 1.0, high[1], high[2] + 1.0],
            );
            let drops = &self.game.drops;
            near.extend(around.into_iter().filter(|id| {
                drops.get(id).is_some_and(|d| {
                    let (min, max) = d.bounds();
                    (0..3).all(|a| min[a] < high[a] && max[a] > low[a])
                })
            }));
        }
        for id in near {
            let Some(stack) = self.game.drops.get(&id).map(|d| d.stack().clone()) else {
                continue;
            };
            match hopper::insert(self, into, stack, None, None) {
                None => {
                    if let Some(gone) = self.game.drops.remove(&id) {
                        self.game.forget_drop(id, &gone);
                    }
                    return true;
                }
                Some(left) => {
                    if let Some(drop) = self.game.drops.get_mut(&id) {
                        drop.set_count(left.count);
                    }
                }
            }
        }
        false
    }
}

impl Game<'_> {
    /// Кладет стопку в ящик клетки `pos` со стороны `side` (`HopperBlockEntity.addItem`).
    /// `None`, если ящика там нет, иначе влезла ли вещь.
    pub(super) fn push_into(
        &mut self,
        pos: Pos,
        stack: Stack,
        side: Pos,
        service: &ChunkService,
    ) -> Option<bool> {
        let mut world = World {
            game: self,
            service,
            picked: None,
        };
        let mut bin = world.bin(pos)?;
        let fits = hopper::insert(&world, &mut bin, stack, Some(side), None).is_none();
        if fits {
            world.store(pos, bin);
        }
        Some(fits)
    }

    /// `suckInItems` вагонетки с воронкой: из ящика в клетке `above`, а без него с пола.
    pub(super) fn fill_cargo(
        &mut self,
        entity: i32,
        above: Pos,
        areas: &[([f64; 3], [f64; 3])],
        service: &ChunkService,
    ) {
        let Some(items) = self.cargo(entity).map(|cargo| cargo.items.clone()) else {
            return;
        };
        let mut own = Bin::new(Kind::Plain, items);
        let mut world = World {
            game: self,
            service,
            picked: None,
        };
        let changed = match world.bin(above) {
            Some(mut source) => {
                let taken = hopper::pull(&world, &mut own, &mut source);
                if taken {
                    world.store(above, source);
                }
                taken
            }
            None => world.take_drops(&mut own, areas),
        };
        if changed {
            self.store_cargo(entity, own.slots);
        }
    }

    /// Блоки одного хранилища: у большого сундука два.
    pub(super) fn storage_blocks(&self, storage: Storage, pos: Pos) -> Vec<Pos> {
        if storage == Storage::Chest {
            self.chest_halves(pos)
        } else {
            vec![pos]
        }
    }

    /// Слоты хранилища для автоматики; добыча построек раскладывается при первом касании.
    pub(super) fn storage_slots(
        &mut self,
        storage: Storage,
        blocks: &[Pos],
        service: &ChunkService,
    ) -> Option<Vec<Option<Stack>>> {
        let mut slots = Vec::with_capacity(blocks.len() * storage.size());
        for &at in blocks {
            self.unpack_loot(at, storage.size(), service);
            let nbt = self.block_entity_at(at)?;
            let table = &self.shared.item_table;
            slots.extend(read_items(table, nbt.as_deref(), storage.size()));
        }
        Some(slots)
    }

    /// Записывает слоты хранилища; `cooldown` пишется в данные воронки.
    pub(super) fn write_storage(
        &mut self,
        storage: Storage,
        blocks: &[Pos],
        slots: &[Option<Stack>],
        cooldown: Option<i32>,
        service: &ChunkService,
    ) {
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(blocks[0]), |view| {
            for (&at, part) in blocks.iter().zip(slots.chunks(storage.size())) {
                write_items(&shared.item_table, view, at, part);
                if let Some(cooldown) = cooldown {
                    let mut fields = match view.block_entity(at).as_deref() {
                        Some(Tag::Compound(fields)) => fields.clone(),
                        _ => Vec::new(),
                    };
                    fields.retain(|(name, _)| name != "TransferCooldown");
                    fields.push(("TransferCooldown".to_string(), Tag::Int(cooldown)));
                    view.set_block_entity(at, Arc::new(Tag::Compound(fields)));
                }
                placement::contents_changed(&shared.world.blocks, view, at, random);
            }
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
            self.refresh_windows(blocks);
        }
    }

    /// Кладет в печь то, что принесла воронка.
    /// `Container.canPlaceItem` блока: берет ли место такую вещь, если остальные лежат как сказано.
    pub(super) fn may_place(
        &mut self,
        pos: Pos,
        slots: &[Option<Stack>],
        slot: usize,
        stack: &Stack,
        service: &ChunkService,
    ) -> bool {
        let mut world = World {
            game: self,
            service,
            picked: None,
        };
        let Some(kind) = world.bin(pos).map(|bin| bin.kind) else {
            return false;
        };
        let bin = Bin::new(kind, slots.to_vec());
        crate::hopper::accepts(&world, &bin, slot, stack)
    }

    pub(super) fn fill_furnace(
        &mut self,
        pos: Pos,
        slots: &[Option<Stack>],
        service: &ChunkService,
    ) {
        if !self.watch_furnace(pos) {
            return;
        }
        let shared = self.shared;
        if let Some(live) = self.furnaces.get_mut(&pos) {
            live.furnace.replace(slots, &shared.recipes);
        }
        self.save_furnace(pos, None, service);
        self.refresh_windows(&[pos]);
    }

    /// Воронка на этом месте; `None`, если ее чанк не готов.
    fn hopper_bin(&mut self, pos: Pos, service: &ChunkService) -> Option<Bin> {
        self.hoppers.add(pos);
        self.unpack_loot(pos, Storage::Hopper.size(), service);
        let nbt = self.block_entity_at(pos)?;
        let table = &self.shared.item_table;
        let size = Storage::Hopper.size();
        let watched = self.hoppers.watched.entry(pos).or_insert_with(|| {
            let cooldown = nbt.as_deref().and_then(|n| n.get("TransferCooldown"));
            Watched {
                cooldown: cooldown.and_then(Tag::as_int).unwrap_or(-1),
                ticked: 0,
                nbt: nbt.clone(),
                slots: read_items(table, nbt.as_deref(), size),
            }
        });
        if !same(&watched.nbt, &nbt) {
            watched.slots = read_items(table, nbt.as_deref(), size);
            watched.nbt = nbt;
        }
        let mut bin = Bin::new(Kind::Hopper, watched.slots.clone());
        bin.cooldown = watched.cooldown;
        bin.ticked = watched.ticked;
        Some(bin)
    }

    /// Запоминает паузу воронки и записывает слоты, если они сменились.
    fn keep_hopper(&mut self, pos: Pos, bin: Bin, service: &ChunkService) {
        let Some(watched) = self.hoppers.watched.get_mut(&pos) else {
            return;
        };
        watched.cooldown = bin.cooldown;
        watched.ticked = bin.ticked;
        if watched.slots == bin.slots {
            return;
        }
        let storage = Storage::Hopper;
        self.write_storage(storage, &[pos], &bin.slots, Some(bin.cooldown), service);
        let nbt = self.block_entity_at(pos).flatten();
        if let Some(watched) = self.hoppers.watched.get_mut(&pos) {
            watched.slots = bin.slots;
            watched.nbt = nbt;
        }
    }

    pub(super) fn tick_hoppers(&mut self, service: &ChunkService) {
        if !self.tuning.hoppers {
            return;
        }
        for pos in self.hoppers.order.clone() {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            let state = self.block(pos);
            let reg = &self.shared.world.blocks.reg;
            if self.kind_at(pos) != "hopper" {
                continue;
            }
            let facing = match reg.property(state, "facing") {
                Some("north") => DIRECTIONS[2],
                Some("south") => DIRECTIONS[3],
                Some("west") => DIRECTIONS[4],
                Some("east") => DIRECTIONS[5],
                _ => DOWN,
            };
            let enabled = reg.property(state, "enabled") == Some("true");
            let Some(mut bin) = self.hopper_bin(pos, service) else {
                continue;
            };
            let now = self.game_time;
            let mut world = World {
                game: self,
                service,
                picked: None,
            };
            hopper::tick(&mut world, pos, facing, enabled, &mut bin, now);
            self.keep_hopper(pos, bin, service);
        }
    }

    /// Блок сменился: воронки учитываются по месту.
    pub(super) fn note_hopper(&mut self, pos: Pos, hopper: bool) {
        if hopper {
            self.hoppers.add(pos);
        } else {
            self.hoppers.remove(pos);
        }
    }

    /// Воронки загруженного чанка начинают тикать.
    pub(super) fn wake_hoppers(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        let reg = &self.shared.world.blocks.reg;
        let Some(index) = reg.block_index("minecraft:hopper") else {
            return;
        };
        let info = reg.block(index);
        let first = info.first_state;
        let states = first..first + info.state_count as u16;
        let min_y = self.dimension.vert.min_y;
        // воронки ищутся только среди блок-сущностей: чанки приходят сотнями за тик
        let data = &cached.full.chunk;
        for cell in data.entity_cells() {
            if states.contains(&data.blocks[cell]) {
                let x = chunk.0 * 16 + (cell & 15) as i32;
                let z = chunk.1 * 16 + ((cell >> 4) & 15) as i32;
                self.hoppers.add((x, min_y + (cell >> 8) as i32, z));
            }
        }
    }

    /// Воронки выгруженных чанков забываются.
    pub(super) fn forget_hoppers(&mut self, chunks: &FxHashSet<ChunkPos>) {
        let gone: Vec<Pos> = self
            .hoppers
            .order
            .iter()
            .copied()
            .filter(|&pos| chunks.contains(&chunk_of_block(pos)))
            .collect();
        for pos in gone {
            self.hoppers.remove(pos);
        }
    }
}
