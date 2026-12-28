//! Книга рецептов игрока (`ServerRecipeBook`) и выкладка рецепта по щелчку
//! (`ServerPlaceRecipe`).

use std::collections::{BTreeMap, BTreeSet};

use column_protocol::clientbound::play;
use column_protocol::wire::Writer;

use super::actions::{HOTBAR, MAIN};
use super::containers::{Screen, add_to_inventory, add_to_slots};
use super::*;
use crate::furnace::{self, Cooker};
use crate::items::Stack;
use crate::recipes::{Book, BookEntry, Layout};

/// Открытые рецепты и переключатели книги.
#[derive(Default)]
pub(super) struct RecipeBook {
    known: BTreeSet<String>,
    /// Новые: книга их подсвечивает, пока игрок не посмотрит.
    highlight: BTreeSet<String>,
    /// Открыта ли книга и включен ли отбор: верстак, печь, доменная печь, коптильня.
    settings: [(bool, bool); 4],
}

/// Поля переключателей в данных игрока, в том же порядке.
const SETTINGS: [(&str, &str); 4] = [
    ("isGuiOpen", "isFilteringCraftable"),
    ("isFurnaceGuiOpen", "isFurnaceFilteringCraftable"),
    (
        "isBlastingFurnaceGuiOpen",
        "isBlastingFurnaceFilteringCraftable",
    ),
    ("isSmokerGuiOpen", "isSmokerFilteringCraftable"),
];

/// Окно, в котором можно выложить рецепт.
#[derive(Clone, Copy)]
enum Grid {
    /// Сетка крафта: сторона и открыт ли верстак.
    Craft {
        side: usize,
    },
    Furnace {
        pos: Pos,
        cooker: Cooker,
    },
}

impl RecipeBook {
    pub(super) fn knows(&self, recipe: &str) -> bool {
        self.known.contains(recipe)
    }

    pub(super) fn known(&self) -> &BTreeSet<String> {
        &self.known
    }

    pub(super) fn load(&mut self, data: &Tag) {
        let Some(book) = data.get("recipeBook") else {
            return;
        };
        for (setting, (open, filtering)) in self.settings.iter_mut().zip(SETTINGS) {
            let flag = |name| book.get(name).and_then(Tag::as_int) == Some(1);
            *setting = (flag(open), flag(filtering));
        }
        let names = |key| -> BTreeSet<String> {
            let list = book.get(key).and_then(Tag::as_list).into_iter().flatten();
            list.filter_map(Tag::as_str).map(str::to_string).collect()
        };
        self.known = names("recipes");
        self.highlight = names("toBeDisplayed");
    }

    pub(super) fn save(&self) -> Tag {
        let mut fields = Vec::new();
        for (&(open, filtering), names) in self.settings.iter().zip(SETTINGS) {
            fields.push((names.0.to_string(), Tag::Byte(i8::from(open))));
            fields.push((names.1.to_string(), Tag::Byte(i8::from(filtering))));
        }
        let list =
            |set: &BTreeSet<String>| Tag::List(set.iter().cloned().map(Tag::String).collect());
        fields.push(("recipes".to_string(), list(&self.known)));
        fields.push(("toBeDisplayed".to_string(), list(&self.highlight)));
        Tag::Compound(fields)
    }
}

/// Подбирает каждому месту рецепта предмет так, чтобы каждого хватило на `amount` раз.
fn pick(needs: &[&[i32]], have: &BTreeMap<i32, i32>, amount: i32) -> Option<Vec<i32>> {
    fn place(
        at: usize,
        needs: &[&[i32]],
        room: &BTreeMap<i32, i32>,
        chosen: &mut [Option<i32>],
        seen: &mut BTreeSet<i32>,
    ) -> bool {
        for &item in needs[at] {
            let room_left = room.get(&item).copied().unwrap_or(0);
            if room_left == 0 || !seen.insert(item) {
                continue;
            }
            let users: Vec<usize> = (0..chosen.len())
                .filter(|&i| chosen[i] == Some(item))
                .collect();
            // свободное место или кто-то из занявших переедет на другой предмет
            if (users.len() as i32) < room_left
                || users
                    .into_iter()
                    .any(|user| place(user, needs, room, chosen, seen))
            {
                chosen[at] = Some(item);
                return true;
            }
        }
        false
    }
    let room = have.iter().map(|(&item, &count)| (item, count / amount));
    let room: BTreeMap<i32, i32> = room.collect();
    let mut chosen = vec![None; needs.len()];
    for at in 0..needs.len() {
        if !place(at, needs, &room, &mut chosen, &mut BTreeSet::new()) {
            return None;
        }
    }
    chosen.into_iter().collect()
}

