//! `/loot` (`LootCommand`): разыгрывает таблицу добычи у источника и отдает вещи в место
//! назначения.

use column_protocol::text::Text;
use column_worldgen::random::Random;

use super::item::{Shelf, spot};
use super::{Dimensions, Found, Other, Outcome, Source, containing, number, translate};
use crate::command::{Coords, LootSource, LootTarget, LootTool};
use crate::furnace::Cooker;
use crate::game::actions::{HOTBAR, OFFHAND};
use crate::game::containers::add_to_inventory;
use crate::items::Stack;
use crate::loot::{Broken, Held, Scene};
use crate::placement::Pos;

/// Что выпало и из какой таблицы; имя есть только там, где ваниль называет его в ответе.
type Drawn = (Vec<Stack>, Option<String>);

impl Dimensions<'_, '_> {
    pub(super) fn loot_command(
        &mut self,
        source: &Source,
        target: LootTarget,
        from: LootSource,
    ) -> Outcome {
        let (drops, table) = self.drawn(source, from)?;
        let used = match target {
            LootTarget::Entities {
                targets,
                slot,
                count,
            } => {
                let found = self.entities(source, &targets)?;
                let count = count.unwrap_or(drops.len() as i32);
                self.loot_to_entities(&found, slot, count, &drops)
            }
            LootTarget::Block { pos, slot, count } => {
                let count = count.unwrap_or(drops.len() as i32);
                self.loot_to_block(source, &pos, slot, count, &drops)?
            }
            LootTarget::Insert(pos) => self.loot_into(source, &pos, &drops)?,
            LootTarget::Give(players) => {
                let found = self.players(source, &players)?;
                self.loot_to_players(&found, &drops)
            }
            LootTarget::Spawn(at) => {
                let at = source.point(&at);
                let game = &mut self.games[source.game];
                for stack in &drops {
                    let mut side = || game.random.next_double() * 0.2 - 0.1;
                    let velocity = [side(), 0.2, side()];
                    game.drop_item(at, velocity, stack.clone(), 10);
                }
                drops.into_iter().map(Some).collect()
            }
        };
        let mut args = match used.as_slice() {
            [one] => {
                let count = one.as_ref().map_or(0, |s| s.count);
                let item = one.as_ref().map_or(0, |s| s.item);
                vec![number(count), self.shared.item_table.label(item)]
            }
            all => vec![number(all.len())],
        };
        let mut key = if used.len() == 1 {
            "commands.drop.success.single".to_string()
        } else {
            "commands.drop.success.multiple".to_string()
        };
        if let Some(table) = table {
            args.push(Text::literal(table));
            key.push_str("_with_table");
        }
        self.tell(source, translate(&key, args));
        Ok(used.len() as i32)
    }

    fn drawn(&mut self, source: &Source, from: LootSource) -> Result<Drawn, Text> {
        let shared = self.shared;
        let seed = shared.world.seed;
        match from {
            LootSource::Table(table) => {
                let game = &self.games[source.game];
                let scene = Scene {
                    biome: game.biome_at(containing(source.position)),
                    open_water: None,
                    slain: None,
                };
                let drops = shared.loot.unroll(&shared.item_table, &table, scene, seed);
                Ok((drops.unwrap_or_default(), None))
            }
            LootSource::Fish { table, pos, tool } => {
                let pos = containing(source.point(&pos));
                self.loaded_area(source.game, pos, pos)?;
                // чары инструмента таблицы рыбалки не спрашивают, нужна только проверка руки
                self.tool(source, &tool)?;
                let scene = Scene {
                    biome: self.games[source.game].biome_at(pos),
                    open_water: Some(false),
                    slain: None,
                };
                let drops = shared.loot.unroll(&shared.item_table, &table, scene, seed);
                Ok((drops.unwrap_or_default(), None))
            }
            LootSource::Kill(target) => {
                let found = self.entities(source, &target)?.remove(0);
                self.kill_loot(source, &found)
            }
            LootSource::Mine { pos, tool } => {
                let pos = containing(source.point(&pos));
                self.loaded_area(source.game, pos, pos)?;
                let held = self.tool(source, &tool)?;
                self.mine_loot(source, pos, held)
            }
        }
    }

