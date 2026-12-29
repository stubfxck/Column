//! `/item replace` (`ItemCommands`): кладет предмет или копию чужого в место хранилища или
//! игрока. Модификаторов предметов у сервера пока нет.

use crate::command::item_input::{self, ItemInput};
use crate::Shared;
use column_protocol::text::Text;

use super::{Dimensions, Found, Outcome, Source, containing, number, translate};
use crate::command::{Coords, ItemPlace, ItemSource};
use crate::furnace::Cooker;
use crate::game::actions::{HOTBAR, OFFHAND, chunk_of_block};
use crate::game::containers::{Storage, read_items, write_items};
use crate::game::holders::Holder;
use crate::game::{Game, Player};
use crate::items::Stack;
use crate::placement::{self, Pos};
use column_worldgen::service::ChunkService;

/// Где лежит место с этим номером у игрока (`Player.getSlot`).
#[derive(Clone, Copy)]
pub(super) enum Spot {
    Inventory(usize),
    Ender(usize),
    Cursor,
}

pub(super) fn spot(player: &Player, slot: u32) -> Option<Spot> {
    let at = slot as usize;
    let own = |at| Some(Spot::Inventory(at));
    match slot {
        0..9 => own(HOTBAR + at),
        9..36 => own(at),
        // ноги, поножи, грудь, голова
        36..40 => own(8 - (at - 36)),
        40 | 99 => own(OFFHAND),
        98 => own(HOTBAR + player.held),
        100..104 => own(8 - (at - 100)),
        200..227 => Some(Spot::Ender(at - 200)),
        499 => Some(Spot::Cursor),
        500..504 => own(1 + at - 500),
        _ => None,
    }
}

impl Spot {
    pub(super) fn get(self, player: &Player) -> &Option<Stack> {
        match self {
            Self::Inventory(at) => &player.inventory[at],
            Self::Ender(at) => &player.ender[at],
            Self::Cursor => &player.carried,
        }
    }

    pub(super) fn set(self, player: &mut Player, stack: Option<Stack>) {
        match self {
            Self::Inventory(at) => player.inventory[at] = stack,
            Self::Ender(at) => player.ender[at] = stack,
            Self::Cursor => player.carried = stack,
        }
    }
}

/// Как хранит предметы блок в этой клетке.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shelf {
    /// Список `Items`.
    Listed(usize),
    Furnace,
    Stand,
    Special(Holder),
}

impl Game<'_> {
    fn shelf_at(&self, pos: Pos) -> Option<Shelf> {
        let kind = self.kind_at(pos);
        match Storage::of(kind) {
            Some(Storage::EnderChest) => None,
            Some(storage) => Some(Shelf::Listed(storage.size())),
            None if Cooker::of(kind).is_some() => Some(Shelf::Furnace),
            None => match Holder::of(kind)? {
                Holder::Composter => None,
                Holder::Brewing => Some(Shelf::Stand),
                holder => Some(Shelf::Special(holder)),
            },
        }
    }

    /// Все места блока; `None`, если хранить ему негде или чанк не готов.
    pub(super) fn block_slots(&self, pos: Pos) -> Option<(Shelf, Vec<Option<Stack>>)> {
        let shelf = self.shelf_at(pos)?;
        let nbt = self.block_entity_at(pos)?;
        let table = &self.shared.item_table;
        let slots = match shelf {
            Shelf::Listed(size) => read_items(table, nbt.as_deref(), size),
            Shelf::Furnace => self.furnace_state(pos)?.items.to_vec(),
            Shelf::Stand => Holder::Brewing.read(table, nbt.as_deref()),
            Shelf::Special(holder) => holder.read(table, nbt.as_deref()),
        };
        Some((shelf, slots))
    }

    /// Кладет места блока обратно и будит все, что от них зависит.
    pub(super) fn store_block_slots(
        &mut self,
        pos: Pos,
        shelf: Shelf,
        slots: Vec<Option<Stack>>,
        service: &ChunkService,
    ) {
        match shelf {
            Shelf::Listed(_) => {
                let shared = self.shared;
                let random = &mut self.random;
                let result = service.edit(chunk_of_block(pos), |view| {
                    write_items(&shared.item_table, view, pos, &slots);
                    placement::contents_changed(&shared.world.blocks, view, pos, random);
                });
                if let Some(((), edited)) = result {
                    self.publish(edited);
                }
            }
            Shelf::Furnace => self.fill_furnace(pos, &slots, service),
            Shelf::Stand => self.fill_stand(pos, &slots, service),
            Shelf::Special(holder) => {
                if let Some(mut bin) = self.holder_bin(holder, pos, service) {
                    bin.slots = slots;
                    self.store_holder(holder, pos, bin, service);
                }
            }
        }
        self.refresh_windows(&[pos]);
    }
}

