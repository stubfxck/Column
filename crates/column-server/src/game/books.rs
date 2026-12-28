//! Книги: правка и подписание (`ServerGamePacketListenerImpl.handleEditBook`), чтение
//! подписанной (`ServerPlayer.openItemGui`), кафедра (`LecternBlock`, `LecternBlockEntity`).

use super::Game;
use super::actions::{HOTBAR, OFFHAND, chunk_of_block};
use super::containers::BLOCKS_SOURCE;
use super::holders::Holder;
use super::survival::ADVENTURE;
use crate::items::{Items, Stack};
use crate::placement::{self, Pos};
use column_protocol::clientbound::play;
use column_protocol::serverbound::EditBook;
use column_protocol::wire::{Reader, Writer};
use column_worldgen::features::level::BlockView;
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkService;
use std::sync::Arc;

/// Ячейка второй руки в нумерации клиента.
const CLIENT_OFFHAND: i32 = 40;
/// Событие уровня: на кафедре перелистнули страницу.
const PAGE_TURNED: i32 = 1043;
/// Сколько тиков кафедра подает сигнал после перелистывания.
const PAGE_PULSE: i32 = 2;
/// Свое поле кафедры: сколько страниц в лежащей книге, чтобы компаратору не разбирать ее.
pub(crate) const PAGE_COUNT: &str = "PageCount";

impl Game<'_> {
    /// Клиент прислал страницы: без названия книга остается с пером, с названием подписана.
    pub(super) fn edit_book(&mut self, id: u64, edit: &EditBook) {
        let slot = match edit.slot {
            slot @ 0..=8 => HOTBAR + slot as usize,
            CLIENT_OFFHAND => OFFHAND,
            _ => return,
        };
        let table = &self.shared.item_table;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(stack) = &mut player.inventory[slot] else {
            return;
        };
        if table.name(stack.item) != "minecraft:writable_book" {
            return;
        }
        match &edit.title {
            None => write_pages(table, stack, &edit.pages),
            Some(title) => {
                let Some(written) = table.id("minecraft:written_book") else {
                    return;
                };
                write_pages(table, stack, &[]);
                stack.item = written;
                let book = Book {
                    title: title.clone(),
                    author: player.name.clone(),
                    generation: 0,
                    pages: edit
                        .pages
                        .iter()
                        .map(|p| Tag::String(p.as_str().into()))
                        .collect(),
                };
                book.put(table, stack);
            }
        }
        self.send_inventory(id);
    }

    /// Щелчок подписанной книгой открывает ее у клиента.
    pub(super) fn open_written_book(&mut self, id: u64, hand: i32, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = player.inventory[slot].as_ref();
        if held.is_none_or(|s| self.shared.item_table.name(s.item) != "minecraft:written_book") {
            return false;
        }
        player.out.packet(play::open_book(hand));
        self.used_slot(id, slot);
        true
    }
}