    /// Чем ломают: названный предмет или то, что в руке у исполнителя.
    fn tool(&mut self, source: &Source, tool: &LootTool) -> Result<Held, Text> {
        let shared = self.shared;
        let offhand = match tool {
            LootTool::Bare => return Ok(Held::default()),
            LootTool::Item(name) => {
                return Ok(Held {
                    item: shared.registries.id("item", name).ok(),
                    enchantments: Vec::new(),
                });
            }
            LootTool::Mainhand => false,
            LootTool::Offhand => true,
        };
        if source.entity.is_none() {
            return Err(translate("permissions.requires.entity", Vec::new()));
        }
        let player = source.player.and_then(|id| {
            let players = &self.games[source.game].players;
            players.get(&id)
        });
        // в руках существ сервер предметы не держит
        let stack = player.and_then(|p| {
            let slot = if offhand { OFFHAND } else { HOTBAR + p.held };
            p.inventory[slot].as_ref()
        });
        Ok(Held {
            item: stack.map(|s| s.item),
            enchantments: stack.map_or_else(Vec::new, |s| shared.loot.enchantments(s)),
        })
    }

    fn kill_loot(&mut self, source: &Source, found: &Found) -> Result<Drawn, Text> {
        let shared = self.shared;
        let seed = shared.world.seed;
        let missing = |this: &Self| {
            let args = vec![this.display(found)];
            translate("commands.drop.no_loot_table.entity", args)
        };
        let Some((entity, Other::Mob(kind))) = found.mob else {
            let table = match found.mob {
                Some((_, Other::Object(_))) => return Err(missing(self)),
                Some(_) => "minecraft:entities/ender_dragon",
                None => "minecraft:entities/player",
            };
            let scene = Scene {
                biome: self.games[source.game].biome_at(containing(source.position)),
                open_water: None,
                slain: None,
            };
            let drops = shared.loot.unroll(&shared.item_table, table, scene, seed);
            let drops = drops.ok_or_else(|| missing(self))?;
            return Ok((drops, Some(table.to_string())));
        };
        let held = self.tool(source, &LootTool::Mainhand).unwrap_or_default();
        let kind = shared.kinds.get(kind);
        let Some(table) = kind.loot.as_deref().filter(|t| shared.loot.has(t)) else {
            return Err(missing(self));
        };
        let mob = self.games[found.game].mobs.get(&entity);
        let Some(mob) = mob else {
            return Err(missing(self));
        };
        let slain = mob.slain(kind, source.player.is_some(), held.enchantments);
        let drops = shared.loot.slay(&shared.item_table, table, &slain, seed);
        let drops = drops.into_iter().map(|(mut stack, smelt)| {
            if smelt && let Some(cooked) = shared.recipes.cooking(Cooker::Furnace, &stack) {
                let count = stack.count;
                stack = cooked.result.clone();
                stack.count = count;
            }
            stack
        });
        let table = match table.split_once(':') {
            Some(_) => table.to_string(),
            None => format!("minecraft:{table}"),
        };
        Ok((drops.collect(), Some(table)))
    }

    fn mine_loot(&mut self, source: &Source, pos: Pos, held: Held) -> Result<Drawn, Text> {
        let shared = self.shared;
        let game = &self.games[source.game];
        let data = &shared.world.blocks;
        let state = game.block(pos);
        let name = data.reg.name(state);
        let Some(table) = shared.loot.block_table_of(name) else {
            let path = name.strip_prefix("minecraft:").unwrap_or(name);
            let block = translate(&format!("block.minecraft.{path}"), Vec::new());
            let args = vec![block];
            return Err(translate("commands.drop.no_loot_table.block", args));
        };
        let nbt = game.block_entity_at(pos).flatten();
        let broken = Broken {
            data,
            state,
            above: game.block((pos.0, pos.1 + 1, pos.2)),
            below: game.block((pos.0, pos.1 - 1, pos.2)),
            by: (source.entity.is_some() || held.item.is_some()).then_some(&held),
            explosion: None,
            nbt: nbt.as_deref(),
        };
        let drops = shared
            .loot
            .break_block(&shared.item_table, &broken, shared.world.seed);
        Ok((drops, Some(table.to_string())))
    }

