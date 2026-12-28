//! Козий рог (`InstrumentItem`): звук инструмента слышат все вокруг, рог на время остывает.

use super::Game;
use column_protocol::clientbound::play;
use column_protocol::wire::Reader;
use column_worldgen::nbt::Tag;

/// Источник звука: записи.
const RECORDS_SOURCE: i32 = 2;
const DEFAULT_HORN: &str = "minecraft:ponder_goat_horn";

impl Game<'_> {
    pub(super) fn blow_horn(&mut self, id: u64, slot: usize) -> bool {
        let table = &self.shared.item_table;
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let Some(stack) = player.inventory[slot].as_ref() else {
            return false;
        };
        if table.name(stack.item) != "minecraft:goat_horn" || player.combat.cooling(stack.item) {
            return false;
        }
        // название инструмента: из своих отличий стопки, иначе обычное для рога
        let named = table
            .component_type("minecraft:instrument")
            .and_then(|kind| match table.component(stack, kind) {
                (_, Some(Tag::String(name))) => Some(name.clone()),
                (Some(wire), _) => {
                    let number = Reader::new(wire).varint().ok()? - 1;
                    let mut entries = self.shared.registries.entries("instrument");
                    entries.find(|e| e.1 == number).map(|e| e.0.to_string())
                }
                _ => None,
            });
        let name = named.as_deref().unwrap_or(DEFAULT_HORN);
        let Some(horn) = self.shared.goods.horns.get(name) else {
            return false;
        };
        let (at, item) = (player.position, stack.item);
        let (volume, ticks) = (horn.range / 16.0, horn.ticks);
        let sound = horn.sound.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        player.combat.cool(item, ticks);
        let group = self.shared.item_table.name(item);
        player.out.packet(play::cooldown(group, ticks));
        // сам игрок слышит рог от своего клиента
        self.sound_from(at, &sound, RECORDS_SOURCE, volume, 1.0, Some(id));
        self.used_slot(id, slot);
        true
    }
}
