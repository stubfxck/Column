//! Окно стола зачарований: предложение по лежащей вещи и кнопка строки (`EnchantmentMenu`).

use column_protocol::clientbound::play;
use column_worldgen::random::Random;

use crate::advancements::Event;
use super::{Game, Screen, send_changes};
use crate::enchanting::{self, Offer};
use crate::menu::PLAYER_SLOTS;
use crate::stations::Stations;

impl Game<'_> {
    /// Пересчитывает предложение стола и досылает клиенту изменившиеся полоски.
    pub(super) fn offer_table(&mut self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(window) = &player.window else {
            return;
        };
        let Screen::Enchanting { pos, slots, .. } = &window.screen else {
            return;
        };
        let loot = &self.shared.loot;
        // зачаровывают только вещь без чар (`isEnchantable`)
        let item = slots[0]
            .as_ref()
            .filter(|s| loot.enchantments(s).is_empty())
            .map(|s| s.item);
        let seed = player.xp.seed();
        let offer = item.map_or_else(Offer::default, |item| {
            let blocks = &self.shared.world.blocks;
            let shelves = enchanting::bookshelves(blocks, pos[0], |at| self.block(at));
            enchanting::offer(loot, item, seed, shelves)
        });
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(window) = &mut player.window else {
            return;
        };
        let number = window.id;
        let Screen::Enchanting {
            offer: kept, data, ..
        } = &mut window.screen
        else {
            return;
        };
        *kept = offer;
        for (at, (known, value)) in data.iter_mut().zip(offer.data(seed)).enumerate() {
            if *known != Some(value) {
                *known = Some(value);
                player
                    .out
                    .packet(play::container_set_data(number, at as i16, value));
            }
        }
    }

    /// Щелчок по строке стола (`clickMenuButton`): тратит уровни и лазурит, накладывает чары.
    pub(super) fn enchant_at_table(&mut self, id: u64, button: i32) {
        let Some(row) = usize::try_from(button).ok().filter(|&row| row < 3) else {
            return;
        };
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(window) = &player.window else {
            return;
        };
        let Screen::Enchanting {
            pos, slots, offer, ..
        } = &window.screen
        else {
            return;
        };
        let (pos, cost, spent) = (pos[0], offer.costs[row], button + 1);
        let creative = player.creative();
        let lapis = slots[1].as_ref().map_or(0, |s| s.count);
        let poor = player.xp.level < spent || player.xp.level < cost;
        let Some(item) = slots[0].clone() else {
            return;
        };
        if cost <= 0 || (!creative && (lapis < spent || poor)) {
            return;
        }
        let loot = &self.shared.loot;
        let chosen = enchanting::chosen(loot, item.item, player.xp.seed(), row, cost);
        if chosen.is_empty() {
            return;
        }
        let mut enchanted = item;
        // книга становится зачарованной, свое имя она не теряет
        if enchanted.item == loot.book() {
            enchanted.item = loot.enchanted_book();
        }
        let stations = Stations {
            items: &self.shared.item_table,
            loot,
            language: &self.shared.language,
        };
        stations.set_enchantments(&mut enchanted, &chosen);

        let seed = self.random.next_int();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.xp.add_levels(-spent);
        player.xp.reseed(seed);
        self.achieve(id, Event::Enchanted);
        self.award_custom(id, "enchant_item", 1);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(window) = &mut player.window else {
            return;
        };
        let Screen::Enchanting { slots, .. } = &mut window.screen else {
            return;
        };
        slots[0] = Some(enchanted);
        if !creative {
            slots[1] = slots[1].take().filter(|s| s.count > spent).map(|mut s| {
                s.count -= spent;
                s
            });
        }
        let mut shown = slots.to_vec();
        shown.extend_from_slice(&player.inventory[super::MAIN..super::MAIN + PLAYER_SLOTS]);
        send_changes(window, &player.out, &player.carried, &shown);
        self.offer_table(id);
        let pitch = self.random.next_float() * 0.1 + 0.9;
        self.block_sound_pitched(pos, "block.enchantment_table.use", pitch);
    }
}