/// Кафедра: книга на ней, открытая страница и сигнал перелистывания.
impl Game<'_> {
    /// Щелчок по кафедре. `true`, если он потрачен на нее.
    pub(super) fn use_lectern(&mut self, id: u64, pos: Pos, service: &ChunkService) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = HOTBAR + player.held;
        let holding = player.inventory[held].is_some() || player.inventory[OFFHAND].is_some();
        if self.kind_at(pos) != "lectern" || player.sneaking && holding {
            return false;
        }
        if self.lectern_book(pos).is_some() {
            self.open_lectern_window(id, pos);
            self.award_custom(id, "interact_with_lectern", 1);
            return true;
        }
        let table = &self.shared.item_table;
        let name = player.inventory[held].as_ref().map(|s| table.name(s.item));
        match name {
            Some("minecraft:writable_book" | "minecraft:written_book") => {
                self.place_book(id, held, pos, service);
                true
            }
            name => name.is_none(),
        }
    }

    fn place_book(&mut self, id: u64, slot: usize, pos: Pos, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.game_mode == ADVENTURE {
            return;
        }
        let creative = player.creative();
        let Some(stack) = &mut player.inventory[slot] else {
            return;
        };
        let mut book = stack.clone();
        book.count = 1;
        if !creative {
            stack.count -= 1;
            if stack.count == 0 {
                player.inventory[slot] = None;
            }
        }
        self.send_inventory(id);
        self.store_lectern(pos, Some(&book), 0, false, service);
        let at = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        self.sound_from(at, "minecraft:item.book.put", BLOCKS_SOURCE, 1.0, 1.0, None);
    }

    pub(super) fn lectern_book(&self, pos: Pos) -> Option<Stack> {
        let nbt = self.block_entity_at(pos).flatten()?;
        let (_, book) = self.shared.item_table.read(nbt.get("Book")?)?;
        Some(book)
    }

    pub(super) fn lectern_page(&self, pos: Pos) -> i32 {
        let nbt = self.block_entity_at(pos).flatten();
        nbt.and_then(|n| n.get("Page").and_then(Tag::as_int))
            .unwrap_or(0)
    }

    /// Кнопки окна: назад, вперед, забрать книгу, перейти на страницу.
    pub(super) fn lectern_button(
        &mut self,
        id: u64,
        pos: Pos,
        button: i32,
        service: &ChunkService,
    ) {
        let Some(book) = self.lectern_book(pos) else {
            return;
        };
        let page = self.lectern_page(pos);
        let wanted = match button {
            1 => page - 1,
            2 => page.saturating_add(1),
            3 => {
                if self
                    .players
                    .get(&id)
                    .is_some_and(|p| p.game_mode != ADVENTURE)
                {
                    self.store_lectern(pos, None, 0, false, service);
                    self.give(id, book);
                }
                return;
            }
            n if n >= 100 => n - 100,
            _ => return,
        };
        let last = page_count(&self.shared.item_table, &book).max(1) - 1;
        let wanted = wanted.clamp(0, last);
        if wanted == page {
            return;
        }
        self.store_lectern(pos, Some(&book), wanted, true, service);
        self.send_lectern_page(pos, wanted);
    }

    /// Записывает кафедру и меняет ее состояние: есть ли книга и идет ли сигнал.
    fn store_lectern(
        &mut self,
        pos: Pos,
        book: Option<&Stack>,
        page: i32,
        turned: bool,
        service: &ChunkService,
    ) {
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            let data = &shared.world.blocks;
            let table = &shared.item_table;
            let state = view.get(pos.0, pos.1, pos.2);
            let mut fields = match view.block_entity(pos).as_deref() {
                Some(Tag::Compound(fields)) => fields.clone(),
                _ => Vec::new(),
            };
            fields.retain(|f| !matches!(f.0.as_str(), "Book" | "Page" | PAGE_COUNT));
            if let Some(book) = book {
                let stored = match table.write(0, book) {
                    Tag::Compound(item) => {
                        Tag::Compound(item.into_iter().filter(|f| f.0 != "Slot").collect())
                    }
                    other => other,
                };
                fields.push(("Book".to_string(), stored));
                fields.push(("Page".to_string(), Tag::Int(page)));
                let count = page_count(table, book);
                fields.push((PAGE_COUNT.to_string(), Tag::Int(count)));
            }
            view.set_block_entity(pos, Arc::new(Tag::Compound(fields)));
            let with = |state, property: &str, on: bool| {
                let value = if on { "true" } else { "false" };
                data.reg
                    .with_property(state, property, value)
                    .unwrap_or(state)
            };
            let new = with(with(state, "has_book", book.is_some()), "powered", turned);
            if new != state {
                placement::replace(data, view, pos, new, random);
            }
            if turned {
                placement::schedule(data, view, new, pos, PAGE_PULSE);
                view.level_event(pos, PAGE_TURNED, 0);
            }
            placement::contents_changed(data, view, pos, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }
}