/// Сколько раз подряд рецепт можно выложить из того, что есть.
fn biggest(needs: &[&[i32]], have: &BTreeMap<i32, i32>) -> i32 {
    let (mut low, mut high) = (0, have.values().copied().max().unwrap_or(0));
    while low < high {
        let middle = (low + high + 1) / 2;
        if pick(needs, have, middle).is_some() {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    low
}

/// Ячейка сетки для каждого места рецепта (`PlaceRecipeHelper`): маленький рецепт встает
/// посередине.
fn cells(layout: &Layout, side: usize) -> Vec<usize> {
    match layout {
        Layout::Shaped { width, cells } => {
            let height = cells.len() / width;
            let offset = |size: usize| {
                if size * 2 < side {
                    (side - size) / 2
                } else {
                    0
                }
            };
            let (left, top) = (offset(*width), offset(height));
            cells
                .iter()
                .enumerate()
                .filter(|(_, cell)| cell.is_some())
                .map(|(i, _)| (top + i / width) * side + left + i % width)
                .collect()
        }
        _ => (0..layout.needs().len()).collect(),
    }
}

impl Game<'_> {
    fn entry_bytes(&self, at: i32) -> Vec<u8> {
        let mut w = Writer::new();
        self.shared.recipes.book[at as usize].write(&mut w, at);
        w.into_vec()
    }

    /// Настройки и все открытые рецепты вошедшему (`sendInitialRecipeBook`).
    pub(super) fn send_recipe_book(&self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let book = &player.book;
        player
            .out
            .packet(play::recipe_book_settings(&book.settings));
        let entries: Vec<(Vec<u8>, u8)> = book
            .known
            .iter()
            .flat_map(|name| {
                let found = self.shared.recipes.book_names.get(name);
                let flags = if book.highlight.contains(name) { 2 } else { 0 };
                found
                    .into_iter()
                    .flatten()
                    .map(move |&at| (self.entry_bytes(at), flags))
            })
            .collect();
        player.out.packet(play::recipe_book_add(&entries, true));
    }

    /// Открывает рецепты (`awardRecipes`); особые в книге не числятся. Возвращает, сколько
    /// записей добавилось.
    pub(super) fn award_recipes(&mut self, id: u64, names: &[String]) -> usize {
        let recipes = &self.shared.recipes;
        let Some(player) = self.players.get_mut(&id) else {
            return 0;
        };
        let mut fresh = Vec::new();
        for name in names {
            if recipes.book_names.contains_key(name) && player.book.known.insert(name.clone()) {
                player.book.highlight.insert(name.clone());
                fresh.push(name);
            }
        }
        let entries: Vec<(Vec<u8>, u8)> = fresh
            .iter()
            .flat_map(|name| &recipes.book_names[*name])
            .map(|&at| {
                let notify = recipes.book[at as usize].notify;
                (self.entry_bytes(at), 2 | u8::from(notify))
            })
            .collect();
        if !entries.is_empty()
            && let Some(player) = self.players.get(&id)
        {
            player.out.packet(play::recipe_book_add(&entries, false));
        }
        for name in fresh {
            self.achieve_recipe(id, name);
        }
        entries.len()
    }

    /// Забывает рецепты (`removeRecipes`).
    pub(super) fn take_recipes(&mut self, id: u64, names: &[String]) -> usize {
        let recipes = &self.shared.recipes;
        let Some(player) = self.players.get_mut(&id) else {
            return 0;
        };
        let mut gone = Vec::new();
        for name in names {
            if player.book.known.remove(name) {
                player.book.highlight.remove(name);
                gone.extend(recipes.book_names.get(name).into_iter().flatten());
            }
        }
        if !gone.is_empty() {
            player.out.packet(play::recipe_book_remove(&gone));
        }
        gone.len()
    }

    /// Игрок посмотрел на подсвеченный рецепт.
    pub(super) fn recipe_seen(&mut self, id: u64, at: i32) {
        let recipes = &self.shared.recipes;
        let entry = usize::try_from(at).ok().and_then(|at| recipes.book.get(at));
        if let (Some(entry), Some(player)) = (entry, self.players.get_mut(&id)) {
            player.book.highlight.remove(&entry.name);
        }
    }

    pub(super) fn book_settings(&mut self, id: u64, book: i32, open: bool, filtering: bool) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let found = usize::try_from(book).ok();
        if let Some(setting) = found.and_then(|b| player.book.settings.get_mut(b)) {
            *setting = (open, filtering);
        }
    }

    /// Годится ли предмет из инвентаря на сырье: не поврежден, не зачарован и без имени.
    fn usable(&self, stack: &Stack) -> bool {
        let registries = &self.shared.registries;
        let kind = |name| registries.id("data_component_type", name).ok();
        let (damage, named) = (kind("minecraft:damage"), kind("minecraft:custom_name"));
        let plain = stack.components.added.iter().all(|(id, value)| {
            Some(*id) != named && (Some(*id) != damage || value.as_slice() == [0])
        });
        plain && self.shared.loot.enchantments(stack).is_empty()
    }

    /// Щелчок по рецепту в книге (`handlePlaceRecipe`).
    pub(super) fn place_recipe(
        &mut self,
        id: u64,
        window: i32,
        recipe: i32,
        all: bool,
        service: &ChunkService,
    ) {
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if player.game_mode == survival::SPECTATOR {
            return;
        }
        let found = usize::try_from(recipe).ok();
        let Some(entry) = found.and_then(|at| shared.recipes.book.get(at)) else {
            return;
        };
        if !player.book.knows(&entry.name) {
            return;
        }
        let grid = match player.open_screen(window) {
            Some(Screen::Own) => Grid::Craft { side: 2 },
            Some(Screen::Table { .. }) => Grid::Craft { side: 3 },
            Some(Screen::Furnace { pos, cooker, .. }) => Grid::Furnace {
                pos: pos[0],
                cooker: *cooker,
            },
            _ => return,
        };
        let suits = match grid {
            Grid::Craft { side } => {
                entry.book == Some(Book::Crafting) && entry.layout.fits(side, side)
            }
            Grid::Furnace { cooker, .. } => {
                entry.book
                    == Some(match cooker {
                        Cooker::Furnace => Book::Furnace,
                        Cooker::Blast => Book::Blast,
                        Cooker::Smoker => Book::Smoker,
                    })
            }
        };
        if suits && self.lay_out(id, grid, entry, all, service) {
            let Some(player) = self.players.get(&id) else {
                return;
            };
            player
                .out
                .packet(play::place_ghost_recipe(window, &entry.display));
        }
    }

    /// Переносит сырье из инвентаря в ячейки; `true`, если его не хватает и нужен призрак.
    fn lay_out(
        &mut self,
        id: u64,
        grid: Grid,
        entry: &BookEntry,
        all: bool,
        service: &ChunkService,
    ) -> bool {
        let shared = self.shared;
        let table = &shared.item_table;
        if let Grid::Furnace { pos, .. } = grid {
            self.watch_furnace(pos);
        }
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        // ячейки сырья и то, что освобождается вместе с ними
        let (mut cells_now, mut also): (Vec<Option<Stack>>, Vec<Option<Stack>>) = match grid {
            Grid::Craft { side: 2 } => (player.inventory[1..5].to_vec(), Vec::new()),
            Grid::Craft { .. } => match player.window.as_ref().map(|w| w.screen()) {
                Some(Screen::Table { grid, .. }) => (grid[1..].to_vec(), Vec::new()),
                _ => return false,
            },
            Grid::Furnace { pos, .. } => match self.furnace_state(pos) {
                Some(state) => (
                    vec![state.items[furnace::INPUT].clone()],
                    vec![state.items[furnace::RESULT].clone()],
                ),
                None => return false,
            },
        };
        let mut inventory = player.inventory.clone();
        let creative = player.creative();
        let order: Vec<usize> = (HOTBAR..HOTBAR + 9).chain(MAIN..HOTBAR).collect();

        // влезет ли обратно то, что уже лежит в ячейках
        let mut probe = player.inventory.clone();
        let mut fits = true;
        for stack in cells_now.iter().chain(&also).flatten() {
            fits &= add_to_slots(table, &mut probe, player.held, stack) == 0;
        }
        if !creative && !fits {
            return false;
        }

        let mut have: BTreeMap<i32, i32> = BTreeMap::new();
        for stack in order.iter().filter_map(|&s| inventory[s].as_ref()) {
            if self.usable(stack) {
                *have.entry(stack.item).or_default() += stack.count;
            }
        }
        for stack in cells_now.iter().flatten() {
            *have.entry(stack.item).or_default() += stack.count;
        }
        let needs = entry.layout.needs();
        let most = biggest(&needs, &have);
        let craftable = most > 0;
        let matches = match grid {
            Grid::Craft { side } => {
                let made = shared
                    .recipes
                    .matching(&cells_now, side, table, &shared.loot);
                made == Some(entry.name.as_str())
            }
            Grid::Furnace { .. } => cells_now[0]
                .as_ref()
                .is_some_and(|s| needs[0].contains(&s.item)),
        };
        let mut chosen = Vec::new();
        let mut amount = 0;
        if craftable {
            let room = |stack: &Stack| table.max_stack(stack);
            if matches {
                let full = |s: &Stack| most.min(room(s)) < s.count + 1;
                if cells_now.iter().flatten().any(full) {
                    return false;
                }
            }
            amount = if all {
                most
            } else if matches {
                let least = cells_now.iter().flatten().map(|s| s.count).min();
                least.map_or(1, |n| n + 1)
            } else {
                1
            };
            let Some(first) = pick(&needs, &have, amount) else {
                return false;
            };
            let limit = |&item: &i32| table.max_stack(&Stack::new(item, 1));
            let clamped = first.iter().map(limit).fold(amount, i32::min);
            chosen = first;
            if clamped != amount {
                amount = clamped;
                let Some(again) = pick(&needs, &have, amount) else {
                    return false;
                };
                chosen = again;
            }
        }

        // все из ячеек возвращается в инвентарь, лишнее падает
        let mut dropped = Vec::new();
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        for place in cells_now.iter_mut().chain(&mut also) {
            if let Some(stack) = place.take() {
                let left = add_to_inventory(table, player, &stack);
                if left > 0 {
                    dropped.push(Stack {
                        count: left,
                        ..stack
                    });
                }
            }
        }
        inventory.clone_from(&player.inventory);
        if craftable {
            let targets = match grid {
                Grid::Craft { side } => cells(&entry.layout, side),
                Grid::Furnace { .. } => vec![0],
            };
            for (&target, &item) in targets.iter().zip(&chosen) {
                let mut left = amount;
                while left > 0 {
                    let from = order.iter().copied().find(|&s| {
                        inventory[s].as_ref().is_some_and(|stack| {
                            stack.item == item
                                && self.usable(stack)
                                && cells_now[target].as_ref().is_none_or(|t| t.same(stack))
                        })
                    });
                    let Some(from) = from else {
                        break;
                    };
                    let Some(stack) = inventory[from].as_mut() else {
                        break;
                    };
                    let moved = left.min(stack.count);
                    stack.count -= moved;
                    let mut taken = stack.clone();
                    if stack.count == 0 {
                        inventory[from] = None;
                    }
                    match &mut cells_now[target] {
                        Some(there) => there.count += moved,
                        place => {
                            taken.count = moved;
                            *place = Some(taken);
                        }
                    }
                    left -= moved;
                }
            }
        }

        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        player.inventory = inventory;
        match grid {
            Grid::Craft { side } => {
                let result = shared.recipes.craft(&cells_now, side, table, &shared.loot);
                if side == 2 {
                    player.inventory[1..5].clone_from_slice(&cells_now);
                    player.inventory[0] = result;
                } else if let Some(Screen::Table { grid, .. }) =
                    player.window.as_mut().map(|w| w.screen_mut())
                {
                    grid[1..].clone_from_slice(&cells_now);
                    grid[0] = result;
                }
            }
            Grid::Furnace { pos, .. } => {
                if let Some(state) = self.furnace_state(pos) {
                    let mut items = state.items.clone();
                    items[furnace::INPUT] = cells_now.pop().flatten();
                    items[furnace::RESULT] = None;
                    if let Some(live) = self.furnaces.get_mut(&pos) {
                        live.furnace.replace(&items, &shared.recipes);
                    }
                    self.save_furnace(pos, None, service);
                }
            }
        }
        for stack in dropped {
            self.throw(id, stack);
        }
        self.sync_inventory(id);
        !craftable
    }
}
