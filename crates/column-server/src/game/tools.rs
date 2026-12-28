//! Отладочная палка (`DebugStickItem`) и книга знаний (`KnowledgeBookItem`).

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkService;

use super::Game;
use super::actions::{HOTBAR, chunk_of_block};
use super::stats::Kind;
use crate::items::Stack;
use crate::placement::{self, Pos};

/// Предмет в `slot`, если это он.
fn holds<'a>(game: &'a Game<'_>, id: u64, slot: usize, name: &str) -> Option<&'a Stack> {
    let stack = game.players.get(&id)?.inventory[slot].as_ref()?;
    (game.shared.item_table.name(stack.item) == name).then_some(stack)
}

/// Следующее или прежнее значение по кругу; без текущего берется крайнее.
fn around<'a>(all: &[&'a str], current: Option<&str>, back: bool) -> &'a str {
    let at = current.and_then(|c| all.iter().position(|&v| v == c));
    let next = match (at, back) {
        (Some(at), false) => (at + 1) % all.len(),
        (Some(at), true) => (at + all.len() - 1) % all.len(),
        (None, false) => 0,
        (None, true) => all.len() - 1,
    };
    all[next]
}

impl Game<'_> {
    /// Держит ли игрок отладочную палку в главной руке: ей блоки не ломают.
    pub(super) fn wields_debug_stick(&self, id: u64) -> bool {
        let held = self.players.get(&id).map_or(0, |p| p.held);
        holds(self, id, HOTBAR + held, "minecraft:debug_stick").is_some()
    }

    /// Правая кнопка меняет значение выбранного свойства, левая выбирает свойство (`cycle` ложь).
    pub(super) fn debug_stick(
        &mut self,
        id: u64,
        slot: usize,
        pos: Pos,
        cycle: bool,
        service: &ChunkService,
    ) -> bool {
        let Some(stack) = holds(self, id, slot, "minecraft:debug_stick") else {
            return false;
        };
        if !self.may_use_master_blocks(id) {
            return false;
        }
        let back = self.players.get(&id).is_some_and(|p| p.sneaking);
        let table = &self.shared.item_table;
        let Some(kind) = table.component_type("minecraft:debug_stick_state") else {
            return false;
        };
        let mut chosen = match table.component_tag(stack, kind) {
            Some(Tag::Compound(fields)) => fields,
            _ => Vec::new(),
        };
        let shared = self.shared;
        let reg = &shared.world.blocks.reg;
        let state = self.block(pos);
        let info = reg.block_of(state);
        let names: Vec<&str> = info.properties.iter().map(|p| p.name.as_str()).collect();
        if names.is_empty() {
            let key = "item.minecraft.debug_stick.empty";
            self.overlay_text(id, Text::translate(key, vec![Text::literal(&info.name)]));
            return true;
        }
        let saved = chosen.iter().find(|f| f.0 == info.name);
        let saved = saved.and_then(|f| f.1.as_str());
        let saved = saved.and_then(|p| names.iter().find(|&&n| n == p).copied());
        let value = |state, name| reg.property(state, name).unwrap_or_default();
        let message = if cycle {
            let name = saved.unwrap_or(names[0]);
            let property = info.properties.iter().find(|p| p.name == name);
            let values = property.map(|p| p.values.iter().map(String::as_str).collect());
            let values: Vec<&str> = values.unwrap_or_default();
            let next = around(&values, Some(value(state, name)), back);
            let Some(new) = reg.with_property(state, name, next) else {
                return true;
            };
            let random = &mut self.random;
            let edited = service.edit(chunk_of_block(pos), |view| {
                placement::repaint(&shared.world.blocks, view, pos, new, random);
            });
            if let Some(((), edited)) = edited {
                self.publish(edited);
            }
            ("item.minecraft.debug_stick.update", name, value(new, name))
        } else {
            let name = around(&names, saved, back);
            chosen.retain(|f| f.0 != info.name);
            chosen.push((info.name.clone(), Tag::String(name.to_string())));
            let tag = Tag::Compound(chosen);
            let mut wire = Vec::new();
            column_worldgen::nbt::write_network(&tag, &mut wire);
            let held = self
                .players
                .get_mut(&id)
                .and_then(|p| p.inventory[slot].as_mut());
            if let Some(held) = held {
                shared
                    .item_table
                    .set_component(held, kind, Some((wire, tag)));
                self.send_inventory(id);
            }
            (
                "item.minecraft.debug_stick.select",
                name,
                value(state, name),
            )
        };
        let (key, name, value) = message;
        let args = vec![Text::literal(name), Text::literal(value)];
        self.overlay_text(id, Text::translate(key, args));
        true
    }

    fn overlay_text(&self, id: u64, text: Text) {
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::system_chat(&text, true));
        }
    }

    /// Щелчок книгой знаний: рецепты из нее открываются, книга тратится.
    pub(super) fn use_knowledge_book(&mut self, id: u64, slot: usize) -> bool {
        let Some(stack) = holds(self, id, slot, "minecraft:knowledge_book") else {
            return false;
        };
        let table = &self.shared.item_table;
        let list = table
            .component_type("minecraft:recipes")
            .and_then(|kind| table.component_tag(stack, kind));
        let names: Vec<String> = match list {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        let item = stack.item;
        self.consume(id, slot);
        if !names.is_empty() {
            self.award_recipes(id, &names);
            self.count_stat(id, Kind::Used, item, 1);
        }
        true
    }
}