/// Сколько страниц в книге.
pub(crate) fn page_count(table: &Items, stack: &Stack) -> i32 {
    let listed = |kind: &str, after_generation: bool| {
        let kind = table.component_type(kind)?;
        match table.component(stack, kind) {
            (Some(wire), _) => {
                let list = if after_generation {
                    split(wire)?.2
                } else {
                    wire
                };
                Reader::new(list).varint().ok()
            }
            (None, saved) => match saved?.get("pages") {
                Some(Tag::List(pages)) => Some(pages.len() as i32),
                _ => None,
            },
        }
    };
    listed("minecraft:written_book_content", true)
        .or_else(|| listed("minecraft:writable_book_content", false))
        .unwrap_or(0)
}

/// Резная книжная полка (`ChiseledBookShelfBlock`): два ряда по три ячейки на лицевой грани.
impl Game<'_> {
    /// Щелчок по полке кладет книгу в ячейку под прицелом или забирает из нее.
    pub(super) fn use_bookshelf(
        &mut self,
        id: u64,
        pos: Pos,
        face: i32,
        cursor: [f32; 3],
        service: &ChunkService,
    ) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held = HOTBAR + player.held;
        let holding = player.inventory[held].is_some() || player.inventory[OFFHAND].is_some();
        if self.kind_at(pos) != "chiseled_book_shelf" || player.sneaking && holding {
            return false;
        }
        let creative = player.creative();
        let in_hand = player.inventory[held].as_ref().map(|s| s.item);
        let state = self.block(pos);
        let facing = self.shared.world.blocks.reg.property(state, "facing");
        let [x, y, z] = cursor;
        let across = match (face, facing) {
            (2, Some("north")) => 1.0 - x,
            (3, Some("south")) => x,
            (4, Some("west")) => z,
            (5, Some("east")) => 1.0 - z,
            _ => return false,
        };
        let row = usize::from(1.0 - y >= 0.5);
        let slot = row * 3 + ((across * 16.0 / (16.0 / 3.0)).floor() as usize).min(2);
        let Some(mut bin) = self.holder_bin(Holder::Bookshelf, pos, service) else {
            return false;
        };
        let table = &self.shared.item_table;
        let name = in_hand.map(|item| table.name(item));
        let book = matches!(
            name,
            Some(
                "minecraft:book"
                    | "minecraft:written_book"
                    | "minecraft:enchanted_book"
                    | "minecraft:writable_book"
                    | "minecraft:knowledge_book"
            )
        );
        let at = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        match (bin.slots[slot].take(), book) {
            (None, true) => {
                let Some(player) = self.players.get_mut(&id) else {
                    return true;
                };
                let Some(stack) = &mut player.inventory[held] else {
                    return true;
                };
                let mut placed = stack.clone();
                placed.count = 1;
                if !creative {
                    stack.count -= 1;
                    if stack.count == 0 {
                        player.inventory[held] = None;
                    }
                }
                let enchanted =
                    self.shared.item_table.name(placed.item) == "minecraft:enchanted_book";
                let sound = if enchanted {
                    "minecraft:block.chiseled_bookshelf.insert.enchanted"
                } else {
                    "minecraft:block.chiseled_bookshelf.insert"
                };
                bin.slots[slot] = Some(placed);
                self.send_inventory(id);
                self.store_holder(Holder::Bookshelf, pos, bin, service);
                self.sound_from(at, sound, BLOCKS_SOURCE, 1.0, 1.0, None);
                true
            }
            (Some(found), _) => {
                let enchanted = table.name(found.item) == "minecraft:enchanted_book";
                let sound = if enchanted {
                    "minecraft:block.chiseled_bookshelf.pickup.enchanted"
                } else {
                    "minecraft:block.chiseled_bookshelf.pickup"
                };
                self.store_holder(Holder::Bookshelf, pos, bin, service);
                self.sound_from(at, sound, BLOCKS_SOURCE, 1.0, 1.0, None);
                self.give(id, found);
                true
            }
            // пустая ячейка съедает щелчок пустой рукой и пропускает щелчок вещью
            (None, false) => name.is_none(),
        }
    }
}