impl Shared {
    /// Стопка по доводу команды; значения компонентов уже проверены при разборе.
    pub(super) fn input_stack(&self, input: &ItemInput, count: i32) -> Option<Stack> {
        let id = self.registries.id("item", &input.name).ok()?;
        let mut stack = Stack::new(id, count);
        let ids = |registry: &str, name: &str| self.registries.id(registry, name).ok();
        for (name, value) in &input.components {
            let kind = self.item_table.component_kind(name)?;
            match value {
                Some(tag) => {
                    let value = item_input::encode(name, tag, &ids).ok()?;
                    self.item_table.set_component(&mut stack, kind, Some(value));
                }
                None => self.item_table.remove_component(&mut stack, kind),
            }
        }
        Some(stack)
    }
}

impl Dimensions<'_, '_> {
    pub(super) fn item_command(
        &mut self,
        source: &Source,
        target: ItemPlace,
        slot: u32,
        from: ItemSource,
    ) -> Outcome {
        // что класть, выясняется прежде, чем смотреть на цель
        let stack = match from {
            ItemSource::Item(item, count) => {
                let shared = self.shared;
                let Some(stack) = shared.input_stack(&item, count) else {
                    return Ok(0);
                };
                let most = shared.item_table.max_stack(&stack);
                if count > most {
                    let args = vec![shared.item_table.label(stack.item), number(most)];
                    return Err(translate("arguments.item.overstacked", args));
                }
                (stack.item != 0).then_some(stack)
            }
            ItemSource::Block(pos, from) => self.block_item(source, &pos, from)?,
            ItemSource::Entity(selector, from) => {
                let found = self.entities(source, &selector)?.remove(0);
                self.entity_item(&found, from)?
            }
        };
        let name = self.stack_name(stack.as_ref());
        match target {
            ItemPlace::Block(pos) => self.set_block_item(source, &pos, slot, stack, name),
            ItemPlace::Entities(selector) => {
                let found = self.entities(source, &selector)?;
                self.set_entity_items(source, &found, slot, stack, name)
            }
        }
    }

    pub(super) fn stack_name(&self, stack: Option<&Stack>) -> Text {
        let table = &self.shared.item_table;
        stack.map_or_else(|| table.label(0), |s| table.display_label(s))
    }

    fn block_item(
        &mut self,
        source: &Source,
        pos: &Coords,
        slot: u32,
    ) -> Result<Option<Stack>, Text> {
        let pos = containing(source.point(pos));
        self.loaded_area(source.game, pos, pos)?;
        let not = || {
            let args = vec![number(pos.0), number(pos.1), number(pos.2)];
            translate("commands.item.source.not_a_container", args)
        };
        let (_, slots) = self.games[source.game].block_slots(pos).ok_or_else(not)?;
        let found = slots.into_iter().nth(slot as usize);
        found.ok_or_else(|| {
            let args = vec![number(slot)];
            translate("commands.item.source.no_such_slot", args)
        })
    }

    fn entity_item(&self, found: &Found, slot: u32) -> Result<Option<Stack>, Text> {
        let missing = || {
            let args = vec![number(slot)];
            translate("commands.item.source.no_such_slot", args)
        };
        let game = &self.games[found.game];
        let player = found.mob.is_none().then(|| game.players.get(&found.id));
        let player = player.flatten().ok_or_else(missing)?;
        Ok(spot(player, slot).ok_or_else(missing)?.get(player).clone())
    }

    fn set_block_item(
        &mut self,
        source: &Source,
        pos: &Coords,
        slot: u32,
        stack: Option<Stack>,
        name: Text,
    ) -> Outcome {
        let pos = containing(source.point(pos));
        self.loaded_area(source.game, pos, pos)?;
        let service = self.services[source.game];
        let not = || {
            let args = vec![number(pos.0), number(pos.1), number(pos.2)];
            translate("commands.item.target.not_a_container", args)
        };
        let game = &mut self.games[source.game];
        let (shelf, mut slots) = game.block_slots(pos).ok_or_else(not)?;
        let Some(place) = slots.get_mut(slot as usize) else {
            let args = vec![number(slot)];
            return Err(translate("commands.item.target.no_such_slot", args));
        };
        *place = stack;
        game.store_block_slots(pos, shelf, slots, service);
        let args = vec![number(pos.0), number(pos.1), number(pos.2), name];
        self.report(source, translate("commands.item.block.set.success", args));
        Ok(1)
    }

    fn set_entity_items(
        &mut self,
        source: &Source,
        targets: &[Found],
        slot: u32,
        stack: Option<Stack>,
        name: Text,
    ) -> Outcome {
        let mut changed = Vec::new();
        for target in targets {
            if target.mob.is_some() {
                continue;
            }
            let game = &mut self.games[target.game];
            let Some(player) = game.players.get_mut(&target.id) else {
                continue;
            };
            let Some(place) = spot(player, slot) else {
                continue;
            };
            place.set(player, stack.clone());
            game.sync_inventory(target.id);
            changed.push(target);
        }
        let args = match changed.as_slice() {
            [] => {
                let args = vec![name, number(slot)];
                return Err(translate(
                    "commands.item.target.no_changed.known_item",
                    args,
                ));
            }
            [one] => vec![self.display(one), name],
            all => vec![number(all.len()), name],
        };
        let key = if changed.len() == 1 {
            "commands.item.entity.set.success.single"
        } else {
            "commands.item.entity.set.success.multiple"
        };
        self.report(source, translate(key, args));
        Ok(changed.len() as i32)
    }
}