    fn loot_to_entities(
        &mut self,
        targets: &[Found],
        slot: u32,
        count: i32,
        drops: &[Stack],
    ) -> Vec<Option<Stack>> {
        let mut used = Vec::new();
        for target in targets {
            if target.mob.is_some() {
                continue;
            }
            let game = &mut self.games[target.game];
            let Some(player) = game.players.get_mut(&target.id) else {
                continue;
            };
            // мест у игрока не дальше нескольких сотен, остальное проверять незачем
            for i in 0..count.min(1000) {
                let Some(place) = spot(player, slot.saturating_add(i as u32)) else {
                    continue;
                };
                let stack = drops.get(i as usize).cloned();
                place.set(player, stack.clone());
                used.push(stack);
            }
            game.sync_inventory(target.id);
        }
        used
    }

    fn loot_to_block(
        &mut self,
        source: &Source,
        pos: &Coords,
        start: u32,
        count: i32,
        drops: &[Stack],
    ) -> Result<Vec<Option<Stack>>, Text> {
        let (pos, shelf, mut slots) = self.loot_container(source, pos)?;
        if start as usize >= slots.len() {
            let args = vec![number(start)];
            return Err(translate("commands.item.target.no_such_slot", args));
        }
        let service = self.services[source.game];
        let game = &mut self.games[source.game];
        let mut used = Vec::new();
        let places = (start as usize..slots.len()).take(count.max(0) as usize);
        for (i, at) in places.enumerate() {
            let stack = drops.get(i).cloned();
            let fits = match &stack {
                Some(stack) => game.may_place(pos, &slots, at, stack, service),
                None => shelf != Shelf::Furnace || at != 2,
            };
            if fits {
                slots[at] = stack.clone();
                used.push(stack);
            }
        }
        game.store_block_slots(pos, shelf, slots, service);
        Ok(used)
    }

    /// `loot insert`: докладывает к таким же стопкам и занимает пустые места.
    fn loot_into(
        &mut self,
        source: &Source,
        pos: &Coords,
        drops: &[Stack],
    ) -> Result<Vec<Option<Stack>>, Text> {
        let (pos, shelf, mut slots) = self.loot_container(source, pos)?;
        let shared = self.shared;
        let service = self.services[source.game];
        let game = &mut self.games[source.game];
        let mut used = Vec::new();
        for drop in drops {
            let mut rest = drop.clone();
            let max = shared.item_table.max_stack(&rest);
            let mut changed = false;
            for at in 0..slots.len() {
                if rest.count == 0 {
                    break;
                }
                if !game.may_place(pos, &slots, at, &rest, service) {
                    continue;
                }
                match &mut slots[at] {
                    None => {
                        slots[at] = Some(rest.clone());
                        rest.count = 0;
                        changed = true;
                    }
                    Some(held) if held.same(&rest) && held.count <= max => {
                        let moved = rest.count.min(max - held.count);
                        rest.count -= moved;
                        held.count += moved;
                        changed = true;
                    }
                    Some(_) => {}
                }
            }
            if changed {
                used.push(Some(drop.clone()));
            }
        }
        game.store_block_slots(pos, shelf, slots, service);
        Ok(used)
    }

    fn loot_container(
        &self,
        source: &Source,
        pos: &Coords,
    ) -> Result<(Pos, Shelf, Vec<Option<Stack>>), Text> {
        let pos = containing(source.point(pos));
        self.loaded_area(source.game, pos, pos)?;
        let Some((shelf, slots)) = self.games[source.game].block_slots(pos) else {
            let args = vec![number(pos.0), number(pos.1), number(pos.2)];
            return Err(translate("commands.item.target.not_a_container", args));
        };
        Ok((pos, shelf, slots))
    }

    fn loot_to_players(&mut self, targets: &[Found], drops: &[Stack]) -> Vec<Option<Stack>> {
        let mut used = Vec::new();
        for drop in drops {
            for target in targets {
                let game = &mut self.games[target.game];
                let Some(player) = game.players.get_mut(&target.id) else {
                    continue;
                };
                let left = add_to_inventory(&game.shared.item_table, player, drop);
                if left < drop.count || player.creative() {
                    used.push(Some(drop.clone()));
                }
            }
        }
        for target in targets {
            self.games[target.game].sync_inventory(target.id);
        }
        used
    }
}