/// Страницы книги с пером; без страниц компонент возвращается к обычному.
fn write_pages(table: &Items, stack: &mut Stack, pages: &[String]) {
    let Some(kind) = table.component_type("minecraft:writable_book_content") else {
        return;
    };
    let value = (!pages.is_empty()).then(|| {
        let mut w = Writer::new();
        w.varint(pages.len() as i32);
        for page in pages {
            w.string(page);
            w.bool(false);
        }
        let list = pages
            .iter()
            .map(|page| filtered(Tag::String(page.as_str().into())))
            .collect();
        let tag = Tag::Compound(vec![("pages".to_string(), Tag::List(list))]);
        (w.into_vec(), tag)
    });
    table.set_component(stack, kind, value);
}

/// `Filterable` без отфильтрованного варианта.
fn filtered(raw: Tag) -> Tag {
    Tag::Compound(vec![("raw".to_string(), raw)])
}

/// Содержимое подписанной книги (`WrittenBookContent`).
pub(crate) struct Book {
    pub title: String,
    pub author: String,
    pub generation: i32,
    pub pages: Vec<Tag>,
}

impl Book {
    pub fn put(&self, table: &Items, stack: &mut Stack) {
        let Some(kind) = table.component_type("minecraft:written_book_content") else {
            return;
        };
        let mut w = Writer::new();
        w.string(&self.title);
        w.bool(false);
        w.string(&self.author);
        w.varint(self.generation);
        w.varint(self.pages.len() as i32);
        for page in &self.pages {
            w.nbt(page);
            w.bool(false);
        }
        w.bool(true);
        let pages = self.pages.iter().cloned().map(filtered).collect();
        let mut fields = vec![
            (
                "title".to_string(),
                filtered(Tag::String(self.title.as_str().into())),
            ),
            (
                "author".to_string(),
                Tag::String(self.author.as_str().into()),
            ),
            ("pages".to_string(), Tag::List(pages)),
            ("resolved".to_string(), Tag::Byte(1)),
        ];
        if self.generation > 0 {
            fields.push(("generation".to_string(), Tag::Int(self.generation)));
        }
        table.set_component(stack, kind, Some((w.into_vec(), Tag::Compound(fields))));
    }
}

/// Поколение подписанной книги: 0 оригинал, 1 копия, дальше копии копий.
pub(crate) fn generation(table: &Items, stack: &Stack) -> Option<i32> {
    let kind = table.component_type("minecraft:written_book_content")?;
    match table.component(stack, kind) {
        (Some(wire), _) => Some(split(wire)?.1),
        (None, saved) => Some(saved?.get("generation").and_then(Tag::as_int).unwrap_or(0)),
    }
}

/// Сетевой вид: то, что до поколения, само поколение и остальное.
fn split(wire: &[u8]) -> Option<(&[u8], i32, &[u8])> {
    let mut r = Reader::new(wire);
    r.string(32).ok()?;
    if r.bool().ok()? {
        r.string(32).ok()?;
    }
    r.string(32767).ok()?;
    let head = wire.len() - r.remaining();
    let generation = r.varint().ok()?;
    let tail = wire.len() - r.remaining();
    Some((&wire[..head], generation, &wire[tail..]))
}

/// `craftCopy`: то же содержимое следующим поколением.
pub(crate) fn advance(table: &Items, stack: &mut Stack) -> Option<()> {
    let next = generation(table, stack)? + 1;
    let kind = table.component_type("minecraft:written_book_content")?;
    for (found, value) in &mut stack.components.added {
        if *found == kind {
            let (head, _, tail) = split(value)?;
            let mut w = Writer::new();
            w.bytes(head);
            w.varint(next);
            w.bytes(tail);
            *value = w.into_vec();
        }
    }
    if let Some(Tag::Compound(fields)) = stack.saved.as_deref() {
        let mut fields = fields.clone();
        let book = fields
            .iter_mut()
            .find(|f| f.0 == "minecraft:written_book_content");
        if let Some((_, Tag::Compound(book))) = book {
            book.retain(|f| f.0 != "generation");
            book.push(("generation".to_string(), Tag::Int(next)));
        }
        stack.saved = Some(Arc::new(Tag::Compound(fields)));
    }
    Some(())
}
